//! Origin-partitioned Cache API (`window.caches`, `CacheStorage`, `Cache`) for `ecmar`.

use std::any::Any;
use std::collections::BTreeMap;

use ecmar::{EcmaResult, Handle, HeapKind, HostData, JsValue, Vm};
use url::Url;

use crate::js::backend::JsFetchResponse;
use crate::js::blob::BlobData;
use crate::js::dom_bridge::with_bridge;
use crate::js::ecmar_rt::{
    alloc_array, alloc_object, arg, arg_str, define_method, define_readonly_prop, get_prop,
    get_this_data, get_vm_data, get_vm_data_mut, install_host_data_object, js_bool, js_str,
    js_undef, make_dom_exception_obj, make_rejected_promise, make_resolved_promise, set_prop,
    set_vm_data, type_error,
};
use crate::js::fetch_response::{ResponseBlobData, build_fetch_response_object};
use crate::js::http_cache::origin_key_from_url;

use super::collections::extract_headers_entries;
use super::helpers::is_callable;

/// Maximum number of named caches allowed per origin.
pub const MAX_CACHES_PER_ORIGIN: usize = 32;

/// Maximum total cached payload bytes allowed across all origins in a realm.
pub const MAX_TOTAL_CACHE_BYTES: usize = 32 * 1024 * 1024;

#[derive(Clone)]
struct CacheEntry {
    url: String,
    status: u16,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
}

impl CacheEntry {
    fn byte_size(&self) -> usize {
        let headers_len: usize = self
            .headers
            .iter()
            .map(|(k, v)| k.len().saturating_add(v.len()))
            .sum();
        self.url
            .len()
            .saturating_add(headers_len)
            .saturating_add(self.body.len())
    }

    fn to_fetch_response(&self) -> JsFetchResponse {
        JsFetchResponse {
            status: self.status,
            url: self.url.clone(),
            headers: self.headers.clone(),
            body_bytes: std::sync::Arc::new(self.body.clone()),
            timed_out: false,
        }
    }
}

struct CacheBucket {
    name: String,
    entries: Vec<CacheEntry>,
}

impl CacheBucket {
    fn byte_size(&self) -> usize {
        self.entries
            .iter()
            .fold(0usize, |acc, e| acc.saturating_add(e.byte_size()))
    }
}

#[derive(Default)]
struct CacheStorageState {
    origins: BTreeMap<String, Vec<CacheBucket>>,
    total_bytes: usize,
}

impl CacheStorageState {
    fn bucket_mut(&mut self, origin: &str, name: &str) -> Option<&mut CacheBucket> {
        self.origins
            .get_mut(origin)?
            .iter_mut()
            .find(|b| b.name == name)
    }

    fn bucket(&self, origin: &str, name: &str) -> Option<&CacheBucket> {
        self.origins.get(origin)?.iter().find(|b| b.name == name)
    }

    fn put_entry(&mut self, origin: &str, name: &str, entry: CacheEntry) -> Result<(), usize> {
        let new_bytes = entry.byte_size();
        let buckets = self.origins.entry(origin.to_owned()).or_default();
        let Some(bucket) = buckets.iter_mut().find(|b| b.name == name) else {
            return Ok(());
        };
        let old_bytes = bucket
            .entries
            .iter()
            .find(|e| e.url == entry.url)
            .map_or(0, CacheEntry::byte_size);
        let projected = self
            .total_bytes
            .saturating_sub(old_bytes)
            .saturating_add(new_bytes);
        if projected > MAX_TOTAL_CACHE_BYTES {
            return Err(projected);
        }
        self.total_bytes = projected;
        if let Some(existing) = bucket.entries.iter_mut().find(|e| e.url == entry.url) {
            *existing = entry;
        } else {
            bucket.entries.push(entry);
        }
        Ok(())
    }
}

struct CacheRef {
    origin: String,
    name: String,
}

