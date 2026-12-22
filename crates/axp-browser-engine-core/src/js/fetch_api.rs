//! Host-brokered `fetch(input, init?)` binding and request parsing for `ecmar`.

use std::any::Any;

use axp_browser_ipc::{WireCredentialsMode, fnv1a_64_hex};
use ecmar::heap::HeapObject;
use ecmar::{EcmaResult, Handle, HostData, JsValue, Vm};
use url::Url;

use crate::js::backend::JsFetchResponse;
use crate::js::dom_bridge::{check_string_limit, with_bridge};
use crate::js::ecmar_rt::{
    arg, arg_opt_str, arg_str, get_prop, get_this_data, get_vm_data, make_dom_exception_obj,
    make_pending_promise, make_rejected_promise, make_resolved_promise, make_type_error_obj,
    set_vm_data, type_error,
};
use crate::js::fetch_response::{FetchHeadersData, build_fetch_response_object, reject_type_error};
use crate::js::gc_roots::{push_gc_root, restore_gc_roots, save_gc_roots};

const MAX_FETCH_HEADERS: usize = 64;
const MAX_PENDING_FETCHES_PER_TICK: usize = 16;
const MAX_PENDING_FETCH_PROMISES: usize = 2_048;
const PENDING_FETCH_GLOBAL: &str = "__axp_pending_fetches";

type HeaderList = Vec<(String, String)>;

struct PendingFetchEntry {
    url: String,
    raw_url: String,
    method: String,
    body_hash: String,
    credentials: WireCredentialsMode,
    credentials_str: String,
    headers: HeaderList,
    body: Option<Vec<u8>>,
    timeout_ms: Option<u32>,
    doc_id: Option<u32>,
    resolve: JsValue,
    reject: JsValue,
}

#[derive(Default)]
struct PendingFetchPromises {
    entries: Vec<PendingFetchEntry>,
}

impl HostData for PendingFetchPromises {
    fn as_any(&self) -> &dyn Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }

    fn trace(&self, visitor: &mut dyn FnMut(JsValue)) {
        for entry in &self.entries {
            visitor(entry.resolve);
            visitor(entry.reject);
        }
    }
}

#[derive(Clone, Copy)]
struct PendingFetchRoot(Handle);

fn ensure_pending_fetches(vm: &mut Vm) -> EcmaResult<Handle> {
    if let Some(root) = get_vm_data::<PendingFetchRoot>(vm) {
        return Ok(root.0);
    }
    let holder = vm.heap.alloc_object(None)?;
    vm.set_host_data(holder, Box::new(PendingFetchPromises::default()))?;
    vm.set_global(PENDING_FETCH_GLOBAL, JsValue::from_handle(holder));
    set_vm_data(vm, PendingFetchRoot(holder));
    Ok(holder)
}

/// Drop any pending `fetch()` promises belonging to torn-down child iframe `doc_id`.
pub(crate) fn cancel_doc_fetches(vm: &mut Vm, doc_id: u32) {
    if let Some(root) = get_vm_data::<PendingFetchRoot>(vm).copied()
        && let Some(store) = vm.host_data_mut::<PendingFetchPromises>(root.0)
    {
        store.entries.retain(|e| e.doc_id != Some(doc_id));
    }
}

struct ParsedFetchInit {
    method: String,
    headers: HeaderList,
    body: Option<String>,
    aborted: bool,
    credentials: WireCredentialsMode,
    timeout_ms: Option<u32>,
}

fn opt_prop_str(vm: &mut Vm, obj: Handle, key: &str) -> EcmaResult<Option<String>> {
    let val = get_prop(vm, obj, key)?;
    if val.is_nullish() {
        return Ok(None);
    }
    Ok(Some(vm.format_value(val)))
}

