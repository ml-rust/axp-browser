//! Host-brokered `fetch(input, init?)` binding and request parsing for `ecmar`.

use std::any::Any;

use axp_browser_ipc::WireCredentialsMode;
use ecmar::{EcmaResult, Handle, HostData, JsValue, Vm};

use crate::js::backend::JsFetchResponse;
use crate::js::dom_bridge::{check_string_limit, with_bridge};
use crate::js::ecmar_rt::{
    arg, arg_opt_str, arg_str, get_prop, get_this_data, get_vm_data, make_dom_exception_obj,
    make_pending_promise, make_rejected_promise, make_resolved_promise, make_type_error_obj,
    pin_internal_gc_root, range_error, set_vm_data, type_error,
};
use crate::js::fetch_response::{FetchHeadersData, build_fetch_response_object, reject_type_error};
use crate::js::gc_roots::{push_gc_root, restore_gc_roots, save_gc_roots};
use crate::js::http_cache::FetchCacheMode;

#[path = "fetch_stream.rs"]
pub(crate) mod stream;

const MAX_FETCH_HEADERS: usize = 64;
const MAX_PENDING_FETCH_PROMISES: usize = 2_048;

type HeaderList = Vec<(String, String)>;

pub(super) struct PendingFetchEntry {
    request_id: u64,
    method: String,
    doc_id: Option<u32>,
    signal_id: Option<u64>,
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
    pin_internal_gc_root(vm, holder);
    set_vm_data(vm, PendingFetchRoot(holder));
    Ok(holder)
}

/// Drop any pending `fetch()` promises belonging to torn-down child iframe `doc_id`.
pub(crate) fn cancel_doc_fetches(vm: &mut Vm, doc_id: u32) {
    let mut cancelled = Vec::new();
    if let Some(root) = get_vm_data::<PendingFetchRoot>(vm).copied()
        && let Some(store) = vm.host_data_mut::<PendingFetchPromises>(root.0)
    {
        store.entries.retain(|e| {
            if e.doc_id == Some(doc_id) {
                cancelled.push(e.request_id);
                false
            } else {
                true
            }
        });
    }
    record_cancelled_fetches(vm, &cancelled);
}

/// Immediately reject any pending `fetch()` promises bound to `signal_id` and queue
/// host-side network cancellation for their `request_id`s.
pub(crate) fn abort_pending_fetches_for_signal(
    vm: &mut Vm,
    signal_id: u64,
    reason: JsValue,
) -> EcmaResult<()> {
    let Some(root) = get_vm_data::<PendingFetchRoot>(vm).copied() else {
        return Ok(());
    };
    let mut aborted = Vec::new();
    if let Some(store) = vm.host_data_mut::<PendingFetchPromises>(root.0) {
        let mut kept = Vec::with_capacity(store.entries.len());
        for entry in std::mem::take(&mut store.entries) {
            if entry.signal_id == Some(signal_id) {
                aborted.push(entry);
            } else {
                kept.push(entry);
            }
        }
        store.entries = kept;
    }
    if aborted.is_empty() {
        return Ok(());
    }
    let ids: Vec<u64> = aborted.iter().map(|e| e.request_id).collect();
    record_cancelled_fetches(vm, &ids);
    let mark = save_gc_roots(vm);
    push_gc_root(vm, reason);
    for entry in &aborted {
        push_gc_root(vm, entry.reject);
    }
    for entry in aborted {
        let _ = vm.call_value(entry.reject, JsValue::undefined(), &[reason]);
    }
    restore_gc_roots(vm, mark);
    Ok(())
}

pub(super) fn peek_pending_fetch_doc_id(vm: &Vm, request_id: u64) -> Option<Option<u32>> {
    let root = get_vm_data::<PendingFetchRoot>(vm)?;
    let store = vm.host_data::<PendingFetchPromises>(root.0)?;
    store
        .entries
        .iter()
        .find(|e| e.request_id == request_id)
        .map(|e| e.doc_id)
}