impl HostData for CacheRef {
    fn as_any(&self) -> &dyn Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }
}

/// Install `window.caches` (`CacheStorage`) and initialize the per-realm cache store.
pub(crate) fn install_cache_api(vm: &mut Vm, window: Handle) -> EcmaResult<()> {
    set_vm_data(vm, CacheStorageState::default());
    let storage = alloc_object(vm)?;
    define_method(vm, storage, "open", Box::new(caches_open))?;
    define_method(vm, storage, "has", Box::new(caches_has))?;
    define_method(vm, storage, "delete", Box::new(caches_delete))?;
    define_method(vm, storage, "keys", Box::new(caches_keys))?;
    define_method(vm, storage, "match", Box::new(caches_match))?;
    let val = JsValue::from_handle(storage);
    set_prop(vm, window, "caches", val)?;
    vm.set_global("caches", val);
    Ok(())
}

fn active_base_url(vm: &mut Vm) -> Option<String> {
    if let Ok(Some(url)) = with_bridge(vm, |state| state.active_document_url().map(str::to_owned))
        && !url.is_empty()
    {
        return Some(url);
    }
    let loc = vm.get_global("location")?.as_handle()?;
    let href = get_prop(vm, loc, "href").ok()?;
    let s = vm.format_value(href);
    (!s.is_empty()).then_some(s)
}

fn active_origin(vm: &mut Vm) -> String {
    let url = active_base_url(vm);
    origin_key_from_url(url.as_deref())
}

fn normalize_request_url(vm: &mut Vm, val: JsValue) -> String {
    let raw = if let Some(h) = val.as_handle()
        && h.kind() == HeapKind::Object
        && let Ok(u) = get_prop(vm, h, "url")
        && !u.is_undefined()
    {
        vm.format_value(u)
    } else {
        vm.format_value(val)
    };
    if let Ok(parsed) = Url::parse(&raw) {
        return parsed.to_string();
    }
    if let Some(base) = active_base_url(vm)
        && let Ok(base_url) = Url::parse(&base)
        && let Ok(joined) = base_url.join(&raw)
    {
        return joined.to_string();
    }
    raw
}

fn read_ignore_search(vm: &mut Vm, opts: JsValue) -> bool {
    opts.as_handle()
        .and_then(|h| get_prop(vm, h, "ignoreSearch").ok())
        .is_some_and(|v| vm.is_truthy(v))
}

fn strip_query(u: &str) -> &str {
    u.split('?').next().unwrap_or(u)
}

fn url_matches(entry_url: &str, query_url: &str, ignore_search: bool) -> bool {
    if entry_url == query_url {
        return true;
    }
    ignore_search && strip_query(entry_url) == strip_query(query_url)
}

fn reject_dom_exception(vm: &mut Vm, name: &str, msg: &str) -> EcmaResult<JsValue> {
    let err = make_dom_exception_obj(vm, name, msg)?;
    make_rejected_promise(vm, err)
}

fn make_cache_object(vm: &mut Vm, origin: String, name: String) -> EcmaResult<Handle> {
    let obj = install_host_data_object(vm, vm.object_proto(), CacheRef { origin, name })?;
    define_method(vm, obj, "match", Box::new(cache_match))?;
    define_method(vm, obj, "matchAll", Box::new(cache_match_all))?;
    define_method(vm, obj, "put", Box::new(cache_put))?;
    define_method(vm, obj, "add", Box::new(cache_add))?;
    define_method(vm, obj, "addAll", Box::new(cache_add_all))?;
    define_method(vm, obj, "delete", Box::new(cache_delete))?;
    define_method(vm, obj, "keys", Box::new(cache_keys))?;
    Ok(obj)
}