/// Host-brokered `fetch(input, init?)` returning a `Promise<Response>`.
pub(crate) fn global_fetch(vm: &mut Vm, _this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let raw_url = extract_fetch_url(vm, arg(args, 0))?;
    let max_bytes = with_bridge(vm, |state| state.limits.max_string_bytes)?;
    check_string_limit(&raw_url, max_bytes, "fetch URL")?;

    let ParsedFetchInit {
        method,
        headers: request_headers,
        body: request_body,
        aborted,
        credentials,
        timeout_ms,
    } = match parse_fetch_init(vm, arg(args, 1), max_bytes)? {
        Ok(parsed) => parsed,
        Err(msg) => return reject_type_error(msg, vm),
    };

    if aborted {
        let reason = make_dom_exception_obj(vm, "AbortError", "The operation was aborted.")?;
        return make_rejected_promise(vm, reason);
    }

    if let Some(promise) = handle_special_scheme_fetch(vm, &raw_url, &method, max_bytes)? {
        return Ok(promise);
    }

    let body_bytes = request_body.map(String::into_bytes);
    let (cached, is_bench, resolved_url) = with_bridge(vm, |state| {
        let is_bench = state.limits.hard_turn_ceiling_ms > 10_000;
        let resolved_url = state
            .base_url
            .as_deref()
            .and_then(|base| Url::parse(base).ok())
            .and_then(|base| base.join(&raw_url).ok())
            .map_or_else(|| raw_url.clone(), |u| u.to_string());
        let cached = state.lookup_or_record_fetch(
            &raw_url,
            &method,
            request_headers.clone(),
            body_bytes.clone(),
            credentials,
            timeout_ms,
        );
        (cached, is_bench, resolved_url)
    })?;
    match cached {
        Some(resp) if resp.timed_out => {
            let reason = make_dom_exception_obj(vm, "TimeoutError", "The operation timed out.")?;
            make_rejected_promise(vm, reason)
        }
        Some(resp) if resp.status == 0 => reject_type_error("fetch network error", vm),
        Some(mut resp) => {
            if method == "HEAD" {
                resp.body_bytes.clear();
            }
            let obj = build_fetch_response_object(resp, vm)?;
            make_resolved_promise(vm, JsValue::from_handle(obj))
        }
        None if is_bench => record_pending_fetch_promise(
            vm,
            resolved_url,
            raw_url,
            method,
            credentials,
            request_headers,
            body_bytes,
            timeout_ms,
        ),
        None => reject_type_error("fetch target not prefetched", vm),
    }
}

fn handle_special_scheme_fetch(
    vm: &mut Vm,
    raw_url: &str,
    method: &str,
    max_bytes: usize,
) -> EcmaResult<Option<JsValue>> {
    let Some(prefix) = raw_url.get(..5) else {
        return Ok(None);
    };
    if prefix.eq_ignore_ascii_case("blob:") {
        let result = match crate::js::blob::lookup_blob(vm, raw_url) {
            Some((bytes, mime)) => {
                let resp = JsFetchResponse {
                    status: 200,
                    url: raw_url.to_owned(),
                    headers: vec![("content-type".to_owned(), mime)],
                    body_bytes: if method == "HEAD" { Vec::new() } else { bytes },
                    timed_out: false,
                };
                let obj = build_fetch_response_object(resp, vm)?;
                make_resolved_promise(vm, JsValue::from_handle(obj))?
            }
            None => reject_type_error("blob URL not found", vm)?,
        };
        return Ok(Some(result));
    }
    if prefix.eq_ignore_ascii_case("data:") {
        let result = match decode_data_url(raw_url, max_bytes) {
            Some(mut resp) => {
                if method == "HEAD" {
                    resp.body_bytes.clear();
                }
                let obj = build_fetch_response_object(resp, vm)?;
                make_resolved_promise(vm, JsValue::from_handle(obj))?
            }
            None => reject_type_error("invalid data URL in fetch", vm)?,
        };
        return Ok(Some(result));
    }
    Ok(None)
}

