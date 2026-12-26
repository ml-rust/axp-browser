//! `fetch()` `Response` and `Headers` JS object construction and body consumption helpers.

use std::any::Any;
use std::cell::{Cell, RefCell};
use std::rc::Rc;

use ecmar::heap::{HeapObject, JsArrayBuffer, JsTypedArray, TypedArrayKind};
use ecmar::{EcmaResult, Handle, HostData, JsValue, Vm};

use crate::js::backend::JsFetchResponse;
use crate::js::ecmar_rt::{
    PairIterKind, alloc_array, alloc_object, arg, arg_f64, arg_str, build_pair_iterator,
    define_accessor, define_method, define_readonly_prop, define_symbol_iterator, get_this_data,
    install_host_data_object, js_bool, js_null, js_num, js_str, make_pending_promise,
    make_rejected_promise, make_resolved_promise, make_type_error_obj, set_prop, type_error,
};
use crate::js::streams::{
    ReadableInner, build_readable_stream_obj, is_readable_stream_used, make_byte_readable_stream,
};

use super::fetch_form_data::build_form_data_value;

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

const MAX_STREAMING_BUFFER_BYTES: usize = 64 * 1024 * 1024;

#[derive(Clone)]
enum BodyConsumerKind {
    Text,
    Json,
    ArrayBuffer,
    Blob { content_type: String },
    Bytes,
    FormData { content_type: String },
}

struct PendingBodyConsumer {
    kind: BodyConsumerKind,
    resolve: JsValue,
    reject: JsValue,
}

/// Shared body accumulation state for a streaming `fetch()` `Response`.
#[derive(Default)]
pub(crate) struct StreamingBodyState {
    bytes: Vec<u8>,
    eof: bool,
    consumed: bool,
    cloned: bool,
    overflowed: bool,
    pending: Vec<PendingBodyConsumer>,
}

impl StreamingBodyState {
    /// Record that a clone shares this streaming body so bytes are retained for all clones.
    pub(crate) fn mark_cloned(&mut self) {
        self.cloned = true;
    }

    /// Append an inbound chunk unless already disturbed or over the buffering cap.
    pub(crate) fn push_chunk(&mut self, chunk: &[u8], stream_used: bool) {
        if chunk.is_empty() || self.overflowed || (stream_used && !self.consumed && !self.cloned) {
            return;
        }
        if self.bytes.len().saturating_add(chunk.len()) > MAX_STREAMING_BUFFER_BYTES {
            self.overflowed = true;
            self.bytes.clear();
            return;
        }
        self.bytes.extend_from_slice(chunk);
    }

    /// Returns `true` if a `text()`/`json()`/`arrayBuffer()`/`blob()`/`bytes()` consumer
    /// has already claimed this response body (so enqueueing into `ReadableInner` is unnecessary).
    pub(crate) fn is_consumed(&self) -> bool {
        self.consumed
    }

    /// Mark EOF and settle any pending body consumer promises.
    pub(crate) fn finish_and_settle(&mut self, vm: &mut Vm) -> EcmaResult<()> {
        self.eof = true;
        let pending = std::mem::take(&mut self.pending);
        if pending.is_empty() {
            return Ok(());
        }
        let owned;
        let bytes: &[u8] = if self.cloned {
            &self.bytes
        } else {
            owned = std::mem::take(&mut self.bytes);
            &owned
        };
        let overflowed = self.overflowed;
        for consumer in pending {
            if overflowed {
                let reason = make_type_error_obj(vm, "response body exceeded buffering limit")?;
                let _ = vm.call_value(consumer.reject, JsValue::undefined(), &[reason]);
                continue;
            }
            match build_body_value(vm, &consumer.kind, bytes) {
                Ok(Ok(val)) => {
                    let _ = vm.call_value(consumer.resolve, JsValue::undefined(), &[val]);
                }
                Ok(Err(reason)) => {
                    let _ = vm.call_value(consumer.reject, JsValue::undefined(), &[reason]);
                }
                Err(err) => return Err(err),
            }
        }
        Ok(())
    }

