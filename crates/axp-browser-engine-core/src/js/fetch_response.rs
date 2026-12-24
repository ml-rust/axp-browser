//! `fetch()` `Response` and `Headers` JS object construction and body consumption helpers.

use std::any::Any;
use std::cell::Cell;

use ecmar::heap::{HeapObject, JsArrayBuffer, JsTypedArray, TypedArrayKind};
use ecmar::{EcmaResult, Handle, HostData, JsValue, Vm};

use crate::js::backend::JsFetchResponse;
use crate::js::ecmar_rt::{
    PairIterKind, alloc_array, alloc_object, arg, arg_f64, arg_str, build_pair_iterator,
    define_accessor, define_method, define_readonly_prop, define_symbol_iterator, get_this_data,
    install_host_data_object, js_bool, js_null, js_num, js_str, make_rejected_promise,
    make_resolved_promise, make_type_error_obj, set_prop, type_error,
};

/// Header list attached to a `Response.headers` object.
#[derive(Clone)]
pub(crate) struct FetchHeadersData {
    pub(crate) headers: Vec<(String, String)>,
}

impl HostData for FetchHeadersData {
    fn as_any(&self) -> &dyn Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }
}

/// Internal byte payload attached to a `Blob`-compatible JS object returned by `Response.blob()`.
#[derive(Clone)]
pub(crate) struct ResponseBlobData {
    pub(crate) bytes: Vec<u8>,
    pub(crate) content_type: String,
}

impl HostData for ResponseBlobData {
    fn as_any(&self) -> &dyn Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }
}

struct FetchResponseData {
    status: u16,
    url: String,
    headers: Vec<(String, String)>,
    body_bytes: std::sync::Arc<Vec<u8>>,
    body_used: Cell<bool>,
}

impl HostData for FetchResponseData {
    fn as_any(&self) -> &dyn Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }
}

/// Return a rejected Promise carrying a `TypeError` object.
pub(crate) fn reject_type_error(msg: &str, vm: &mut Vm) -> EcmaResult<JsValue> {
    let reason = make_type_error_obj(vm, msg)?;
    make_rejected_promise(vm, reason)
}

/// Convert a [`serde_json::Value`] into an `ecmar` [`JsValue`].
pub(crate) fn json_value_to_js(vm: &mut Vm, value: &serde_json::Value) -> EcmaResult<JsValue> {
    match value {
        serde_json::Value::Null => Ok(js_null()),
        serde_json::Value::Bool(b) => Ok(js_bool(*b)),
        serde_json::Value::Number(n) => Ok(js_num(n.as_f64().unwrap_or(f64::NAN))),
        serde_json::Value::String(s) => js_str(vm, s),
        serde_json::Value::Array(items) => {
            let mut out = Vec::with_capacity(items.len());
            for item in items {
                out.push(json_value_to_js(vm, item)?);
            }
            Ok(JsValue::from_handle(alloc_array(vm, out)?))
        }
        serde_json::Value::Object(map) => {
            let obj = alloc_object(vm)?;
            for (k, v) in map {
                let js_v = json_value_to_js(vm, v)?;
                set_prop(vm, obj, k, js_v)?;
            }
            Ok(JsValue::from_handle(obj))
        }
    }
}

/// Allocate an `ecmar` `ArrayBuffer` initialized with `bytes`.
pub(crate) fn alloc_array_buffer(vm: &mut Vm, bytes: Vec<u8>) -> EcmaResult<Handle> {
    vm.heap
        .alloc(HeapObject::ArrayBuffer(Box::new(JsArrayBuffer {
            data: bytes,
            max_byte_length: None,
            detached: false,
            immutable: false,
            dirty: false,
            on_before_read: None,
        })))
}