#[allow(clippy::too_many_arguments)]
fn record_pending_fetch_promise(
    vm: &mut Vm,
    url: String,
    raw_url: String,
    method: String,
    credentials: WireCredentialsMode,
    headers: HeaderList,
    body: Option<Vec<u8>>,
    timeout_ms: Option<u32>,
) -> EcmaResult<JsValue> {
    let root = ensure_pending_fetches(vm)?;
    if let Some(store) = vm.host_data::<PendingFetchPromises>(root)
        && store.entries.len() >= MAX_PENDING_FETCH_PROMISES
    {
        return reject_type_error("too many pending fetch requests", vm);
    }
    let doc_id = with_bridge(vm, |state| state.active_doc)?;
    let (promise, resolve, reject) = make_pending_promise(vm)?;
    let body_hash = body.as_deref().map_or_else(String::new, fnv1a_64_hex);
    let credentials_str = credentials.as_header_str().to_owned();
    if let Some(store) = vm.host_data_mut::<PendingFetchPromises>(root) {
        store.entries.push(PendingFetchEntry {
            url,
            raw_url,
            method,
            body_hash,
            credentials,
            credentials_str,
            headers,
            body,
            timeout_ms,
            doc_id,
            resolve,
            reject,
        });
    }
    Ok(JsValue::from_handle(promise))
}

/// Settle any pending bench-mode `fetch()` promises whose responses have arrived
/// in `state.fetch_cache`, and re-queue unfulfilled entries into `state.pending_fetches`.
pub(crate) fn resolve_pending_fetch_promises(vm: &mut Vm) -> EcmaResult<usize> {
    let Some(root) = get_vm_data::<PendingFetchRoot>(vm).copied() else {
        return Ok(0);
    };
    let drained: Vec<PendingFetchEntry> = vm
        .host_data_mut::<PendingFetchPromises>(root.0)
        .map(|store| std::mem::take(&mut store.entries))
        .unwrap_or_default();
    if drained.is_empty() {
        return Ok(0);
    }
    let mut ready: Vec<(PendingFetchEntry, JsFetchResponse)> = Vec::new();
    let mut still_pending: Vec<PendingFetchEntry> = Vec::new();
    let mut requeue_budget = MAX_PENDING_FETCHES_PER_TICK;
    let mut requeued_count = 0usize;
    for entry in drained {
        let lookup = with_bridge(vm, |state| {
            for candidate in [entry.raw_url.as_str(), entry.url.as_str()] {
                let key = (
                    entry.method.clone(),
                    candidate.to_owned(),
                    entry.body_hash.clone(),
                    entry.credentials_str.clone(),
                );
                if let Some(resp) = state.fetch_cache.get(&key) {
                    return Some(resp.clone());
                }
            }
            if requeue_budget > 0 && state.pending_fetches.len() < MAX_PENDING_FETCHES_PER_TICK {
                let _ = state.lookup_or_record_fetch(
                    &entry.url,
                    &entry.method,
                    entry.headers.clone(),
                    entry.body.clone(),
                    entry.credentials,
                    entry.timeout_ms,
                );
                requeue_budget = requeue_budget.saturating_sub(1);
                requeued_count = requeued_count.saturating_add(1);
            }
            None
        })?;
        match lookup {
            Some(resp) => ready.push((entry, resp)),
            None => still_pending.push(entry),
        }
    }
    if !still_pending.is_empty() && requeued_count > 0 {
        let shift = requeued_count % still_pending.len();
        still_pending.rotate_left(shift);
    }
    if let Some(store) = vm.host_data_mut::<PendingFetchPromises>(root.0) {
        store.entries = still_pending;
    }

    let resolved_count = ready.len();
    let mark = save_gc_roots(vm);
    for (entry, _) in &ready {
        push_gc_root(vm, entry.resolve);
        push_gc_root(vm, entry.reject);
    }
    let res = (|| -> EcmaResult<()> {
        for (entry, mut resp) in ready {
            let _ =
                crate::js::iframe_lifecycle::with_child_frame_globals(vm, entry.doc_id, |vm| {
                    if resp.timed_out {
                        let reason =
                            make_dom_exception_obj(vm, "TimeoutError", "The operation timed out.")?;
                        let _ = vm.call_value(entry.reject, JsValue::undefined(), &[reason]);
                    } else if resp.status == 0 {
                        let reason = make_type_error_obj(vm, "fetch network error")?;
                        let _ = vm.call_value(entry.reject, JsValue::undefined(), &[reason]);
                    } else {
                        if entry.method == "HEAD" {
                            resp.body_bytes.clear();
                        }
                        let obj = build_fetch_response_object(resp, vm)?;
                        let _ = vm.call_value(
                            entry.resolve,
                            JsValue::undefined(),
                            &[JsValue::from_handle(obj)],
                        );
                    }
                    let _ = vm.drain_microtasks();
                    Ok(())
                })?;
        }
        Ok(())
    })();
    restore_gc_roots(vm, mark);
    res?;
    Ok(resolved_count)
}

