//! Standard Web APIs (`URL`, `TextEncoder`, `TextDecoder`, `atob`, `btoa`) and
//! script-source resolution helpers for isolated Web Worker realms.

use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;

use axp_browser_ipc::WireCredentialsMode;
use ecmar::{EcmaResult, JsValue, Vm};
use url::Url;

use crate::js::blob::lookup_blob;
use crate::js::dom_bridge::with_bridge;
use crate::js::ecmar_rt::{
    alloc_object, arg, arg_str, define_method, define_readonly_prop, dom_exception, js_str,
    type_error,
};
use crate::js::fetch_api::decode_data_url;
use crate::js::fetch_response::alloc_uint8_array;
use crate::js::http_cache::{FetchCacheMode, next_fetch_request_id, origin_key_from_url};

use super::runtime::MAX_WORKER_SCRIPT_BYTES;

const MAX_WORKER_IMPORT_CACHE_BYTES: usize = 16 * 1024 * 1024;

pub(super) enum ScriptResolveError {
    NotFound,
    TooLarge,
    Pending {
        request_id: u64,
        resolved_url: String,
    },
}

pub(super) fn bytes_to_script(bytes: &[u8]) -> Result<String, ScriptResolveError> {
    if bytes.len() > MAX_WORKER_SCRIPT_BYTES {
        return Err(ScriptResolveError::TooLarge);
    }
    Ok(String::from_utf8_lossy(bytes).into_owned())
}

pub(super) fn resolve_script_source(
    vm: &Vm,
    raw_url: &str,
) -> Result<(String, Option<String>), ScriptResolveError> {
    if raw_url
        .get(..5)
        .is_some_and(|p| p.eq_ignore_ascii_case("blob:"))
    {
        let (bytes, _) = lookup_blob(vm, raw_url).ok_or(ScriptResolveError::NotFound)?;
        let base = with_bridge(vm, |state| state.base_url.clone())
            .ok()
            .flatten();
        return Ok((bytes_to_script(&bytes)?, base));
    }
    if raw_url
        .get(..5)
        .is_some_and(|p| p.eq_ignore_ascii_case("data:"))
    {
        let resp = decode_data_url(raw_url, MAX_WORKER_SCRIPT_BYTES)
            .ok_or(ScriptResolveError::NotFound)?;
        let base = with_bridge(vm, |state| state.base_url.clone())
            .ok()
            .flatten();
        return Ok((bytes_to_script(&resp.body_bytes)?, base));
    }
    with_bridge(vm, |state| {
        let base = state.base_url.as_deref();
        let resolved = base
            .and_then(|b| Url::parse(b).ok())
            .and_then(|b| b.join(raw_url).ok())
            .map(|u| u.to_string());
        if let Some(resp) = state
            .fetch_cache
            .lookup_prefetched(raw_url, resolved.as_deref())
        {
            return bytes_to_script(&resp.body_bytes)
                .map(|text| (text, resolved.or_else(|| Some(raw_url.to_owned()))));
        }
        let target = resolved.as_deref().unwrap_or(raw_url);
        let is_http = Url::parse(target).is_ok_and(|u| matches!(u.scheme(), "http" | "https"));
        if !is_http {
            return Err(ScriptResolveError::NotFound);
        }
        let origin = origin_key_from_url(base);
        match state.fetch_cache.resolve_or_build_pending(
            base,
            &origin,
            target,
            "GET",
            Vec::new(),
            None,
            WireCredentialsMode::SameOrigin,
            None,
            FetchCacheMode::Default,
        ) {
            Ok(resp) if resp.status > 0 => {
                bytes_to_script(&resp.body_bytes).map(|text| (text, Some(target.to_owned())))
            }
            Ok(_) => Err(ScriptResolveError::NotFound),
            Err(mut pending) => {
                let request_id = next_fetch_request_id();
                pending.request_id = request_id;
                state.pending_fetches.push(*pending);
                Err(ScriptResolveError::Pending {
                    request_id,
                    resolved_url: target.to_owned(),
                })
            }
        }
    })
    .unwrap_or(Err(ScriptResolveError::NotFound))
}