pub(super) fn take_pending_fetch_entry(vm: &mut Vm, request_id: u64) -> Option<PendingFetchEntry> {
    let root = get_vm_data::<PendingFetchRoot>(vm).copied()?;
    let store = vm.host_data_mut::<PendingFetchPromises>(root.0)?;
    let pos = store
        .entries
        .iter()
        .position(|e| e.request_id == request_id)?;
    Some(store.entries.remove(pos))
}

pub(crate) fn record_cancelled_fetches(vm: &Vm, ids: &[u64]) {
    if ids.is_empty() {
        return;
    }
    let _ = with_bridge(vm, |state| {
        for &id in ids {
            state.pending_fetches.retain(|pf| pf.request_id != id);
            if !state.cancelled_fetch_ids.contains(&id) {
                state.cancelled_fetch_ids.push(id);
            }
        }
    });
}

pub(crate) struct ParsedFetchInit {
    pub(crate) method: String,
    pub(crate) headers: HeaderList,
    pub(crate) body: Option<Vec<u8>>,
    pub(crate) aborted: bool,
    pub(crate) signal_id: Option<u64>,
    pub(crate) credentials: WireCredentialsMode,
    pub(crate) timeout_ms: Option<u32>,
    pub(crate) cache_mode: FetchCacheMode,
}

fn opt_prop_str(vm: &mut Vm, obj: Handle, key: &str) -> EcmaResult<Option<String>> {
    let val = get_prop(vm, obj, key)?;
    if val.is_nullish() {
        return Ok(None);
    }
    Ok(Some(vm.format_value(val)))
}

fn js_string_value(vm: &Vm, val: JsValue) -> Option<String> {
    val.as_handle()
        .and_then(|h| vm.heap.get_string(h))
        .map(|s| s.into_owned())
}