fn parse_fetch_init(
    vm: &mut Vm,
    init_val: JsValue,
    max_bytes: usize,
) -> EcmaResult<Result<ParsedFetchInit, &'static str>> {
    if init_val.is_nullish() {
        return Ok(Ok(ParsedFetchInit {
            method: "GET".to_owned(),
            headers: Vec::new(),
            body: None,
            aborted: false,
            credentials: WireCredentialsMode::SameOrigin,
            timeout_ms: None,
        }));
    }
    let Some(init_obj) = init_val.as_handle() else {
        return Ok(Err("fetch init must be an object"));
    };

    let (aborted, timeout_ms) = parse_fetch_signal(vm, init_obj)?;

    let credentials = match opt_prop_str(vm, init_obj, "credentials")? {
        None => WireCredentialsMode::SameOrigin,
        Some(raw) => match raw.as_str() {
            "omit" => WireCredentialsMode::Omit,
            "same-origin" => WireCredentialsMode::SameOrigin,
            "include" => WireCredentialsMode::Include,
            _ => return Ok(Err("invalid fetch credentials mode")),
        },
    };

    let method = match opt_prop_str(vm, init_obj, "method")? {
        None => "GET".to_owned(),
        Some(raw_method) => {
            check_string_limit(&raw_method, max_bytes, "fetch method")?;
            match parse_fetch_method(&raw_method) {
                Ok(normalized) => normalized,
                Err(msg) => return Ok(Err(msg)),
            }
        }
    };

    let headers_val = get_prop(vm, init_obj, "headers")?;
    let headers = match parse_fetch_headers(vm, headers_val, max_bytes)? {
        Ok(parsed) => parsed,
        Err(msg) => return Ok(Err(msg)),
    };

    let body = opt_prop_str(vm, init_obj, "body")?;
    if let Some(ref body_str) = body {
        check_string_limit(body_str, max_bytes, "fetch body")?;
    }

    Ok(Ok(ParsedFetchInit {
        method,
        headers,
        body,
        aborted,
        credentials,
        timeout_ms,
    }))
}

fn parse_fetch_signal(vm: &mut Vm, init_obj: Handle) -> EcmaResult<(bool, Option<u32>)> {
    let Some(sig) = get_prop(vm, init_obj, "signal")?.as_handle() else {
        return Ok((false, None));
    };
    let aborted_val = get_prop(vm, sig, "aborted")?;
    let aborted = vm.is_truthy(aborted_val);
    let raw_timeout = get_prop(vm, sig, "__axp_timeout_ms")?;
    let timeout_ms = if raw_timeout.is_nullish() {
        None
    } else {
        let ms = vm.to_number(raw_timeout);
        (ms.is_finite() && ms > 0.0).then_some(ms.clamp(1.0, 30_000.0) as u32)
    };
    Ok((aborted, timeout_ms))
}