pub(super) fn snapshot_import_scripts(vm: &Vm) -> Rc<HashMap<String, Arc<str>>> {
    let map = with_bridge(vm, |state| {
        let mut map = HashMap::new();
        let mut used = 0usize;
        for (url, resp) in state.fetch_cache.prefetched.as_ref() {
            if resp.status == 0 || map.contains_key(url) {
                continue;
            }
            let next = used.saturating_add(resp.body_bytes.len());
            if next > MAX_WORKER_IMPORT_CACHE_BYTES {
                break;
            }
            used = next;
            map.insert(
                url.clone(),
                Arc::from(String::from_utf8_lossy(&resp.body_bytes).as_ref()),
            );
        }
        for ((_, url, _), entry) in &state.fetch_cache.http_cache.entries {
            if entry.response.status == 0 || map.contains_key(url) {
                continue;
            }
            let next = used.saturating_add(entry.response.body_bytes.len());
            if next > MAX_WORKER_IMPORT_CACHE_BYTES {
                break;
            }
            used = next;
            map.insert(
                url.clone(),
                Arc::from(String::from_utf8_lossy(&entry.response.body_bytes).as_ref()),
            );
        }
        map
    })
    .unwrap_or_default();
    Rc::new(map)
}

pub(super) fn build_url_object(vm: &mut Vm, raw: &str) -> EcmaResult<JsValue> {
    let obj = alloc_object(vm)?;
    let parsed = Url::parse(raw).ok();
    let (href, origin, protocol, hostname, host, port, pathname, search, hash) =
        if let Some(u) = parsed {
            let origin = u.origin().unicode_serialization();
            let host = u.host_str().unwrap_or_default().to_owned();
            let port = u.port().map(|p| p.to_string()).unwrap_or_default();
            let host_port = if port.is_empty() {
                host.clone()
            } else {
                format!("{host}:{port}")
            };
            let search = u.query().map(|q| format!("?{q}")).unwrap_or_default();
            let hash = u.fragment().map(|f| format!("#{f}")).unwrap_or_default();
            (
                u.to_string(),
                origin,
                format!("{}:", u.scheme()),
                host,
                host_port,
                port,
                u.path().to_owned(),
                search,
                hash,
            )
        } else {
            (
                raw.to_owned(),
                "null".to_owned(),
                String::new(),
                String::new(),
                String::new(),
                String::new(),
                String::new(),
                String::new(),
                String::new(),
            )
        };
    for (k, v) in [
        ("href", href),
        ("origin", origin),
        ("protocol", protocol),
        ("hostname", hostname),
        ("host", host),
        ("port", port),
        ("pathname", pathname),
        ("search", search),
        ("hash", hash),
    ] {
        let s = js_str(vm, &v)?;
        define_readonly_prop(vm, obj, k, s)?;
    }
    define_method(
        vm,
        obj,
        "toString",
        Box::new(|vm, this, _| {
            if let Some(h) = this.as_handle() {
                return vm.get_property(JsValue::from_handle(h), "href");
            }
            js_str(vm, "")
        }),
    )?;
    Ok(JsValue::from_handle(obj))
}

pub(super) fn worker_url_ctor(
    vm: &mut Vm,
    _this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    let input = arg_str(vm, args, 0);
    let parsed = if args.len() > 1 && !arg(args, 1).is_undefined() {
        let base = Url::parse(&arg_str(vm, args, 1)).map_err(|_| type_error("Invalid base URL"))?;
        base.join(&input).map_err(|_| type_error("Invalid URL"))?
    } else {
        Url::parse(&input).map_err(|_| type_error("Invalid URL"))?
    };
    build_url_object(vm, parsed.as_str())
}

pub(super) fn worker_text_encoder_ctor(
    vm: &mut Vm,
    _this: JsValue,
    _args: &[JsValue],
) -> EcmaResult<JsValue> {
    let obj = alloc_object(vm)?;
    let enc = js_str(vm, "utf-8")?;
    define_readonly_prop(vm, obj, "encoding", enc)?;
    define_method(
        vm,
        obj,
        "encode",
        Box::new(|vm, _, args| {
            Ok(JsValue::from_handle(alloc_uint8_array(
                vm,
                arg_str(vm, args, 0).into_bytes(),
            )?))
        }),
    )?;
    Ok(JsValue::from_handle(obj))
}

pub(super) fn worker_text_decoder_ctor(
    vm: &mut Vm,
    _this: JsValue,
    _args: &[JsValue],
) -> EcmaResult<JsValue> {
    let obj = alloc_object(vm)?;
    let enc = js_str(vm, "utf-8")?;
    define_readonly_prop(vm, obj, "encoding", enc)?;
    define_method(
        vm,
        obj,
        "decode",
        Box::new(|vm, _, args| {
            let mut bytes = Vec::new();
            if let Some(h) = arg(args, 0).as_handle() {
                if let Some(ta) = vm.heap.typed_array(h) {
                    let elem = ta.kind.byte_width();
                    let (buf, off, len) =
                        (ta.buffer, ta.byte_offset, ta.length.saturating_mul(elem));
                    if let Some(raw) = vm.heap.buffer_bytes(buf)
                        && let Some(sl) = raw.get(off..off.saturating_add(len))
                    {
                        bytes.extend_from_slice(sl);
                    }
                } else if let Some(raw) = vm.heap.buffer_bytes(h) {
                    bytes.extend_from_slice(raw);
                }
            }
            js_str(vm, &String::from_utf8_lossy(&bytes))
        }),
    )?;
    Ok(JsValue::from_handle(obj))
}