/// Allocate an `ecmar` `Uint8Array` view backed by a new `ArrayBuffer`.
pub(crate) fn alloc_uint8_array(vm: &mut Vm, bytes: Vec<u8>) -> EcmaResult<Handle> {
    let length = bytes.len();
    let buffer = alloc_array_buffer(vm, bytes)?;
    vm.heap.alloc(HeapObject::TypedArray(JsTypedArray {
        kind: TypedArrayKind::Uint8,
        buffer,
        byte_offset: 0,
        length,
        auto_length: false,
    }))
}

/// Build a JS `Response` object backed by `resp`.
pub(crate) fn build_fetch_response_object(
    resp: JsFetchResponse,
    vm: &mut Vm,
) -> EcmaResult<Handle> {
    let headers_obj = install_host_data_object(
        vm,
        vm.object_proto(),
        FetchHeadersData {
            headers: resp.headers.clone(),
        },
    )?;
    define_method(vm, headers_obj, "get", Box::new(fetch_headers_get))?;
    define_method(vm, headers_obj, "has", Box::new(fetch_headers_has))?;
    attach_fetch_headers_iterators(vm, headers_obj)?;

    let ok = (200..300).contains(&resp.status);
    let url_str = resp.url.clone();
    let status = resp.status;
    let obj = install_host_data_object(
        vm,
        vm.object_proto(),
        FetchResponseData {
            status,
            url: resp.url,
            headers: resp.headers,
            body_bytes: resp.body_bytes,
            body_used: Cell::new(false),
        },
    )?;
    let url_val = js_str(vm, &url_str)?;
    define_readonly_prop(vm, obj, "ok", js_bool(ok))?;
    define_readonly_prop(vm, obj, "status", js_num(f64::from(status)))?;
    define_readonly_prop(vm, obj, "url", url_val)?;
    define_readonly_prop(vm, obj, "headers", JsValue::from_handle(headers_obj))?;
    define_accessor(vm, obj, "body", Some(Box::new(fetch_response_body)), None)?;
    define_accessor(
        vm,
        obj,
        "bodyUsed",
        Some(Box::new(fetch_response_body_used)),
        None,
    )?;
    define_method(vm, obj, "text", Box::new(resp_text))?;
    define_method(vm, obj, "json", Box::new(resp_json))?;
    define_method(vm, obj, "arrayBuffer", Box::new(resp_array_buffer))?;
    define_method(vm, obj, "blob", Box::new(resp_blob))?;
    define_method(vm, obj, "bytes", Box::new(resp_bytes))?;
    define_method(vm, obj, "clone", Box::new(resp_clone))?;
    Ok(obj)
}

fn fetch_headers_get(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let name = arg_str(vm, args, 0);
    let joined = {
        let data = get_this_data::<FetchHeadersData>(vm, this)
            .ok_or_else(|| type_error("invalid Response.headers receiver"))?;
        let vals: Vec<&str> = data
            .headers
            .iter()
            .filter(|(k, _)| k.eq_ignore_ascii_case(&name))
            .map(|(_, v)| v.as_str())
            .collect();
        if vals.is_empty() {
            None
        } else {
            Some(vals.join(", "))
        }
    };
    match joined {
        Some(s) => js_str(vm, &s),
        None => Ok(js_null()),
    }
}

fn fetch_headers_has(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let name = arg_str(vm, args, 0);
    let data = get_this_data::<FetchHeadersData>(vm, this)
        .ok_or_else(|| type_error("invalid Response.headers receiver"))?;
    Ok(js_bool(
        data.headers
            .iter()
            .any(|(k, _)| k.eq_ignore_ascii_case(&name)),
    ))
}

/// Attach `entries`, `keys`, `values`, and `[Symbol.iterator]` to a `FetchHeadersData` object.
pub(crate) fn attach_fetch_headers_iterators(vm: &mut Vm, obj: Handle) -> EcmaResult<()> {
    define_method(vm, obj, "entries", Box::new(fetch_headers_entries))?;
    define_method(vm, obj, "keys", Box::new(fetch_headers_keys))?;
    define_method(vm, obj, "values", Box::new(fetch_headers_values))?;
    define_symbol_iterator(vm, obj, Box::new(fetch_headers_entries))?;
    Ok(())
}