fn parse_fetch_headers(
    vm: &mut Vm,
    val: JsValue,
    max: usize,
) -> EcmaResult<Result<HeaderList, &'static str>> {
    if val.is_nullish() {
        return Ok(Ok(Vec::new()));
    }
    let Some(obj) = val.as_handle() else {
        return Ok(Err("fetch headers must be an object"));
    };
    if let Some(data) = get_this_data::<FetchHeadersData>(vm, val) {
        return Ok(Ok(data.headers.clone()));
    }
    if matches!(vm.heap.get(obj), Some(HeapObject::Array(_))) {
        return parse_fetch_header_pairs(vm, obj, max);
    }
    parse_fetch_header_record(vm, obj, max)
}

fn push_fetch_header(
    out: &mut HeaderList,
    name: String,
    val: String,
    max: usize,
) -> EcmaResult<Result<(), &'static str>> {
    check_string_limit(&name, max, "fetch header name")?;
    check_string_limit(&val, max, "fetch header value")?;
    if let Err(msg) = validate_fetch_header_name(&name) {
        return Ok(Err(msg));
    }
    out.push((name, val));
    Ok(Ok(()))
}

fn parse_fetch_header_pairs(
    vm: &mut Vm,
    arr_handle: Handle,
    max: usize,
) -> EcmaResult<Result<HeaderList, &'static str>> {
    let pairs: Vec<JsValue> = match vm.heap.get(arr_handle) {
        Some(HeapObject::Array(elems)) => elems.iter().take(MAX_FETCH_HEADERS).copied().collect(),
        _ => return Ok(Err("fetch headers array invalid")),
    };
    let mut out = Vec::with_capacity(pairs.len());
    for pair_val in pairs {
        let Some(pair_handle) = pair_val.as_handle() else {
            return Ok(Err("fetch header entry must be a [name, value] pair"));
        };
        let (name, val) = match vm.heap.get(pair_handle) {
            Some(HeapObject::Array(elems)) => (
                arg_str(vm, elems, 0),
                arg_opt_str(vm, elems, 1).unwrap_or_default(),
            ),
            _ => {
                let k = get_prop(vm, pair_handle, "0")?;
                let v = get_prop(vm, pair_handle, "1")?;
                (vm.format_value(k), vm.format_value(v))
            }
        };
        if let Err(msg) = push_fetch_header(&mut out, name, val, max)? {
            return Ok(Err(msg));
        }
    }
    Ok(Ok(out))
}

fn parse_fetch_header_record(
    vm: &mut Vm,
    obj: Handle,
    max: usize,
) -> EcmaResult<Result<HeaderList, &'static str>> {
    let keys: Vec<String> = match vm.heap.get(obj) {
        Some(HeapObject::Object(o)) => vm
            .shapes
            .keys(o.shape)
            .iter()
            .take(MAX_FETCH_HEADERS)
            .map(|k| k.as_ref().to_owned())
            .collect(),
        _ => return Ok(Ok(Vec::new())),
    };
    let mut out = Vec::with_capacity(keys.len());
    for name in keys {
        let raw_val = get_prop(vm, obj, &name)?;
        let val = vm.format_value(raw_val);
        if let Err(msg) = push_fetch_header(&mut out, name, val, max)? {
            return Ok(Err(msg));
        }
    }
    Ok(Ok(out))
}

fn extract_fetch_url(vm: &mut Vm, input: JsValue) -> EcmaResult<String> {
    if let Some(obj) = input.as_handle()
        && let Some(url) = opt_prop_str(vm, obj, "url")?
    {
        return Ok(url);
    }
    if input.is_undefined() {
        return Err(type_error("fetch requires a URL argument"));
    }
    Ok(vm.format_value(input))
}