pub(super) fn worker_btoa(vm: &mut Vm, args: &[JsValue]) -> EcmaResult<JsValue> {
    let s = arg_str(vm, args, 0);
    let mut bytes = Vec::with_capacity(s.len());
    for ch in s.chars() {
        let code = ch as u32;
        if code > 0xff {
            return Err(dom_exception(
                "InvalidCharacterError",
                "String contains characters outside Latin1 range",
            ));
        }
        bytes.push(code as u8);
    }
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for c in bytes.chunks(3) {
        let n = (u32::from(c[0]) << 16)
            | (u32::from(c.get(1).copied().unwrap_or(0)) << 8)
            | u32::from(c.get(2).copied().unwrap_or(0));
        out.push(T[((n >> 18) & 63) as usize] as char);
        out.push(T[((n >> 12) & 63) as usize] as char);
        out.push(if c.len() > 1 {
            T[((n >> 6) & 63) as usize] as char
        } else {
            '='
        });
        out.push(if c.len() > 2 {
            T[(n & 63) as usize] as char
        } else {
            '='
        });
    }
    js_str(vm, &out)
}

pub(super) fn worker_atob(vm: &mut Vm, args: &[JsValue]) -> EcmaResult<JsValue> {
    let raw = arg_str(vm, args, 0);
    let url = format!("data:application/octet-stream;base64,{}", raw.trim());
    let Some(resp) = decode_data_url(&url, MAX_WORKER_SCRIPT_BYTES) else {
        return Err(dom_exception(
            "InvalidCharacterError",
            "The string to be decoded is not correctly encoded.",
        ));
    };
    let out: String = resp.body_bytes.iter().map(|&b| b as char).collect();
    js_str(vm, &out)
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::collections::HashMap;
    use std::rc::Rc;

    use crate::js::backend::JsLimits;
    use crate::js::web_std::SerializedValue;
    use crate::js::worker::runtime::{
        WorkerEventPayload, WorkerOutbox, build_worker_realm, dispatch_to_worker_realm,
        drain_outbox, drain_worker_timers,
    };

    #[test]
    fn worker_realm_exposes_stdlib_timers_and_error_dispatch() {
        let outbox = Rc::new(RefCell::new(WorkerOutbox::default()));
        let mut realm = build_worker_realm(
            JsLimits::default(),
            Some("https://example.com/app/worker.js".to_owned()),
            Rc::new(HashMap::new()),
            Rc::clone(&outbox),
        )
        .unwrap_or_else(|e| panic!("build_worker_realm failed: {e}"));

        let script = r#"
            var errors = [];
            self.onerror = function(ev) { errors.push("on:" + ev.message); };
            self.addEventListener("error", function(ev) { errors.push("ev:" + ev.message); });
            var encoded = btoa("hello");
            var decoded = atob(encoded);
            var u = new URL("/path?a=1#h", "https://example.com/base/");
            var te = new TextEncoder();
            var td = new TextDecoder();
            var round = td.decode(te.encode("axp"));
            var b = new Blob(["ok"], { type: "text/plain" });
            var timerHit = "";
            setTimeout(function(x) { timerHit = x; }, 0, "fired");
            var cleared = false;
            var tid = setTimeout(function() { cleared = true; }, 0);
            clearTimeout(tid);
            self.onmessage = function() {
                throw new Error("boom");
            };
        "#;
        realm
            .vm_mut()
            .eval_source(script)
            .unwrap_or_else(|e| panic!("worker eval failed: {e}"));
        drain_worker_timers(&mut realm, &outbox);
        dispatch_to_worker_realm(&mut realm, &SerializedValue::null(), &outbox);

        let report = realm
            .vm_mut()
            .eval_source(
                r#"[
                    encoded,
                    decoded,
                    u.origin,
                    u.pathname,
                    round,
                    b.size,
                    location.pathname,
                    navigator.hardwareConcurrency,
                    timerHit,
                    cleared,
                    errors.length
                ].join("|")"#,
            )
            .unwrap_or_else(|e| panic!("report eval failed: {e}"));
        let summary = realm.vm().format_value(report);
        assert_eq!(
            summary,
            "aGVsbG8=|hello|https://example.com|/path|axp|2|/app/worker.js|4|fired|false|2"
        );
        let events = drain_outbox(&outbox);
        assert!(
            events
                .iter()
                .any(|e| matches!(e, WorkerEventPayload::Error(_)))
        );
    }
}