    /// Trace GC handles held by pending body consumer promises.
    pub(crate) fn trace(&self, visitor: &mut dyn FnMut(JsValue)) {
        for consumer in &self.pending {
            visitor(consumer.resolve);
            visitor(consumer.reject);
        }
    }
}

struct FetchResponseData {
    status: u16,
    url: String,
    headers: Vec<(String, String)>,
    body_bytes: std::sync::Arc<Vec<u8>>,
    body_used: Cell<bool>,
    body_stream: RefCell<Option<Handle>>,
    streaming_state: Option<Rc<RefCell<StreamingBodyState>>>,
}

impl HostData for FetchResponseData {
    fn as_any(&self) -> &dyn Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }

    fn trace(&self, visitor: &mut dyn FnMut(JsValue)) {
        if let Ok(slot) = self.body_stream.try_borrow()
            && let Some(h) = *slot
        {
            visitor(JsValue::from_handle(h));
        }
        if let Some(st) = &self.streaming_state
            && let Ok(inner) = st.try_borrow()
        {
            inner.trace(visitor);
        }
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

fn build_fetch_headers_object(vm: &mut Vm, headers: Vec<(String, String)>) -> EcmaResult<Handle> {
    let headers_obj =
        install_host_data_object(vm, vm.object_proto(), FetchHeadersData { headers })?;
    define_method(vm, headers_obj, "get", Box::new(fetch_headers_get))?;
    define_method(vm, headers_obj, "has", Box::new(fetch_headers_has))?;
    attach_fetch_headers_iterators(vm, headers_obj)?;
    Ok(headers_obj)
}

fn attach_response_properties(
    vm: &mut Vm,
    obj: Handle,
    ok: bool,
    status: u16,
    url_str: &str,
    headers_obj: Handle,
) -> EcmaResult<()> {
    let url_val = js_str(vm, url_str)?;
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
    define_method(vm, obj, "formData", Box::new(resp_form_data))?;
    define_method(vm, obj, "clone", Box::new(resp_clone))?;
    Ok(())
}

/// Build a JS `Response` object backed by `resp`.
pub(crate) fn build_fetch_response_object(
    resp: JsFetchResponse,
    vm: &mut Vm,
) -> EcmaResult<Handle> {
    let headers_obj = build_fetch_headers_object(vm, resp.headers.clone())?;
    let ok = (200..300).contains(&resp.status);
    let url_str = resp.url.clone();
    let status = resp.status;
    let proto = crate::js::web_modern::response_proto(vm);
    let obj = install_host_data_object(
        vm,
        proto,
        FetchResponseData {
            status,
            url: resp.url,
            headers: resp.headers,
            body_bytes: resp.body_bytes,
            body_used: Cell::new(false),
            body_stream: RefCell::new(None),
            streaming_state: None,
        },
    )?;
    attach_response_properties(vm, obj, ok, status, &url_str, headers_obj)?;
    Ok(obj)
}

/// Return value of [`make_streaming_response`]: JS `Response` handle, stream state, and body buffer.
pub(crate) type StreamingResponseParts = (
    Handle,
    Rc<RefCell<ReadableInner>>,
    Rc<RefCell<StreamingBodyState>>,
);

/// Build a streaming JS `Response` object backed by an open `ReadableStream`.
///
/// Returns the `Response` handle, shared [`ReadableInner`], and shared [`StreamingBodyState`]
/// so callers can push chunks incrementally while also resolving `text()`/`json()`/etc. on EOF.
pub(crate) fn make_streaming_response(
    status: u16,
    url: String,
    headers: Vec<(String, String)>,
    vm: &mut Vm,
) -> EcmaResult<StreamingResponseParts> {
    let inner = Rc::new(RefCell::new(ReadableInner::default()));
    let body_state = Rc::new(RefCell::new(StreamingBodyState::default()));
    let stream = build_readable_stream_obj(vm, Rc::clone(&inner))?;
    let headers_obj = build_fetch_headers_object(vm, headers.clone())?;
    let ok = (200..300).contains(&status);
    let url_str = url.clone();
    let proto = crate::js::web_modern::response_proto(vm);
    let obj = install_host_data_object(
        vm,
        proto,
        FetchResponseData {
            status,
            url,
            headers,
            body_bytes: std::sync::Arc::new(Vec::new()),
            body_used: Cell::new(false),
            body_stream: RefCell::new(Some(stream)),
            streaming_state: Some(Rc::clone(&body_state)),
        },
    )?;
    attach_response_properties(vm, obj, ok, status, &url_str, headers_obj)?;
    Ok((obj, inner, body_state))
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

fn is_response_body_used(vm: &Vm, data: &FetchResponseData) -> bool {
    if data.body_used.get() {
        return true;
    }
    if let Some(stream) = data.body_stream.try_borrow().ok().and_then(|s| *s)
        && is_readable_stream_used(vm, stream)
    {
        data.body_used.set(true);
        return true;
    }
    false
}

fn build_body_value(
    vm: &mut Vm,
    kind: &BodyConsumerKind,
    bytes: &[u8],
) -> EcmaResult<Result<JsValue, JsValue>> {
    match kind {
        BodyConsumerKind::Text => {
            let text = String::from_utf8_lossy(bytes).into_owned();
            Ok(Ok(js_str(vm, &text)?))
        }
        BodyConsumerKind::Json => {
            let text = String::from_utf8_lossy(bytes);
            let Some(json_obj) = vm.get_global("JSON") else {
                return Ok(Err(js_str(vm, "SyntaxError: JSON global unavailable")?));
            };
            let parse_fn = match vm.get_property(json_obj, "parse") {
                Ok(f) => f,
                Err(_) => return Ok(Err(js_str(vm, "SyntaxError: JSON.parse unavailable")?)),
            };
            let text_val = js_str(vm, &text)?;
            match vm.call_value(parse_fn, json_obj, &[text_val]) {
                Ok(parsed) => Ok(Ok(parsed)),
                Err(err) => Ok(Err(js_str(
                    vm,
                    &format!("SyntaxError: Invalid JSON in fetch response: {err}"),
                )?)),
            }
        }
        BodyConsumerKind::ArrayBuffer => {
            let buf = alloc_array_buffer(vm, bytes.to_vec())?;
            Ok(Ok(JsValue::from_handle(buf)))
        }
        BodyConsumerKind::Blob { content_type } => {
            let blob = build_blob_object(vm, bytes.to_vec(), content_type.clone())?;
            Ok(Ok(JsValue::from_handle(blob)))
        }
        BodyConsumerKind::Bytes => {
            let arr = alloc_uint8_array(vm, bytes.to_vec())?;
            Ok(Ok(JsValue::from_handle(arr)))
        }
        BodyConsumerKind::FormData { content_type } => {
            build_form_data_value(vm, content_type, bytes)
        }
    }
}

fn consume_response_as(vm: &mut Vm, this: JsValue, kind: BodyConsumerKind) -> EcmaResult<JsValue> {
    enum Action {
        AlreadyUsed,
        Ready(Vec<u8>),
        Overflowed,
        Pending(Rc<RefCell<StreamingBodyState>>),
    }
    let action = {
        let data = get_this_data::<FetchResponseData>(vm, this)
            .ok_or_else(|| type_error("invalid Response receiver"))?;
        if is_response_body_used(vm, data) {
            Action::AlreadyUsed
        } else {
            data.body_used.set(true);
            if let Some(st) = &data.streaming_state {
                let mut inner = st
                    .try_borrow_mut()
                    .map_err(|_| type_error("Response body busy"))?;
                inner.consumed = true;
                if inner.overflowed {
                    Action::Overflowed
                } else if inner.eof {
                    let bytes = if inner.cloned {
                        inner.bytes.clone()
                    } else {
                        std::mem::take(&mut inner.bytes)
                    };
                    Action::Ready(bytes)
                } else {
                    Action::Pending(Rc::clone(st))
                }
            } else {
                Action::Ready((*data.body_bytes).clone())
            }
        }
    };
    match action {
        Action::AlreadyUsed => reject_type_error("body stream already read", vm),
        Action::Overflowed => reject_type_error("response body exceeded buffering limit", vm),
        Action::Ready(bytes) => match build_body_value(vm, &kind, &bytes)? {
            Ok(val) => make_resolved_promise(vm, val),
            Err(reason) => make_rejected_promise(vm, reason),
        },
        Action::Pending(st) => {
            let (promise, resolve, reject) = make_pending_promise(vm)?;
            st.try_borrow_mut()
                .map_err(|_| type_error("Response body busy"))?
                .pending
                .push(PendingBodyConsumer {
                    kind,
                    resolve,
                    reject,
                });
            Ok(JsValue::from_handle(promise))
        }
    }
}

fn fetch_response_body(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let cached_or_bytes = {
        let data = get_this_data::<FetchResponseData>(vm, this)
            .ok_or_else(|| type_error("invalid Response receiver"))?;
        if let Some(stream) = data.body_stream.try_borrow().ok().and_then(|s| *s) {
            Ok(stream)
        } else if let Some(st) = &data.streaming_state
            && let Ok(inner) = st.try_borrow()
            && inner.eof
        {
            Err(inner.bytes.clone())
        } else {
            Err((*data.body_bytes).clone())
        }
    };
    let stream = match cached_or_bytes {
        Ok(stream) => stream,
        Err(bytes) => {
            let stream = make_byte_readable_stream(vm, bytes)?;
            if let Some(data) = get_this_data::<FetchResponseData>(vm, this)
                && let Ok(mut slot) = data.body_stream.try_borrow_mut()
            {
                *slot = Some(stream);
            }
            stream
        }
    };
    Ok(JsValue::from_handle(stream))
}

fn fetch_response_body_used(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let data = get_this_data::<FetchResponseData>(vm, this)
        .ok_or_else(|| type_error("invalid Response receiver"))?;
    Ok(js_bool(is_response_body_used(vm, data)))
}

fn resp_text(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    consume_response_as(vm, this, BodyConsumerKind::Text)
}

fn resp_json(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    consume_response_as(vm, this, BodyConsumerKind::Json)
}

fn resp_array_buffer(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    consume_response_as(vm, this, BodyConsumerKind::ArrayBuffer)
}

fn extract_header_ct(vm: &Vm, this: JsValue, lower: bool) -> EcmaResult<String> {
    let data = get_this_data::<FetchResponseData>(vm, this)
        .ok_or_else(|| type_error("invalid Response receiver"))?;
    let raw = data
        .headers
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case("content-type"))
        .map(|(_, v)| v.trim())
        .unwrap_or("");
    Ok(if lower {
        raw.to_ascii_lowercase()
    } else {
        raw.to_owned()
    })
}

fn resp_blob(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let content_type = extract_header_ct(vm, this, true)?;
    consume_response_as(vm, this, BodyConsumerKind::Blob { content_type })
}

fn build_blob_object(vm: &mut Vm, bytes: Vec<u8>, content_type: String) -> EcmaResult<Handle> {
    let (size, ct_prop) = (bytes.len() as f64, content_type.clone());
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
    consume_response_as(vm, this, BodyConsumerKind::Bytes)
}

fn resp_form_data(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let content_type = extract_header_ct(vm, this, false)?;
    consume_response_as(vm, this, BodyConsumerKind::FormData { content_type })
}

fn resp_clone(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let (status, url, headers, body_bytes, streaming_state) = {
        let data = get_this_data::<FetchResponseData>(vm, this)
            .ok_or_else(|| type_error("invalid Response receiver"))?;
        if is_response_body_used(vm, data) {
            return Err(type_error("Response body is already used"));
        }
        let body_bytes = if let Some(st) = &data.streaming_state
            && let Ok(inner) = st.try_borrow()
            && inner.eof
        {
            std::sync::Arc::new(inner.bytes.clone())
        } else {
            data.body_bytes.clone()
        };
        (
            data.status,
            data.url.clone(),
            data.headers.clone(),
            body_bytes,
            data.streaming_state.clone(),
        )
    };
    if let Some(st) = streaming_state
        && !st.try_borrow().is_ok_and(|inner| inner.eof)
    {
        if let Ok(mut inner) = st.try_borrow_mut() {
            inner.mark_cloned();
        }
        let headers_obj = build_fetch_headers_object(vm, headers.clone())?;
        let ok = (200..300).contains(&status);
        let url_str = url.clone();
        let proto = crate::js::web_modern::response_proto(vm);
        let obj = install_host_data_object(
            vm,
            proto,
            FetchResponseData {
                status,
                url,
                headers,
                body_bytes,
                body_used: Cell::new(false),
                body_stream: RefCell::new(None),
                streaming_state: Some(st),
            },
        )?;
        attach_response_properties(vm, obj, ok, status, &url_str, headers_obj)?;
        return Ok(JsValue::from_handle(obj));
    }
    let cloned = JsFetchResponse {
        status,
        url,
        headers,
        body_bytes,
        timed_out: false,
    };
    Ok(JsValue::from_handle(build_fetch_response_object(
        cloned, vm,
    )?))
}

#[cfg(test)]
mod tests {
    use crate::dom::parse_html_chunked;
    use crate::js::backend::JsLimits;
    use crate::js::runtime::eval_script_on_dom_with_fetch;

    #[test]
    fn response_json_parses_lone_utf16_surrogate() {
        let mut dom = parse_html_chunked(r#"<!doctype html><body><div id="out"></div></body>"#);
        let script = r#"
            const res = new Response('{"s":"\\uD800"}');
            res.json().then(function(data) {
                const code = data.s.charCodeAt(0);
                document.getElementById('out').textContent = code.toString(16);
            }).catch(function(err) {
                document.getElementById('out').textContent = 'ERR:' + String(err);
            });
        "#;
        let (_out, err) = eval_script_on_dom_with_fetch(
            &mut dom,
            script,
            Some("https://example.test/"),
            JsLimits::default(),
            &crate::js::FetchCacheMap::default(),
            None,
        );
        assert!(err.is_none(), "unexpected error: {err:?}");
        let out = dom
            .iter_slots()
            .find(|s| s.attr("id") == Some("out"))
            .expect("out div");
        assert_eq!(dom.text_content(out.slot_index), "d800");
    }

    #[test]
    fn response_form_data_parses_urlencoded_and_multipart() {
        let mut dom = parse_html_chunked(r#"<!doctype html><body><div id="out"></div></body>"#);
        let script = r#"
            const r1 = new Response('a=1&b=hello+world', {
                headers: { 'Content-Type': 'application/x-www-form-urlencoded;charset=UTF-8' }
            });
            const mp = '--bnd\r\nContent-Disposition: form-data; name="k"\r\n\r\nval\r\n--bnd--\r\n';
            const r2 = new Response(mp, {
                headers: { 'Content-Type': 'multipart/form-data; boundary=bnd' }
            });
            const r3 = new Response('plain', { headers: { 'Content-Type': 'text/plain' } });
            Promise.all([
                r1.formData().then(fd => fd.get('a') + ':' + fd.get('b')),
                r2.formData().then(fd => fd.get('k')),
                r3.formData().then(() => 'NO_ERR', e => e.name)
            ]).then(parts => {
                document.getElementById('out').textContent = parts.join('|');
            });
        "#;
        let (_out, err) = eval_script_on_dom_with_fetch(
            &mut dom,
            script,
            Some("https://example.test/"),
            JsLimits::default(),
            &crate::js::FetchCacheMap::default(),
            None,
        );
        assert!(err.is_none(), "unexpected error: {err:?}");
        let out = dom
            .iter_slots()
            .find(|s| s.attr("id") == Some("out"))
            .expect("out div");
        assert_eq!(
            dom.text_content(out.slot_index),
            "1:hello world|val|TypeError"
        );
    }
}