fn make_request_stub(vm: &mut Vm, url: &str) -> EcmaResult<Handle> {
    let obj = alloc_object(vm)?;
    let url_v = js_str(vm, url)?;
    let method_v = js_str(vm, "GET")?;
    define_readonly_prop(vm, obj, "url", url_v)?;
    define_readonly_prop(vm, obj, "method", method_v)?;
    Ok(obj)
}

fn caches_open(vm: &mut Vm, _this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let origin = active_origin(vm);
    let name = arg_str(vm, args, 0);
    let overflow = {
        let Some(state) = get_vm_data_mut::<CacheStorageState>(vm) else {
            return reject_dom_exception(vm, "InvalidStateError", "CacheStorage unavailable");
        };
        let buckets = state.origins.entry(origin.clone()).or_default();
        if buckets.iter().any(|b| b.name == name) {
            false
        } else if buckets.len() >= MAX_CACHES_PER_ORIGIN {
            true
        } else {
            buckets.push(CacheBucket {
                name: name.clone(),
                entries: Vec::new(),
            });
            false
        }
    };
    if overflow {
        return reject_dom_exception(
            vm,
            "QuotaExceededError",
            "Maximum number of caches per origin exceeded",
        );
    }
    let cache = make_cache_object(vm, origin, name)?;
    make_resolved_promise(vm, JsValue::from_handle(cache))
}

fn caches_has(vm: &mut Vm, _this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let origin = active_origin(vm);
    let name = arg_str(vm, args, 0);
    let found =
        get_vm_data::<CacheStorageState>(vm).is_some_and(|s| s.bucket(&origin, &name).is_some());
    make_resolved_promise(vm, js_bool(found))
}

fn caches_delete(vm: &mut Vm, _this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let origin = active_origin(vm);
    let name = arg_str(vm, args, 0);
    let removed = get_vm_data_mut::<CacheStorageState>(vm).is_some_and(|state| {
        let Some(buckets) = state.origins.get_mut(&origin) else {
            return false;
        };
        let Some(pos) = buckets.iter().position(|b| b.name == name) else {
            return false;
        };
        let bucket = buckets.remove(pos);
        state.total_bytes = state.total_bytes.saturating_sub(bucket.byte_size());
        true
    });
    make_resolved_promise(vm, js_bool(removed))
}

fn caches_keys(vm: &mut Vm, _this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let origin = active_origin(vm);
    let names: Vec<String> = get_vm_data::<CacheStorageState>(vm)
        .and_then(|s| s.origins.get(&origin))
        .map(|buckets| buckets.iter().map(|b| b.name.clone()).collect())
        .unwrap_or_default();
    let mut vals = Vec::with_capacity(names.len());
    for name in names {
        vals.push(js_str(vm, &name)?);
    }
    let arr = alloc_array(vm, vals)?;
    make_resolved_promise(vm, JsValue::from_handle(arr))
}

fn caches_match(vm: &mut Vm, _this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let origin = active_origin(vm);
    let query_url = normalize_request_url(vm, arg(args, 0));
    let opts = arg(args, 1);
    let ignore_search = read_ignore_search(vm, opts);
    let cache_name = opts
        .as_handle()
        .and_then(|h| get_prop(vm, h, "cacheName").ok())
        .filter(|v| !v.is_undefined())
        .map(|v| vm.format_value(v));
    let matched = get_vm_data::<CacheStorageState>(vm)
        .and_then(|s| s.origins.get(&origin))
        .and_then(|buckets| {
            buckets.iter().find_map(|b| {
                if let Some(target) = &cache_name
                    && &b.name != target
                {
                    return None;
                }
                b.entries
                    .iter()
                    .find(|e| url_matches(&e.url, &query_url, ignore_search))
                    .cloned()
            })
        });
    match matched {
        Some(entry) => {
            let resp = build_fetch_response_object(entry.to_fetch_response(), vm)?;
            make_resolved_promise(vm, JsValue::from_handle(resp))
        }
        None => make_resolved_promise(vm, js_undef()),
    }
}