/// Host-brokered `fetch(input, init?)` returning a `Promise<Response>`.
pub(crate) fn global_fetch(vm: &mut Vm, _this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let (raw_url, req_obj) = extract_fetch_input(vm, arg(args, 0))?;
    let max_bytes = with_bridge(vm, |state| state.limits.max_string_bytes)?;
    check_string_limit(&raw_url, max_bytes, "fetch URL")?;

    let ParsedFetchInit {
        method,
        headers: request_headers,
        body: body_bytes,
        aborted,
        signal_id,
        credentials,
        timeout_ms,
        cache_mode,
    } = match parse_fetch_init(vm, req_obj, arg(args, 1), max_bytes)? {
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

    let lookup = with_bridge(vm, |state| {
        if cache_mode == FetchCacheMode::OnlyIfCached {
            let active_url = state.active_document_url();
            let req_origin = crate::js::http_cache::origin_key_from_url(active_url);
            let resolved = active_url
                .and_then(|base| url::Url::parse(base).ok())
                .and_then(|base| base.join(&raw_url).ok())
                .map(|u| u.to_string());
            return state
                .fetch_cache
                .lookup_http_cache(
                    &req_origin,
                    &method,
                    &raw_url,
                    resolved.as_deref(),
                    credentials.as_header_str(),
                    cache_mode,
                    &request_headers,
                )
                .ok_or(0u64);
        }
        state.lookup_or_record_fetch(
            &raw_url,
            &method,
            request_headers,
            body_bytes,
            credentials,
            timeout_ms,
            cache_mode,
        )
    })?;
    match lookup {
        Ok(resp) if resp.timed_out => {
            let reason = make_dom_exception_obj(vm, "TimeoutError", "The operation timed out.")?;
            make_rejected_promise(vm, reason)
        }
        Ok(resp) if resp.status == 0 => reject_type_error("fetch network error", vm),
        Ok(mut resp) => {
            if method == "HEAD" {
                resp.clear_body();
            }
            let obj = build_fetch_response_object(resp, vm)?;
            make_resolved_promise(vm, JsValue::from_handle(obj))
        }
        Err(0) => reject_type_error("fetch only-if-cached miss", vm),
        Err(request_id) => record_pending_fetch_promise(vm, request_id, method, signal_id),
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
                    body_bytes: std::sync::Arc::new(if method == "HEAD" {
                        Vec::new()
                    } else {
                        bytes
                    }),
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
                    resp.clear_body();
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

fn record_pending_fetch_promise(
    vm: &mut Vm,
    request_id: u64,
    method: String,
    signal_id: Option<u64>,
) -> EcmaResult<JsValue> {
    let root = ensure_pending_fetches(vm)?;
    if let Some(store) = vm.host_data::<PendingFetchPromises>(root)
        && store.entries.len() >= MAX_PENDING_FETCH_PROMISES
    {
        return reject_type_error("too many pending fetch requests", vm);
    }
    let doc_id = with_bridge(vm, |state| state.active_doc)?;
    let (promise, resolve, reject) = make_pending_promise(vm)?;
    if let Some(store) = vm.host_data_mut::<PendingFetchPromises>(root) {
        store.entries.push(PendingFetchEntry {
            request_id,
            method,
            doc_id,
            signal_id,
            resolve,
            reject,
        });
    }
    Ok(JsValue::from_handle(promise))
}

/// Settle any pending `fetch()` promises whose unique `request_id` response has arrived,
/// consuming and dropping each delivered response once settled.
pub(crate) fn resolve_pending_fetch_promises(vm: &mut Vm) -> EcmaResult<usize> {
    let mut resolved_count = stream::drain_streaming_fetches(vm)?;
    let Some(root) = get_vm_data::<PendingFetchRoot>(vm).copied() else {
        return Ok(resolved_count);
    };
    let drained: Vec<PendingFetchEntry> = vm
        .host_data_mut::<PendingFetchPromises>(root.0)
        .map(|store| std::mem::take(&mut store.entries))
        .unwrap_or_default();
    if drained.is_empty() {
        return Ok(resolved_count);
    }
    let mut ready: Vec<(PendingFetchEntry, JsFetchResponse)> = Vec::new();
    let mut still_pending: Vec<PendingFetchEntry> = Vec::new();
    for entry in drained {
        let lookup = with_bridge(vm, |state| {
            state.take_fetch_response_by_id(entry.request_id)
        })?;
        match lookup {
            Some(resp) => ready.push((entry, resp)),
            None => still_pending.push(entry),
        }
    }
    if let Some(store) = vm.host_data_mut::<PendingFetchPromises>(root.0) {
        store.entries = still_pending;
    }

    resolved_count += ready.len();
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
                            resp.clear_body();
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

fn opt_str_from_init_or_req(
    vm: &mut Vm,
    init_obj: Option<Handle>,
    req_obj: Option<Handle>,
    key: &str,
) -> EcmaResult<Option<String>> {
    if let Some(init) = init_obj
        && let Some(val) = opt_prop_str(vm, init, key)?
    {
        return Ok(Some(val));
    }
    if let Some(req) = req_obj {
        return opt_prop_str(vm, req, key);
    }
    Ok(None)
}

pub(crate) fn parse_fetch_init(
    vm: &mut Vm,
    req_obj: Option<Handle>,
    init_val: JsValue,
    max_bytes: usize,
) -> EcmaResult<Result<ParsedFetchInit, &'static str>> {
    let init_obj = if init_val.is_nullish() {
        None
    } else if let Some(h) = init_val.as_handle() {
        Some(h)
    } else {
        return Ok(Err("fetch init must be an object"));
    };

    if init_obj.is_none() && req_obj.is_none() {
        return Ok(Ok(ParsedFetchInit {
            method: "GET".to_owned(),
            headers: Vec::new(),
            body: None,
            aborted: false,
            signal_id: None,
            credentials: WireCredentialsMode::SameOrigin,
            timeout_ms: None,
            cache_mode: FetchCacheMode::Default,
        }));
    }

    let (aborted, timeout_ms, signal_id) = parse_fetch_signal_merged(vm, init_obj, req_obj)?;

    let credentials = match opt_str_from_init_or_req(vm, init_obj, req_obj, "credentials")? {
        None => WireCredentialsMode::SameOrigin,
        Some(raw) => match raw.as_str() {
            "omit" => WireCredentialsMode::Omit,
            "same-origin" => WireCredentialsMode::SameOrigin,
            "include" => WireCredentialsMode::Include,
            _ => return Ok(Err("invalid fetch credentials mode")),
        },
    };

    let cache_mode = match opt_str_from_init_or_req(vm, init_obj, req_obj, "cache")? {
        None => FetchCacheMode::Default,
        Some(raw) => match raw.as_str() {
            "default" | "no-store" | "reload" | "no-cache" | "force-cache" | "only-if-cached" => {
                FetchCacheMode::parse(&raw)
            }
            _ => return Ok(Err("invalid fetch cache mode")),
        },
    };

    let method = match opt_str_from_init_or_req(vm, init_obj, req_obj, "method")? {
        None => "GET".to_owned(),
        Some(raw_method) => {
            check_string_limit(&raw_method, max_bytes, "fetch method")?;
            match parse_fetch_method(&raw_method) {
                Ok(normalized) => normalized,
                Err(msg) => return Ok(Err(msg)),
            }
        }
    };

    let headers = match parse_fetch_headers_merged(vm, init_obj, req_obj, max_bytes)? {
        Ok(parsed) => parsed,
        Err(msg) => return Ok(Err(msg)),
    };

    let body = parse_fetch_body_merged(vm, init_obj, req_obj, max_bytes)?;

    Ok(Ok(ParsedFetchInit {
        method,
        headers,
        body,
        aborted,
        signal_id,
        credentials,
        timeout_ms,
        cache_mode,
    }))
}

fn parse_signal_handle(vm: &mut Vm, sig: Handle) -> EcmaResult<(bool, Option<u32>, Option<u64>)> {
    let aborted_val = get_prop(vm, sig, "aborted")?;
    let aborted = vm.is_truthy(aborted_val);
    let raw_timeout = get_prop(vm, sig, "__axp_timeout_ms")?;
    let timeout_ms = if raw_timeout.is_nullish() {
        None
    } else {
        let ms = vm.to_number(raw_timeout);
        (ms.is_finite() && ms > 0.0).then_some(ms.clamp(1.0, 30_000.0) as u32)
    };
    let signal_id = crate::js::web_std::read_abort_signal_id(vm, JsValue::from_handle(sig));
    Ok((aborted, timeout_ms, signal_id))
}

fn parse_fetch_signal_merged(
    vm: &mut Vm,
    init_obj: Option<Handle>,
    req_obj: Option<Handle>,
) -> EcmaResult<(bool, Option<u32>, Option<u64>)> {
    if let Some(init) = init_obj {
        let sig_val = get_prop(vm, init, "signal")?;
        if !sig_val.is_undefined() {
            return match sig_val.as_handle() {
                Some(sig) => parse_signal_handle(vm, sig),
                None => Ok((false, None, None)),
            };
        }
    }
    if let Some(req) = req_obj
        && let Some(sig) = get_prop(vm, req, "signal")?.as_handle()
    {
        return parse_signal_handle(vm, sig);
    }
    Ok((false, None, None))
}

fn parse_fetch_headers_merged(
    vm: &mut Vm,
    init_obj: Option<Handle>,
    req_obj: Option<Handle>,
    max_bytes: usize,
) -> EcmaResult<Result<HeaderList, &'static str>> {
    if let Some(init) = init_obj {
        let val = get_prop(vm, init, "headers")?;
        if !val.is_nullish() {
            return parse_fetch_headers(vm, val, max_bytes);
        }
    }
    if let Some(req) = req_obj {
        let val = get_prop(vm, req, "headers")?;
        if !val.is_nullish() {
            return parse_fetch_headers(vm, val, max_bytes);
        }
    }
    Ok(Ok(Vec::new()))
}

fn parse_fetch_body_merged(
    vm: &mut Vm,
    init_obj: Option<Handle>,
    req_obj: Option<Handle>,
    max_bytes: usize,
) -> EcmaResult<Option<Vec<u8>>> {
    if let Some(init) = init_obj {
        let val = get_prop(vm, init, "body")?;
        if !val.is_undefined() {
            if val.is_null() {
                return Ok(None);
            }
            let body_str = vm.format_value(val);
            check_string_limit(&body_str, max_bytes, "fetch body")?;
            return Ok(Some(body_str.into_bytes()));
        }
    }
    if let Some(req) = req_obj {
        if let Some(bytes) = crate::js::web_modern::extract_request_body_bytes(vm, req) {
            if bytes.is_empty() {
                return Ok(None);
            }
            if bytes.len() > max_bytes {
                return Err(range_error("fetch body exceeds maximum string bytes"));
            }
            return Ok(Some(bytes));
        }
        if let Some(body_str) = opt_prop_str(vm, req, "body")? {
            check_string_limit(&body_str, max_bytes, "fetch body")?;
            return Ok(Some(body_str.into_bytes()));
        }
    }
    Ok(None)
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
    if let Some(entries) = crate::js::web_std::extract_headers_entries(vm, obj) {
        return Ok(Ok(entries));
    }
    if vm.heap.array(obj).is_some() {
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
    let pairs: Vec<JsValue> = match vm.heap.array(arr_handle) {
        Some(elems) => elems.iter().take(MAX_FETCH_HEADERS).copied().collect(),
        None => return Ok(Err("fetch headers array invalid")),
    };
    let mut out = Vec::with_capacity(pairs.len());
    for pair_val in pairs {
        let Some(pair_handle) = pair_val.as_handle() else {
            return Ok(Err("fetch header entry must be a [name, value] pair"));
        };
        let (name, val) = match vm.heap.array(pair_handle) {
            Some(elems) => (
                arg_str(vm, &elems, 0),
                arg_opt_str(vm, &elems, 1).unwrap_or_default(),
            ),
            None => {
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
    let keys: Vec<String> = match vm.heap.obj(obj) {
        Some(o) => vm
            .shapes
            .keys(o.shape())
            .iter()
            .filter(|k| !k.is_private())
            .take(MAX_FETCH_HEADERS)
            .map(|k| vm.shapes.key_name(*k).into_owned())
            .collect(),
        None => return Ok(Ok(Vec::new())),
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

pub(crate) fn extract_fetch_input(
    vm: &mut Vm,
    input: JsValue,
) -> EcmaResult<(String, Option<Handle>)> {
    if input.is_undefined() {
        return Err(type_error("fetch requires a URL argument"));
    }
    if let Some(obj) = input.as_handle() {
        if let Some(s) = vm.heap.get_string(obj) {
            let owned = s.into_owned();
            if owned.is_empty() {
                return Err(type_error("fetch requires a URL argument"));
            }
            return Ok((owned, None));
        }
        let url_val = get_prop(vm, obj, "url")?;
        if let Some(url_str) = js_string_value(vm, url_val) {
            if url_str.is_empty() {
                return Err(type_error("fetch requires a URL argument"));
            }
            return Ok((url_str, Some(obj)));
        }
        let href_val = get_prop(vm, obj, "href")?;
        if let Some(href_str) = js_string_value(vm, href_val) {
            if href_str.is_empty() {
                return Err(type_error("fetch requires a URL argument"));
            }
            return Ok((href_str, None));
        }
        let to_str = get_prop(vm, obj, "toString")?;
        if crate::js::web_std::is_callable(vm, to_str) {
            let res = vm.call_value(to_str, input, &[])?;
            let coerced = vm.format_value(res);
            if coerced.is_empty() {
                return Err(type_error("fetch requires a URL argument"));
            }
            return Ok((coerced, None));
        }
    }
    let coerced = vm.format_value(input);
    if coerced.is_empty() {
        return Err(type_error("fetch requires a URL argument"));
    }
    Ok((coerced, None))
}

pub(crate) use crate::js::data_url::decode_data_url;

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
        "GET" | "HEAD" | "POST" | "PUT" | "DELETE" | "OPTIONS" | "PATCH" | "QUERY" => Ok(upper),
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

#[cfg(test)]
mod tests {
    use axp_browser_ipc::WireCredentialsMode;

    use crate::dom::parse_html_chunked;
    use crate::js::{JsLimits, execute_document_scripts};

    #[test]
    fn fetch_accepts_request_url_and_init_overrides() {
        let html = r#"<!doctype html><html><body><script>
            var req = new Request("https://example.com/a", {
                method: "POST",
                headers: { "X-Test": "1" },
                body: "hi",
                credentials: "include"
            });
            fetch(req).catch(function() {});
            fetch(new URL("https://example.com/b")).catch(function() {});
            fetch(req, { method: "PUT" }).catch(function() {});
            fetch({ toString: function() { return "https://example.com/c"; } }).catch(function() {});
        </script></body></html>"#;
        let mut dom = parse_html_chunked(html);
        let outcome =
            execute_document_scripts(&mut dom, JsLimits::default()).expect("script should run");
        assert_eq!(outcome.pending_fetches.len(), 4);

        let f0 = &outcome.pending_fetches[0];
        assert_eq!(f0.url, "https://example.com/a");
        assert_eq!(f0.method, "POST");
        assert_eq!(f0.headers, vec![("X-Test".to_owned(), "1".to_owned())]);
        assert_eq!(f0.body.as_deref(), Some(b"hi".as_slice()));
        assert_eq!(f0.credentials, WireCredentialsMode::Include);

        let f1 = &outcome.pending_fetches[1];
        assert_eq!(f1.url, "https://example.com/b");
        assert_eq!(f1.method, "GET");
        assert!(f1.headers.is_empty());
        assert_eq!(f1.body, None);

        let f2 = &outcome.pending_fetches[2];
        assert_eq!(f2.url, "https://example.com/a");
        assert_eq!(f2.method, "PUT");
        assert_eq!(f2.headers, vec![("X-Test".to_owned(), "1".to_owned())]);
        assert_eq!(f2.body.as_deref(), Some(b"hi".as_slice()));
        assert_eq!(f2.credentials, WireCredentialsMode::Include);

        let f3 = &outcome.pending_fetches[3];
        assert_eq!(f3.url, "https://example.com/c");
        assert_eq!(f3.method, "GET");
    }

    #[test]
    fn fetch_rejects_undefined_and_empty_url_and_respects_request_signal() {
        let html = r#"<!doctype html><html><body><div id="out"></div><script>
            var errs = 0;
            try { fetch(); } catch (e) { if (e instanceof TypeError) errs++; }
            try { fetch(""); } catch (e) { if (e instanceof TypeError) errs++; }
            var ac = new AbortController();
            ac.abort();
            var req = new Request("https://example.com/aborted", { signal: ac.signal });
            var abortedName = "";
            fetch(req).catch(function(err) {
                abortedName = err && err.name ? err.name : "";
                document.getElementById("out").textContent = errs + ":" + abortedName;
            });
        </script></body></html>"#;
        let mut dom = parse_html_chunked(html);
        let outcome =
            execute_document_scripts(&mut dom, JsLimits::default()).expect("script should run");
        assert!(outcome.pending_fetches.is_empty());
        let out_slot = dom
            .iter_slots()
            .find(|s| s.attr("id") == Some("out"))
            .expect("out div");
        assert_eq!(dom.text_content(out_slot.slot_index).trim(), "2:AbortError");
    }

    #[test]
    fn parse_fetch_method_accepts_query() {
        assert_eq!(super::parse_fetch_method("query"), Ok("QUERY".to_owned()));
        assert_eq!(super::parse_fetch_method("QUERY"), Ok("QUERY".to_owned()));
        assert!(super::parse_fetch_method("CONNECT").is_err());
        assert!(super::parse_fetch_method("TRACE").is_err());
    }
}