fn fetch_headers_snapshot(vm: &Vm, this: JsValue) -> EcmaResult<Vec<(String, String)>> {
    let data = get_this_data::<FetchHeadersData>(vm, this)
        .ok_or_else(|| type_error("invalid Response.headers receiver"))?;
    Ok(data
        .headers
        .iter()
        .map(|(k, v)| (k.to_ascii_lowercase(), v.clone()))
        .collect())
}

fn fetch_headers_entries(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let pairs = fetch_headers_snapshot(vm, this)?;
    build_pair_iterator(vm, pairs, PairIterKind::Entries)
}

fn fetch_headers_keys(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let pairs = fetch_headers_snapshot(vm, this)?;
    build_pair_iterator(vm, pairs, PairIterKind::Keys)
}

fn fetch_headers_values(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let pairs = fetch_headers_snapshot(vm, this)?;
    build_pair_iterator(vm, pairs, PairIterKind::Values)
}

fn consume_response_body(vm: &Vm, this: JsValue) -> EcmaResult<Option<Vec<u8>>> {
    let data = get_this_data::<FetchResponseData>(vm, this)
        .ok_or_else(|| type_error("invalid Response receiver"))?;
    if data.body_used.get() {
        return Ok(None);
    }
    data.body_used.set(true);
    Ok(Some((*data.body_bytes).clone()))
}

fn fetch_response_body(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let bytes = {
        let data = get_this_data::<FetchResponseData>(vm, this)
            .ok_or_else(|| type_error("invalid Response receiver"))?;
        (*data.body_bytes).clone()
    };
    let stream = crate::js::streams::make_byte_readable_stream(vm, bytes)?;
    Ok(JsValue::from_handle(stream))
}

fn fetch_response_body_used(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let data = get_this_data::<FetchResponseData>(vm, this)
        .ok_or_else(|| type_error("invalid Response receiver"))?;
    Ok(js_bool(data.body_used.get()))
}

fn resp_text(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let Some(bytes) = consume_response_body(vm, this)? else {
        return reject_type_error("body stream already read", vm);
    };
    let text = String::from_utf8_lossy(&bytes).into_owned();
    let val = js_str(vm, &text)?;
    make_resolved_promise(vm, val)
}

fn resp_json(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let Some(bytes) = consume_response_body(vm, this)? else {
        return reject_type_error("body stream already read", vm);
    };
    let text = String::from_utf8_lossy(&bytes);
    match serde_json::from_str::<serde_json::Value>(&text) {
        Ok(parsed) => {
            let val = json_value_to_js(vm, &parsed)?;
            make_resolved_promise(vm, val)
        }
        Err(err) => {
            let reason = js_str(
                vm,
                &format!("SyntaxError: Invalid JSON in fetch response: {err}"),
            )?;
            make_rejected_promise(vm, reason)
        }
    }
}

fn resp_array_buffer(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let Some(bytes) = consume_response_body(vm, this)? else {
        return reject_type_error("body stream already read", vm);
    };
    let buf = alloc_array_buffer(vm, bytes)?;
    make_resolved_promise(vm, JsValue::from_handle(buf))
}

fn resp_blob(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let content_type = {
        let data = get_this_data::<FetchResponseData>(vm, this)
            .ok_or_else(|| type_error("invalid Response receiver"))?;
        data.headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case("content-type"))
            .map(|(_, v)| v.trim().to_ascii_lowercase())
            .unwrap_or_default()
    };
    let Some(bytes) = consume_response_body(vm, this)? else {
        return reject_type_error("body stream already read", vm);
    };
    let blob = build_blob_object(vm, bytes, content_type)?;
    make_resolved_promise(vm, JsValue::from_handle(blob))
}