fn read_cache_ref(vm: &Vm, this: JsValue) -> EcmaResult<(String, String)> {
    let r =
        get_this_data::<CacheRef>(vm, this).ok_or_else(|| type_error("invalid Cache receiver"))?;
    Ok((r.origin.clone(), r.name.clone()))
}

fn cache_match(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let (origin, name) = read_cache_ref(vm, this)?;
    let query_url = normalize_request_url(vm, arg(args, 0));
    let ignore_search = read_ignore_search(vm, arg(args, 1));
    let matched = get_vm_data::<CacheStorageState>(vm)
        .and_then(|s| s.bucket(&origin, &name))
        .and_then(|b| {
            b.entries
                .iter()
                .find(|e| url_matches(&e.url, &query_url, ignore_search))
                .cloned()
        });
    match matched {
        Some(entry) => {
            let resp = build_fetch_response_object(entry.to_fetch_response(), vm)?;
            make_resolved_promise(vm, JsValue::from_handle(resp))
        }
        None => make_resolved_promise(vm, js_undef()),
    }
}

fn cache_match_all(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let (origin, name) = read_cache_ref(vm, this)?;
    let filter_url =
        (!arg(args, 0).is_undefined()).then(|| normalize_request_url(vm, arg(args, 0)));
    let ignore_search = read_ignore_search(vm, arg(args, 1));
    let entries: Vec<CacheEntry> = get_vm_data::<CacheStorageState>(vm)
        .and_then(|s| s.bucket(&origin, &name))
        .map(|b| {
            b.entries
                .iter()
                .filter(|e| {
                    filter_url
                        .as_deref()
                        .is_none_or(|q| url_matches(&e.url, q, ignore_search))
                })
                .cloned()
                .collect()
        })
        .unwrap_or_default();
    let mut vals = Vec::with_capacity(entries.len());
    for entry in entries {
        let resp = build_fetch_response_object(entry.to_fetch_response(), vm)?;
        vals.push(JsValue::from_handle(resp));
    }
    let arr = alloc_array(vm, vals)?;
    make_resolved_promise(vm, JsValue::from_handle(arr))
}

fn extract_inline_bytes(vm: &Vm, val: JsValue) -> Option<Vec<u8>> {
    let h = val.as_handle()?;
    if let Some(b) = vm.host_data::<BlobData>(h) {
        return Some(b.bytes.as_ref().clone());
    }
    if let Some(b) = vm.host_data::<ResponseBlobData>(h) {
        return Some(b.bytes.clone());
    }
    match vm.heap.cell(h) {
        Some(ecmar::heap::CellRef::ArrayBuffer(ab)) => Some(ab.data.clone()),
        Some(ecmar::heap::CellRef::TypedArray(ta)) => {
            let end = ta
                .byte_offset
                .checked_add(ta.length.saturating_mul(ta.kind.byte_width()))?;
            Some(
                vm.heap
                    .buffer_bytes(ta.buffer)?
                    .get(ta.byte_offset..end)?
                    .to_vec(),
            )
        }
        _ => None,
    }
}

fn read_response_meta(vm: &mut Vm, resp_h: Handle) -> (u16, Vec<(String, String)>) {
    let status = get_prop(vm, resp_h, "status")
        .map(|v| vm.to_number(v))
        .ok()
        .filter(|n| n.is_finite() && (100.0..=599.0).contains(n))
        .map_or(200u16, |n| n as u16);
    let headers = get_prop(vm, resp_h, "headers")
        .ok()
        .and_then(|v| v.as_handle())
        .and_then(|h| extract_headers_entries(vm, h))
        .unwrap_or_default();
    (status, headers)
}

struct CachePutOnFulfilled {
    origin: String,
    name: String,
    url: String,
    status: u16,
    headers: Vec<(String, String)>,
}

impl HostData for CachePutOnFulfilled {
    fn as_any(&self) -> &dyn Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }
}