/// Decode a `data:` URL into a synthetic [`JsFetchResponse`] bounded by `max_bytes`.
pub(crate) fn decode_data_url(raw_url: &str, max_bytes: usize) -> Option<JsFetchResponse> {
    let rest = raw_url.get(5..)?;
    let (meta, payload) = rest.split_once(',')?;
    let mut is_base64 = false;
    let mut mime_parts = Vec::new();
    for part in meta.split(';') {
        let trimmed = part.trim();
        if trimmed.eq_ignore_ascii_case("base64") {
            is_base64 = true;
        } else if !trimmed.is_empty() {
            mime_parts.push(trimmed);
        }
    }
    let content_type = if mime_parts.is_empty() {
        "text/plain;charset=US-ASCII".to_owned()
    } else {
        mime_parts.join(";")
    };
    let bytes = if is_base64 {
        decode_base64(payload)?
    } else {
        percent_decode(payload)
    };
    if bytes.len() > max_bytes {
        return None;
    }
    Some(JsFetchResponse {
        status: 200,
        url: raw_url.to_owned(),
        headers: vec![("content-type".to_owned(), content_type)],
        body_bytes: bytes,
        timed_out: false,
    })
}

pub(crate) fn parse_fetch_method(raw: &str) -> Result<String, &'static str> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed
            .bytes()
            .any(|b| b.is_ascii_control() || b.is_ascii_whitespace())
    {
        return Err("invalid fetch method");
    }
    let upper = trimmed.to_ascii_uppercase();
    match upper.as_str() {
        "GET" | "HEAD" | "POST" | "PUT" | "DELETE" | "OPTIONS" | "PATCH" => Ok(upper),
        _ => Err("unsupported or forbidden fetch method"),
    }
}

pub(crate) fn validate_fetch_header_name(name: &str) -> Result<(), &'static str> {
    const SEPARATORS: &[u8] = b":()<>@,;\\\"/[]?={}";
    if name.is_empty()
        || !name
            .bytes()
            .all(|b| b.is_ascii_graphic() && !SEPARATORS.contains(&b))
    {
        return Err("invalid fetch header name");
    }
    Ok(())
}

fn percent_decode(input: &str) -> Vec<u8> {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut idx = 0usize;
    while idx < bytes.len() {
        if bytes[idx] == b'%'
            && idx + 2 < bytes.len()
            && let (Some(hi), Some(lo)) = (
                (bytes[idx + 1] as char).to_digit(16),
                (bytes[idx + 2] as char).to_digit(16),
            )
        {
            out.push(((hi as u8) << 4) | (lo as u8));
            idx += 3;
            continue;
        }
        out.push(bytes[idx]);
        idx += 1;
    }
    out
}

fn decode_base64(input: &str) -> Option<Vec<u8>> {
    let clean: Vec<u8> = input.bytes().filter(|b| !b.is_ascii_whitespace()).collect();
    if !clean.len().is_multiple_of(4) {
        return None;
    }
    let mut out = Vec::with_capacity(clean.len() / 4 * 3);
    for chunk in clean.as_chunks::<4>().0 {
        let a = base64_val(chunk[0])?;
        let b = base64_val(chunk[1])?;
        out.push((a << 2) | (b >> 4));
        if chunk[2] != b'=' {
            let c = base64_val(chunk[2])?;
            out.push((b << 4) | (c >> 2));
            if chunk[3] != b'=' {
                let d = base64_val(chunk[3])?;
                out.push((c << 6) | d);
            }
        }
    }
    Some(out)
}

fn base64_val(b: u8) -> Option<u8> {
    match b {
        b'A'..=b'Z' => Some(b - b'A'),
        b'a'..=b'z' => Some(b - b'a' + 26),
        b'0'..=b'9' => Some(b - b'0' + 52),
        b'+' => Some(62),
        b'/' => Some(63),
        _ => None,
    }
}