fn build_blob_object(vm: &mut Vm, bytes: Vec<u8>, content_type: String) -> EcmaResult<Handle> {
    let size = bytes.len() as f64;
    let ct_prop = content_type.clone();
    let obj = install_host_data_object(
        vm,
        vm.object_proto(),
        ResponseBlobData {
            bytes,
            content_type,
        },
    )?;
    let ct_val = js_str(vm, &ct_prop)?;
    define_readonly_prop(vm, obj, "size", js_num(size))?;
    define_readonly_prop(vm, obj, "type", ct_val)?;
    define_method(vm, obj, "text", Box::new(blob_text))?;
    define_method(vm, obj, "arrayBuffer", Box::new(blob_array_buffer))?;
    define_method(vm, obj, "bytes", Box::new(blob_bytes))?;
    define_method(vm, obj, "slice", Box::new(blob_slice))?;
    Ok(obj)
}

fn blob_text(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let bytes = get_this_data::<ResponseBlobData>(vm, this)
        .ok_or_else(|| type_error("invalid Blob receiver"))?
        .bytes
        .clone();
    let text = String::from_utf8_lossy(&bytes).into_owned();
    let val = js_str(vm, &text)?;
    make_resolved_promise(vm, val)
}

fn blob_array_buffer(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let bytes = get_this_data::<ResponseBlobData>(vm, this)
        .ok_or_else(|| type_error("invalid Blob receiver"))?
        .bytes
        .clone();
    let buf = alloc_array_buffer(vm, bytes)?;
    make_resolved_promise(vm, JsValue::from_handle(buf))
}

fn blob_bytes(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let bytes = get_this_data::<ResponseBlobData>(vm, this)
        .ok_or_else(|| type_error("invalid Blob receiver"))?
        .bytes
        .clone();
    let arr = alloc_uint8_array(vm, bytes)?;
    make_resolved_promise(vm, JsValue::from_handle(arr))
}

fn blob_slice(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let (bytes, orig_type) = {
        let d = get_this_data::<ResponseBlobData>(vm, this)
            .ok_or_else(|| type_error("invalid Blob receiver"))?;
        (d.bytes.clone(), d.content_type.clone())
    };
    let len = bytes.len() as i64;
    let resolve_idx = |idx_arg: usize, default: i64| -> usize {
        if arg(args, idx_arg).is_undefined() {
            return default.clamp(0, len) as usize;
        }
        let n = arg_f64(vm, args, idx_arg).unwrap_or(0.0) as i64;
        let idx = if n < 0 { len + n } else { n };
        idx.clamp(0, len) as usize
    };
    let start = resolve_idx(0, 0);
    let end = resolve_idx(1, len);
    let sliced = if start < end {
        bytes[start..end].to_vec()
    } else {
        Vec::new()
    };
    let ct = if arg(args, 2).is_undefined() {
        orig_type
    } else {
        arg_str(vm, args, 2).to_ascii_lowercase()
    };
    Ok(JsValue::from_handle(build_blob_object(vm, sliced, ct)?))
}

fn resp_bytes(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let Some(bytes) = consume_response_body(vm, this)? else {
        return reject_type_error("body stream already read", vm);
    };
    let arr = alloc_uint8_array(vm, bytes)?;
    make_resolved_promise(vm, JsValue::from_handle(arr))
}

fn resp_clone(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let cloned = {
        let data = get_this_data::<FetchResponseData>(vm, this)
            .ok_or_else(|| type_error("invalid Response receiver"))?;
        if data.body_used.get() {
            return Err(type_error("Response body is already used"));
        }
        JsFetchResponse {
            status: data.status,
            url: data.url.clone(),
            headers: data.headers.clone(),
            body_bytes: data.body_bytes.clone(),
            timed_out: false,
        }
    };
    Ok(JsValue::from_handle(build_fetch_response_object(
        cloned, vm,
    )?))
}