fn run_cache_put_fulfilled(
    vm: &mut Vm,
    callee: Handle,
    _this: JsValue,
    cb_args: &[JsValue],
) -> EcmaResult<JsValue> {
    let (origin, name, url, status, headers) = match vm.host_data::<CachePutOnFulfilled>(callee) {
        Some(d) => (
            d.origin.clone(),
            d.name.clone(),
            d.url.clone(),
            d.status,
            d.headers.clone(),
        ),
        None => return Ok(js_undef()),
    };
    let body = extract_inline_bytes(vm, arg(cb_args, 0)).unwrap_or_default();
    let entry = CacheEntry {
        url,
        status,
        headers,
        body,
    };
    let put_res = get_vm_data_mut::<CacheStorageState>(vm)
        .ok_or_else(|| type_error("CacheStorage unavailable"))?
        .put_entry(&origin, &name, entry);
    match put_res {
        Ok(()) => Ok(js_undef()),
        Err(_) => {
            let err =
                make_dom_exception_obj(vm, "QuotaExceededError", "Cache storage quota exceeded")?;
            Err(vm.throw_value(err))
        }
    }
}

fn cache_put(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let (origin, name) = read_cache_ref(vm, this)?;
    let url = normalize_request_url(vm, arg(args, 0));
    let Some(resp_h) = arg(args, 1).as_handle() else {
        return reject_dom_exception(vm, "TypeError", "Cache.put requires a Response object");
    };
    let (status, headers) = read_response_meta(vm, resp_h);
    let inline_body = get_prop(vm, resp_h, "body").ok().and_then(|v| {
        extract_inline_bytes(vm, v).or_else(|| {
            (!v.is_null()
                && !v.is_undefined()
                && v.as_handle().is_none_or(|h| h.kind() == HeapKind::String))
            .then(|| vm.format_value(v).into_bytes())
        })
    });
    if let Some(body) = inline_body {
        let entry = CacheEntry {
            url,
            status,
            headers,
            body,
        };
        let put_res = get_vm_data_mut::<CacheStorageState>(vm)
            .ok_or_else(|| type_error("CacheStorage unavailable"))?
            .put_entry(&origin, &name, entry);
        return match put_res {
            Ok(()) => make_resolved_promise(vm, js_undef()),
            Err(_) => {
                reject_dom_exception(vm, "QuotaExceededError", "Cache storage quota exceeded")
            }
        };
    }
    if let Ok(ab_fn) = get_prop(vm, resp_h, "arrayBuffer")
        && is_callable(vm, ab_fn)
    {
        let promise = vm.call_value(ab_fn, JsValue::from_handle(resp_h), &[])?;
        if let Some(p_h) = promise.as_handle()
            && let Ok(then_fn) = get_prop(vm, p_h, "then")
            && is_callable(vm, then_fn)
        {
            let on_fulfilled = vm.alloc_host_fn_with_data(
                run_cache_put_fulfilled,
                Box::new(CachePutOnFulfilled {
                    origin,
                    name,
                    url,
                    status,
                    headers,
                }),
                "",
                1,
            )?;
            return vm.call_value(then_fn, promise, &[on_fulfilled]);
        }
    }
    let entry = CacheEntry {
        url,
        status,
        headers,
        body: Vec::new(),
    };
    let put_res = get_vm_data_mut::<CacheStorageState>(vm)
        .ok_or_else(|| type_error("CacheStorage unavailable"))?
        .put_entry(&origin, &name, entry);
    match put_res {
        Ok(()) => make_resolved_promise(vm, js_undef()),
        Err(_) => reject_dom_exception(vm, "QuotaExceededError", "Cache storage quota exceeded"),
    }
}

fn cache_add(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let req = arg(args, 0);
    if req.is_undefined() {
        return reject_dom_exception(vm, "TypeError", "Cache.add requires a request");
    }
    let Some(fetch_fn) = vm.get_global("fetch").filter(|v| is_callable(vm, *v)) else {
        return reject_dom_exception(vm, "TypeError", "fetch is not available for Cache.add");
    };
    let fetch_promise = vm.call_value(fetch_fn, js_undef(), &[req])?;
    let Some(p_h) = fetch_promise.as_handle() else {
        return reject_dom_exception(vm, "TypeError", "fetch did not return a Promise");
    };
    let then_fn = get_prop(vm, p_h, "then")?;
    struct CacheAddOnResp {
        cache_val: JsValue,
        req: JsValue,
    }
    impl HostData for CacheAddOnResp {
        fn as_any(&self) -> &dyn Any {
            self
        }
        fn as_any_mut(&mut self) -> &mut dyn Any {
            self
        }
        fn trace(&self, visitor: &mut dyn FnMut(JsValue)) {
            visitor(self.cache_val);
            visitor(self.req);
        }
    }
    fn run_cache_add_resp(
        vm: &mut Vm,
        callee: Handle,
        _this: JsValue,
        cb_args: &[JsValue],
    ) -> EcmaResult<JsValue> {
        let (cache_val, req) = match vm.host_data::<CacheAddOnResp>(callee) {
            Some(d) => (d.cache_val, d.req),
            None => return Ok(js_undef()),
        };
        let resp = arg(cb_args, 0);
        let Some(cache_h) = cache_val.as_handle() else {
            return Ok(js_undef());
        };
        let put_fn = get_prop(vm, cache_h, "put")?;
        vm.call_value(put_fn, cache_val, &[req, resp])
    }
    let on_resp = vm.alloc_host_fn_with_data(
        run_cache_add_resp,
        Box::new(CacheAddOnResp {
            cache_val: this,
            req,
        }),
        "",
        1,
    )?;
    vm.call_value(then_fn, fetch_promise, &[on_resp])
}

fn cache_add_all(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let Some(list_h) = arg(args, 0).as_handle() else {
        return reject_dom_exception(vm, "TypeError", "Cache.addAll requires an array");
    };
    let len = get_prop(vm, list_h, "length")
        .map(|v| vm.to_number(v).max(0.0) as usize)
        .unwrap_or(0);
    if len == 0 {
        return make_resolved_promise(vm, js_undef());
    }
    let mut last = make_resolved_promise(vm, js_undef())?;
    for i in 0..len {
        let req = get_prop(vm, list_h, &i.to_string())?;
        last = cache_add(vm, this, &[req])?;
    }
    Ok(last)
}

fn cache_delete(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let (origin, name) = read_cache_ref(vm, this)?;
    let query_url = normalize_request_url(vm, arg(args, 0));
    let ignore_search = read_ignore_search(vm, arg(args, 1));
    let removed = get_vm_data_mut::<CacheStorageState>(vm).is_some_and(|state| {
        let mut freed = 0usize;
        let removed_any = {
            let Some(bucket) = state.bucket_mut(&origin, &name) else {
                return false;
            };
            let before = bucket.entries.len();
            bucket.entries.retain(|e| {
                let drop_it = url_matches(&e.url, &query_url, ignore_search);
                if drop_it {
                    freed = freed.saturating_add(e.byte_size());
                }
                !drop_it
            });
            bucket.entries.len() < before
        };
        state.total_bytes = state.total_bytes.saturating_sub(freed);
        removed_any
    });
    make_resolved_promise(vm, js_bool(removed))
}

fn cache_keys(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let (origin, name) = read_cache_ref(vm, this)?;
    let filter_url =
        (!arg(args, 0).is_undefined()).then(|| normalize_request_url(vm, arg(args, 0)));
    let ignore_search = read_ignore_search(vm, arg(args, 1));
    let urls: Vec<String> = get_vm_data::<CacheStorageState>(vm)
        .and_then(|s| s.bucket(&origin, &name))
        .map(|b| {
            b.entries
                .iter()
                .filter(|e| {
                    filter_url
                        .as_deref()
                        .is_none_or(|q| url_matches(&e.url, q, ignore_search))
                })
                .map(|e| e.url.clone())
                .collect()
        })
        .unwrap_or_default();
    let mut vals = Vec::with_capacity(urls.len());
    for u in urls {
        vals.push(JsValue::from_handle(make_request_stub(vm, &u)?));
    }
    let arr = alloc_array(vm, vals)?;
    make_resolved_promise(vm, JsValue::from_handle(arr))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::js::ecmar_rt::alloc_object;
    use ecmar::Realm;

    fn setup_with_url(url: &str) -> Realm {
        let mut realm = Realm::new().unwrap();
        let win = alloc_object(realm.vm_mut()).unwrap();
        let loc = alloc_object(realm.vm_mut()).unwrap();
        let href = js_str(realm.vm_mut(), url).unwrap();
        set_prop(realm.vm_mut(), loc, "href", href).unwrap();
        set_prop(realm.vm_mut(), win, "location", JsValue::from_handle(loc)).unwrap();
        realm
            .vm_mut()
            .set_global("location", JsValue::from_handle(loc));
        crate::js::dom_exception::install_dom_exception(realm.vm_mut(), win).unwrap();
        install_cache_api(realm.vm_mut(), win).unwrap();
        realm
            .vm_mut()
            .set_global("window", JsValue::from_handle(win));
        realm
    }

    #[test]
    fn caches_open_put_match_delete_keys_and_origin_isolation() {
        let mut realm = setup_with_url("https://a.example/app/");
        realm
            .eval(
                r#"
                var out = "";
                caches.open("v1").then(function(c) {
                    return c.put("/data.json", {
                        status: 200,
                        headers: { "content-type": "application/json" },
                        body: '{"ok":true}'
                    }).then(function() {
                        return c.match("/data.json");
                    }).then(function(r) {
                        out += r.status + ":";
                        return r.text();
                    }).then(function(t) {
                        out += t + ":";
                        return c.keys();
                    }).then(function(ks) {
                        out += ks.length + ":";
                        return caches.has("v1");
                    }).then(function(h) {
                        out += h + ":";
                        return c.delete("/data.json");
                    }).then(function(d) {
                        out += d + ":";
                        return caches.keys();
                    }).then(function(ck) {
                        out += ck.join(",") + ":";
                        return caches.delete("v1");
                    }).then(function(cd) {
                        out += cd;
                    });
                });
                "#,
            )
            .unwrap();
        realm.vm_mut().drain_microtasks().unwrap();
        let out = realm.vm_mut().get_global("out").unwrap();
        assert_eq!(
            realm.vm_mut().format_value(out),
            "200:{\"ok\":true}:1:true:true:v1:true"
        );

        // Origin isolation check: populate origin A, switch to origin B.
        realm
            .eval(r#"caches.open("shared").then(function(c) { c.put("/secret", { status: 200, body: "A" }); });"#)
            .unwrap();
        realm.vm_mut().drain_microtasks().unwrap();

        let loc = realm
            .vm_mut()
            .get_global("location")
            .unwrap()
            .as_handle()
            .unwrap();
        let b_href = js_str(realm.vm_mut(), "https://b.example/").unwrap();
        set_prop(realm.vm_mut(), loc, "href", b_href).unwrap();
        realm
            .eval(
                r#"
                var isolated = "";
                caches.keys().then(function(k) {
                    isolated += k.length + ":";
                    return caches.has("shared");
                }).then(function(h) {
                    isolated += h;
                });
                "#,
            )
            .unwrap();
        realm.vm_mut().drain_microtasks().unwrap();
        let iso = realm.vm_mut().get_global("isolated").unwrap();
        assert_eq!(realm.vm_mut().format_value(iso), "0:false");
    }
}
