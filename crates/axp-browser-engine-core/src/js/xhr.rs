//! Host-brokered `XMLHttpRequest` bindings for `ecmar`.

use std::any::Any;
use std::cell::{Cell, Ref, RefCell, RefMut};
use std::rc::Rc;

use axp_browser_ipc::WireCredentialsMode;
use ecmar::{EcmaResult, Handle, HostData, JsValue, Vm};

use crate::js::backend::JsFetchResponse;
use crate::js::dom_bridge::{check_string_limit, with_bridge};
use crate::js::ecmar_rt::{
    alloc_object, arg, arg_bool, arg_f64, arg_str, define_readonly_prop, define_stateless_accessor,
    define_stateless_method, get_prop, get_this_data, get_vm_data, install_host_data_object,
    js_bool, js_null, js_num, js_str, js_undef, pin_internal_gc_root, set_prop, set_vm_data,
    throw_dom_exception, type_error,
};
use crate::js::fetch_api::{decode_data_url, parse_fetch_method, validate_fetch_header_name};
use crate::js::gc_roots::{push_gc_root, restore_gc_roots, save_gc_roots};
use crate::js::iframe_lifecycle::{active_doc_id, call_in_doc};
use crate::js::xhr_response::{
    compute_xhr_response_value, format_all_response_headers, format_response_header,
    http_status_text,
};

const MAX_XHR_HEADERS: usize = 64;
const MAX_XHR_LISTENERS: usize = 64;

#[derive(Default)]
pub(crate) struct XhrInner {
    method: String,
    url: String,
    response_type: String,
    override_mime: Option<String>,
    timeout: u32,
    with_credentials: bool,
    request_headers: Vec<(String, String)>,
    response_headers: Vec<(String, String)>,
    response_text: String,
    ready_state: u8,
    upload_active: bool,
    upload_total: usize,
}

#[derive(Default)]
struct XhrData {
    doc_id: Option<u32>,
    inner: Rc<RefCell<XhrInner>>,
    listeners: RefCell<Vec<(String, JsValue)>>,
    upload: Cell<Option<Handle>>,
}

impl HostData for XhrData {
    fn as_any(&self) -> &dyn Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }

    fn trace(&self, visitor: &mut dyn FnMut(JsValue)) {
        if let Ok(listeners) = self.listeners.try_borrow() {
            for (_, cb) in listeners.iter() {
                visitor(*cb);
            }
        }
        if let Some(upload) = self.upload.get() {
            visitor(JsValue::from_handle(upload));
        }
    }
}

fn is_callable(vm: &Vm, val: JsValue) -> bool {
    val.as_handle().is_some_and(|handle| {
        matches!(
            vm.heap.cell(handle),
            Some(ecmar::heap::CellRef::Function(_) | ecmar::heap::CellRef::NativeFn(_))
        )
    })
}

#[derive(Clone, Copy)]
struct XhrProto(Handle);

/// Install the host-brokered `XMLHttpRequest` constructor onto `window` and globalThis.
pub(crate) fn install_xml_http_request(vm: &mut Vm, window_obj: Handle) -> EcmaResult<()> {
    let (xhr_et_ctor, xhr_et_proto) = vm.create_constructor(Box::new(|_vm, _this, _args| {
        Err(type_error("Illegal constructor"))
    }))?;
    crate::js::ecmar_rt::define_to_string_tag(vm, xhr_et_proto, "XMLHttpRequestEventTarget")?;
    let event_target_proto = crate::js::element::dom_prototypes(vm)
        .map(|p| p.event_target_proto)
        .or_else(|| {
            vm.get_global("EventTarget")
                .and_then(|c| vm.get_property(c, "prototype").ok())
                .and_then(|v| v.as_handle())
        });
    if let Some(et_proto) = event_target_proto
        && let Some(mut obj) = vm.heap.obj_mut(xhr_et_proto)
    {
        obj.set_proto(Some(et_proto));
    }
    let xhr_et_val = JsValue::from_handle(xhr_et_ctor);
    set_prop(vm, window_obj, "XMLHttpRequestEventTarget", xhr_et_val)?;
    vm.set_global("XMLHttpRequestEventTarget", xhr_et_val);

    let (ctor_handle, proto) = vm.create_constructor(Box::new(xhr_ctor))?;
    crate::js::ecmar_rt::define_to_string_tag(vm, proto, "XMLHttpRequest")?;
    if let Some(mut obj) = vm.heap.obj_mut(proto) {
        obj.set_proto(Some(xhr_et_proto));
    }
    pin_internal_gc_root(vm, proto);
    set_vm_data(vm, XhrProto(proto));
    define_stateless_accessor(vm, proto, "responseText", Some(xhr_get_response_text), None)?;
    define_stateless_accessor(vm, proto, "upload", Some(xhr_get_upload), None)?;
    define_stateless_accessor(
        vm,
        proto,
        "responseType",
        Some(xhr_get_response_type),
        Some(xhr_set_response_type),
    )?;
    define_stateless_accessor(
        vm,
        proto,
        "timeout",
        Some(xhr_get_timeout),
        Some(xhr_set_timeout),
    )?;
    define_stateless_accessor(
        vm,
        proto,
        "withCredentials",
        Some(xhr_get_with_credentials),
        Some(xhr_set_with_credentials),
    )?;
    define_stateless_method(vm, proto, "open", xhr_open)?;
    define_stateless_method(vm, proto, "setRequestHeader", xhr_set_request_header)?;
    define_stateless_method(vm, proto, "overrideMimeType", xhr_override_mime_type)?;
    define_stateless_method(vm, proto, "send", xhr_send)?;
    define_stateless_method(vm, proto, "abort", xhr_abort)?;
    define_stateless_method(vm, proto, "getResponseHeader", xhr_get_response_header)?;
    define_stateless_method(
        vm,
        proto,
        "getAllResponseHeaders",
        xhr_get_all_response_headers,
    )?;
    define_stateless_method(vm, proto, "addEventListener", xhr_add_event_listener)?;
    define_stateless_method(vm, proto, "removeEventListener", xhr_remove_event_listener)?;

    let ctor = JsValue::from_handle(ctor_handle);
    for (name, val) in [
        ("UNSENT", 0.0),
        ("OPENED", 1.0),
        ("HEADERS_RECEIVED", 2.0),
        ("LOADING", 3.0),
        ("DONE", 4.0),
    ] {
        set_prop(vm, ctor_handle, name, js_num(val))?;
        set_prop(vm, proto, name, js_num(val))?;
    }
    set_prop(vm, window_obj, "XMLHttpRequest", ctor)?;
    vm.set_global("XMLHttpRequest", ctor);
    Ok(())
}

fn xhr_ctor(vm: &mut Vm, _this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let proto = get_vm_data::<XhrProto>(vm)
        .map(|p| p.0)
        .or_else(|| vm.object_proto());
    let doc_id = active_doc_id(vm);
    let obj = install_host_data_object(
        vm,
        proto,
        XhrData {
            doc_id,
            ..XhrData::default()
        },
    )?;
    let mark = save_gc_roots(vm);
    push_gc_root(vm, JsValue::from_handle(obj));
    let res = (|| -> EcmaResult<()> {
        let empty = js_str(vm, "")?;
        push_gc_root(vm, empty);
        set_prop(vm, obj, "readyState", js_num(0.0))?;
        set_prop(vm, obj, "status", js_num(0.0))?;
        set_prop(vm, obj, "statusText", empty)?;
        set_prop(vm, obj, "responseURL", empty)?;
        set_prop(vm, obj, "response", empty)?;
        set_prop(vm, obj, "onload", js_null())?;
        set_prop(vm, obj, "onerror", js_null())?;
        set_prop(vm, obj, "onabort", js_null())?;
        set_prop(vm, obj, "ontimeout", js_null())?;
        set_prop(vm, obj, "onreadystatechange", js_null())?;
        Ok(())
    })();
    restore_gc_roots(vm, mark);
    res?;
    Ok(JsValue::from_handle(obj))
}

fn require_xhr(vm: &Vm, this: JsValue) -> EcmaResult<(Handle, Rc<RefCell<XhrInner>>)> {
    let handle = this
        .as_handle()
        .ok_or_else(|| type_error("invalid XMLHttpRequest receiver"))?;
    let data = get_this_data::<XhrData>(vm, this)
        .ok_or_else(|| type_error("invalid XMLHttpRequest receiver"))?;
    Ok((handle, Rc::clone(&data.inner)))
}

fn borrow_xhr(inner: &RefCell<XhrInner>) -> EcmaResult<Ref<'_, XhrInner>> {
    inner
        .try_borrow()
        .map_err(|_| type_error("XMLHttpRequest re-entrancy error"))
}

fn borrow_xhr_mut(inner: &RefCell<XhrInner>) -> EcmaResult<RefMut<'_, XhrInner>> {
    inner
        .try_borrow_mut()
        .map_err(|_| type_error("XMLHttpRequest re-entrancy error"))
}

fn xhr_get_upload(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let data = get_this_data::<XhrData>(vm, this)
        .ok_or_else(|| type_error("invalid XMLHttpRequest receiver"))?;
    if let Some(existing) = data.upload.get() {
        return Ok(JsValue::from_handle(existing));
    }
    let upload = crate::js::xhr_upload::alloc_xhr_upload(vm)?;
    if let Some(data) = get_this_data::<XhrData>(vm, this) {
        data.upload.set(Some(upload));
    }
    Ok(JsValue::from_handle(upload))
}

fn xhr_upload_target(vm: &Vm, this_handle: Handle) -> (Option<Handle>, Option<u32>) {
    get_this_data::<XhrData>(vm, JsValue::from_handle(this_handle))
        .map_or((None, None), |data| (data.upload.get(), data.doc_id))
}

fn xhr_get_response_text(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let (_h, inner_rc) = require_xhr(vm, this)?;
    let inner = borrow_xhr(&inner_rc)?;
    if !matches!(inner.response_type.as_str(), "" | "text") {
        drop(inner);
        return Err(throw_dom_exception(
            vm,
            "InvalidStateError",
            "responseText is only available when responseType is '' or 'text'",
        ));
    }
    js_str(vm, &inner.response_text)
}

fn xhr_get_response_type(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let (_h, inner_rc) = require_xhr(vm, this)?;
    let inner = borrow_xhr(&inner_rc)?;
    js_str(vm, &inner.response_type)
}

fn xhr_set_response_type(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let (_h, inner_rc) = require_xhr(vm, this)?;
    let raw = arg_str(vm, args, 0);
    if matches!(raw.as_str(), "" | "text" | "json" | "arraybuffer") {
        borrow_xhr_mut(&inner_rc)?.response_type = raw;
    }
    Ok(js_undef())
}

fn xhr_get_timeout(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let (_h, inner_rc) = require_xhr(vm, this)?;
    Ok(js_num(f64::from(borrow_xhr(&inner_rc)?.timeout)))
}

fn xhr_set_timeout(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let (_h, inner_rc) = require_xhr(vm, this)?;
    let raw = arg_f64(vm, args, 0).unwrap_or(0.0);
    let ms = if raw.is_finite() && raw > 0.0 {
        raw.min(f64::from(u32::MAX)) as u32
    } else {
        0
    };
    borrow_xhr_mut(&inner_rc)?.timeout = ms;
    Ok(js_undef())
}

fn xhr_get_with_credentials(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let (_h, inner_rc) = require_xhr(vm, this)?;
    Ok(js_bool(borrow_xhr(&inner_rc)?.with_credentials))
}

fn xhr_set_with_credentials(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let (_h, inner_rc) = require_xhr(vm, this)?;
    let flag = arg_bool(vm, args, 0);
    borrow_xhr_mut(&inner_rc)?.with_credentials = flag;
    Ok(js_undef())
}

fn xhr_override_mime_type(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let (_h, inner_rc) = require_xhr(vm, this)?;
    let max_bytes = with_bridge(vm, |state| state.limits.max_string_bytes)?;
    let mime = arg_str(vm, args, 0);
    check_string_limit(&mime, max_bytes, "XMLHttpRequest MIME type")?;
    let mut inner = borrow_xhr_mut(&inner_rc)?;
    if inner.ready_state >= 3 {
        drop(inner);
        return Err(throw_dom_exception(
            vm,
            "InvalidStateError",
            "XMLHttpRequest cannot override MIME type in LOADING or DONE state",
        ));
    }
    inner.override_mime = Some(mime);
    Ok(js_undef())
}

pub(crate) fn is_xhr_handle(vm: &Vm, target: Handle) -> bool {
    vm.host_data::<XhrData>(target).is_some()
}

pub(crate) fn xhr_add_event_listener(
    vm: &mut Vm,
    this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    let (_h, _inner_rc) = require_xhr(vm, this)?;
    let max_bytes = with_bridge(vm, |state| state.limits.max_string_bytes)?;
    let event_type = arg_str(vm, args, 0);
    check_string_limit(&event_type, max_bytes, "XMLHttpRequest event type")?;
    let callback = arg(args, 1);
    if callback.is_nullish() || !crate::js::events::is_valid_listener(callback) {
        return Ok(js_undef());
    }
    let data = get_this_data::<XhrData>(vm, this)
        .ok_or_else(|| type_error("invalid XMLHttpRequest receiver"))?;
    let mut listeners = data
        .listeners
        .try_borrow_mut()
        .map_err(|_| type_error("XMLHttpRequest re-entrancy error"))?;
    if listeners.len() < MAX_XHR_LISTENERS
        && !listeners
            .iter()
            .any(|(kind, cb)| kind == &event_type && *cb == callback)
    {
        listeners.push((event_type, callback));
    }
    Ok(js_undef())
}

pub(crate) fn xhr_remove_event_listener(
    vm: &mut Vm,
    this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    let (_h, _inner_rc) = require_xhr(vm, this)?;
    let event_type = arg_str(vm, args, 0);
    let callback = arg(args, 1);
    let data = get_this_data::<XhrData>(vm, this)
        .ok_or_else(|| type_error("invalid XMLHttpRequest receiver"))?;
    let mut listeners = data
        .listeners
        .try_borrow_mut()
        .map_err(|_| type_error("XMLHttpRequest re-entrancy error"))?;
    listeners.retain(|(kind, cb)| !(kind == &event_type && *cb == callback));
    Ok(js_undef())
}

fn dispatch_xhr_event(
    vm: &mut Vm,
    this_handle: Handle,
    prop_name: &str,
    event_type: &str,
) -> EcmaResult<()> {
    let handler = get_prop(vm, this_handle, prop_name)?;
    let prop_cb = is_callable(vm, handler).then_some(handler);
    let (doc_id, listeners): (Option<u32>, Vec<JsValue>) = {
        let data = get_this_data::<XhrData>(vm, JsValue::from_handle(this_handle))
            .ok_or_else(|| type_error("invalid XMLHttpRequest receiver"))?;
        let guard = data
            .listeners
            .try_borrow()
            .map_err(|_| type_error("XMLHttpRequest re-entrancy error"))?;
        (
            data.doc_id,
            guard
                .iter()
                .filter(|(kind, _)| kind == event_type)
                .map(|(_, cb)| *cb)
                .collect(),
        )
    };
    if prop_cb.is_none() && listeners.is_empty() {
        return Ok(());
    }
    let event_obj = alloc_object(vm)?;
    let ev_type = js_str(vm, event_type)?;
    let receiver = JsValue::from_handle(this_handle);
    define_readonly_prop(vm, event_obj, "type", ev_type)?;
    define_readonly_prop(vm, event_obj, "target", receiver)?;
    define_readonly_prop(vm, event_obj, "currentTarget", receiver)?;
    let ev_val = JsValue::from_handle(event_obj);
    if let Some(callback) = prop_cb {
        let _ = call_in_doc(vm, doc_id, callback, receiver, &[ev_val])?;
    }
    for callback in listeners {
        crate::js::events::invoke_event_listener_in_doc(vm, doc_id, callback, receiver, ev_val)?;
    }
    Ok(())
}

fn reset_xhr_response_props(
    vm: &mut Vm,
    this_handle: Handle,
    ready_state: u8,
    response_type: &str,
) -> EcmaResult<()> {
    let empty = js_str(vm, "")?;
    let resp_empty = if matches!(response_type, "json" | "arraybuffer") {
        js_null()
    } else {
        empty
    };
    set_prop(
        vm,
        this_handle,
        "readyState",
        js_num(f64::from(ready_state)),
    )?;
    set_prop(vm, this_handle, "status", js_num(0.0))?;
    set_prop(vm, this_handle, "statusText", empty)?;
    set_prop(vm, this_handle, "responseURL", empty)?;
    set_prop(vm, this_handle, "response", resp_empty)?;
    Ok(())
}

fn xhr_open(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let (this_handle, inner_rc) = require_xhr(vm, this)?;
    let max_bytes = with_bridge(vm, |state| state.limits.max_string_bytes)?;
    let raw_method = arg_str(vm, args, 0);
    let url = arg_str(vm, args, 1);
    check_string_limit(&raw_method, max_bytes, "XMLHttpRequest method")?;
    check_string_limit(&url, max_bytes, "XMLHttpRequest URL")?;
    let method = match parse_fetch_method(&raw_method) {
        Ok(m) => m,
        Err(msg) => return Err(throw_dom_exception(vm, "SyntaxError", msg)),
    };
    let response_type = {
        let mut inner = borrow_xhr_mut(&inner_rc)?;
        inner.method = method;
        inner.url = url;
        inner.request_headers.clear();
        inner.response_headers.clear();
        inner.response_text.clear();
        inner.ready_state = 1;
        inner.upload_active = false;
        inner.upload_total = 0;
        inner.response_type.clone()
    };
    reset_xhr_response_props(vm, this_handle, 1, &response_type)?;
    dispatch_xhr_event(vm, this_handle, "onreadystatechange", "readystatechange")?;
    Ok(js_undef())
}

fn xhr_set_request_header(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let (_h, inner_rc) = require_xhr(vm, this)?;
    let max_bytes = with_bridge(vm, |state| state.limits.max_string_bytes)?;
    let name = arg_str(vm, args, 0);
    let value = arg_str(vm, args, 1);
    check_string_limit(&name, max_bytes, "XMLHttpRequest header name")?;
    check_string_limit(&value, max_bytes, "XMLHttpRequest header value")?;
    if let Err(msg) = validate_fetch_header_name(&name) {
        return Err(throw_dom_exception(vm, "SyntaxError", msg));
    }
    let mut inner = borrow_xhr_mut(&inner_rc)?;
    if inner.ready_state != 1 {
        drop(inner);
        return Err(throw_dom_exception(
            vm,
            "InvalidStateError",
            "XMLHttpRequest must be in OPENED state to set request headers",
        ));
    }
    if inner.request_headers.len() < MAX_XHR_HEADERS {
        inner.request_headers.push((name, value));
    }
    Ok(js_undef())
}

use crate::js::http_cache::FetchCacheMode;
use crate::js::xhr_pending::{cancel_pending_xhr, enqueue_pending_xhr};

fn xhr_abort(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let (this_handle, inner_rc) = require_xhr(vm, this)?;
    cancel_pending_xhr(vm, this_handle);
    let (response_type, upload_in_progress) = {
        let mut inner = borrow_xhr_mut(&inner_rc)?;
        let uploading = inner.upload_active && inner.ready_state >= 1;
        inner.method.clear();
        inner.url.clear();
        inner.request_headers.clear();
        inner.response_headers.clear();
        inner.response_text.clear();
        inner.ready_state = 0;
        inner.upload_active = false;
        inner.upload_total = 0;
        (inner.response_type.clone(), uploading)
    };
    reset_xhr_response_props(vm, this_handle, 0, &response_type)?;
    if upload_in_progress {
        let (upload_h, doc_id) = xhr_upload_target(vm, this_handle);
        crate::js::xhr_upload::finish_upload_failure(vm, upload_h, doc_id, "onabort", "abort")?;
    }
    dispatch_xhr_event(vm, this_handle, "onabort", "abort")?;
    Ok(js_undef())
}

fn set_xhr_ready_state(
    vm: &mut Vm,
    this_handle: Handle,
    inner_rc: &Rc<RefCell<XhrInner>>,
    state: u8,
) -> EcmaResult<()> {
    borrow_xhr_mut(inner_rc)?.ready_state = state;
    set_prop(vm, this_handle, "readyState", js_num(f64::from(state)))
}

fn xhr_get_response_header(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let (_h, inner_rc) = require_xhr(vm, this)?;
    let name = arg_str(vm, args, 0);
    let inner = borrow_xhr(&inner_rc)?;
    format_response_header(
        vm,
        inner.ready_state,
        inner.override_mime.as_deref(),
        &inner.response_headers,
        &name,
    )
}

fn xhr_get_all_response_headers(
    vm: &mut Vm,
    this: JsValue,
    _args: &[JsValue],
) -> EcmaResult<JsValue> {
    let (_h, inner_rc) = require_xhr(vm, this)?;
    let inner = borrow_xhr(&inner_rc)?;
    format_all_response_headers(
        vm,
        inner.ready_state,
        inner.override_mime.as_deref(),
        &inner.response_headers,
    )
}

pub(crate) fn complete_xhr_success(
    vm: &mut Vm,
    this_handle: Handle,
    inner_rc: &Rc<RefCell<XhrInner>>,
    mut resp: JsFetchResponse,
    method: &str,
) -> EcmaResult<()> {
    if method == "HEAD" {
        resp.clear_body();
    }
    let (response_type, upload_total) = {
        let mut inner = borrow_xhr_mut(inner_rc)?;
        inner.response_headers = std::mem::take(&mut resp.headers);
        inner.ready_state = 2;
        let total = inner.upload_active.then_some(inner.upload_total);
        inner.upload_active = false;
        inner.upload_total = 0;
        (inner.response_type.clone(), total)
    };
    if let Some(total) = upload_total {
        let (upload_h, doc_id) = xhr_upload_target(vm, this_handle);
        crate::js::xhr_upload::finish_upload_success(vm, upload_h, doc_id, total)?;
        if borrow_xhr(inner_rc)?.ready_state == 0 {
            return Ok(());
        }
    }
    set_prop(vm, this_handle, "status", js_num(f64::from(resp.status)))?;
    let status_text = js_str(vm, http_status_text(resp.status))?;
    set_prop(vm, this_handle, "statusText", status_text)?;
    let resp_url = js_str(vm, &resp.url)?;
    set_prop(vm, this_handle, "responseURL", resp_url)?;
    set_prop(vm, this_handle, "readyState", js_num(2.0))?;
    dispatch_xhr_event(vm, this_handle, "onreadystatechange", "readystatechange")?;
    if borrow_xhr(inner_rc)?.ready_state == 0 {
        return Ok(());
    }

    set_xhr_ready_state(vm, this_handle, inner_rc, 3)?;
    dispatch_xhr_event(vm, this_handle, "onreadystatechange", "readystatechange")?;
    if borrow_xhr(inner_rc)?.ready_state == 0 {
        return Ok(());
    }

    let body_text = resp.body_text().into_owned();
    let response_val =
        compute_xhr_response_value(vm, &response_type, &body_text, &resp.body_bytes)?;
    borrow_xhr_mut(inner_rc)?.response_text = body_text;
    set_prop(vm, this_handle, "response", response_val)?;
    set_xhr_ready_state(vm, this_handle, inner_rc, 4)?;
    dispatch_xhr_event(vm, this_handle, "onreadystatechange", "readystatechange")?;
    if borrow_xhr(inner_rc)?.ready_state == 0 {
        return Ok(());
    }
    dispatch_xhr_event(vm, this_handle, "onload", "load")
}

pub(crate) fn complete_xhr_failure(
    vm: &mut Vm,
    this_handle: Handle,
    inner_rc: &Rc<RefCell<XhrInner>>,
    prop_name: &str,
    event_type: &str,
) -> EcmaResult<()> {
    let (response_type, upload_was_active) = {
        let mut inner = borrow_xhr_mut(inner_rc)?;
        inner.response_headers.clear();
        inner.response_text.clear();
        inner.ready_state = 4;
        let was_active = inner.upload_active;
        inner.upload_active = false;
        inner.upload_total = 0;
        (inner.response_type.clone(), was_active)
    };
    if upload_was_active {
        let (upload_h, doc_id) = xhr_upload_target(vm, this_handle);
        crate::js::xhr_upload::finish_upload_failure(vm, upload_h, doc_id, prop_name, event_type)?;
        if borrow_xhr(inner_rc)?.ready_state == 0 {
            return Ok(());
        }
    }
    reset_xhr_response_props(vm, this_handle, 4, &response_type)?;
    dispatch_xhr_event(vm, this_handle, "onreadystatechange", "readystatechange")?;
    if borrow_xhr(inner_rc)?.ready_state == 0 {
        return Ok(());
    }
    dispatch_xhr_event(vm, this_handle, prop_name, event_type)
}

fn dispatch_xhr_lookup(
    vm: &mut Vm,
    this_handle: Handle,
    inner_rc: Rc<RefCell<XhrInner>>,
    method: String,
    lookup: Result<Option<JsFetchResponse>, u64>,
) -> EcmaResult<()> {
    match lookup {
        Ok(Some(resp)) if resp.timed_out => {
            crate::js::xhr_pending::schedule_xhr_completion(
                vm,
                this_handle,
                inner_rc,
                crate::js::xhr_pending::XhrImmediateOutcome::Failure {
                    prop_name: "ontimeout",
                    event_type: "timeout",
                },
            )?;
        }
        Ok(Some(resp)) if resp.status != 0 => {
            crate::js::xhr_pending::schedule_xhr_completion(
                vm,
                this_handle,
                inner_rc,
                crate::js::xhr_pending::XhrImmediateOutcome::Success { resp, method },
            )?;
        }
        Ok(_) => {
            crate::js::xhr_pending::schedule_xhr_completion(
                vm,
                this_handle,
                inner_rc,
                crate::js::xhr_pending::XhrImmediateOutcome::Failure {
                    prop_name: "onerror",
                    event_type: "error",
                },
            )?;
        }
        Err(request_id) => {
            if !enqueue_pending_xhr(vm, request_id, this_handle, inner_rc.clone(), method)? {
                crate::js::xhr_pending::schedule_xhr_completion(
                    vm,
                    this_handle,
                    inner_rc,
                    crate::js::xhr_pending::XhrImmediateOutcome::Failure {
                        prop_name: "onerror",
                        event_type: "error",
                    },
                )?;
            }
        }
    }
    Ok(())
}

fn xhr_send(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let (this_handle, inner_rc) = require_xhr(vm, this)?;
    let max_bytes = with_bridge(vm, |state| state.limits.max_string_bytes)?;
    let body = if !arg(args, 0).is_nullish() {
        let s = arg_str(vm, args, 0);
        check_string_limit(&s, max_bytes, "XMLHttpRequest body")?;
        Some(s.into_bytes())
    } else {
        None
    };
    let upload_len = body.as_ref().map_or(0, Vec::len);
    let (method, url, request_headers, with_credentials, timeout_ms) = {
        let mut inner = borrow_xhr_mut(&inner_rc)?;
        if inner.ready_state != 1 {
            drop(inner);
            return Err(throw_dom_exception(
                vm,
                "InvalidStateError",
                "XMLHttpRequest must be in OPENED state before calling send",
            ));
        }
        inner.upload_active = upload_len > 0;
        inner.upload_total = upload_len;
        (
            inner.method.clone(),
            inner.url.clone(),
            inner.request_headers.clone(),
            inner.with_credentials,
            (inner.timeout > 0).then_some(inner.timeout),
        )
    };
    if upload_len > 0 {
        let (upload_h, doc_id) = xhr_upload_target(vm, this_handle);
        crate::js::xhr_upload::dispatch_upload_start(vm, upload_h, doc_id, upload_len)?;
        if borrow_xhr(&inner_rc)?.ready_state == 0 {
            return Ok(js_undef());
        }
    }

    let lookup = if url
        .get(..5)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case("blob:"))
    {
        Ok(
            crate::js::blob::lookup_blob(vm, &url).map(|(bytes, mime)| JsFetchResponse {
                status: 200,
                url: url.clone(),
                headers: vec![("content-type".to_owned(), mime)],
                body_bytes: std::sync::Arc::new(bytes),
                timed_out: false,
            }),
        )
    } else if url
        .get(..5)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case("data:"))
    {
        Ok(decode_data_url(&url, max_bytes))
    } else {
        let credentials = if with_credentials {
            WireCredentialsMode::Include
        } else {
            WireCredentialsMode::SameOrigin
        };
        match with_bridge(vm, |state| {
            state.lookup_or_record_fetch(
                &url,
                &method,
                request_headers,
                body,
                credentials,
                timeout_ms,
                FetchCacheMode::Default,
            )
        })? {
            Ok(resp) => Ok(Some(resp)),
            Err(request_id) => Err(request_id),
        }
    };

    dispatch_xhr_lookup(vm, this_handle, inner_rc, method, lookup)?;
    Ok(js_undef())
}

#[cfg(test)]
mod tests {
    use axp_browser_ipc::WireCredentialsMode;

    use crate::dom::parse_html_chunked;
    use crate::js::http_cache::FetchCacheMode;
    use crate::js::{
        FetchCacheMap, FrameJsRealm, JsFetchResponse, JsLimits, eval_script_on_dom_with_fetch,
    };

    fn text_by_id(dom: &crate::dom::SlabDom, id: &str) -> String {
        let slot = dom
            .iter_slots()
            .find(|s| s.attr("id") == Some(id))
            .expect("element with id")
            .slot_index;
        dom.text_content(slot)
    }

    fn make_get_response(
        url: &str,
        status: u16,
        headers: &[(&str, &str)],
        body: &str,
    ) -> JsFetchResponse {
        JsFetchResponse {
            status,
            url: url.to_owned(),
            headers: headers
                .iter()
                .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
                .collect(),
            body_bytes: std::sync::Arc::new(body.as_bytes().to_vec()),
            timed_out: false,
        }
    }

    fn seed_cached_get_response(cache: &mut FetchCacheMap, url: &str, mut resp: JsFetchResponse) {
        if !resp
            .headers
            .iter()
            .any(|(k, _)| k.eq_ignore_ascii_case("cache-control"))
        {
            resp.headers
                .push(("Cache-Control".to_owned(), "max-age=3600".to_owned()));
        }
        let req_origin = crate::js::http_cache::origin_key_from_url(Some(url));
        let _ = cache.apply_http_response(
            &req_origin,
            "GET",
            url,
            "same-origin",
            FetchCacheMode::Default,
            Vec::new(),
            &[],
            resp,
        );
    }

    fn deliver_pending_by_url(
        cache: &mut FetchCacheMap,
        pending: &[crate::js::JsPendingFetch],
        responses: &[(&str, JsFetchResponse)],
    ) {
        for pf in pending {
            if let Some((_, resp)) = responses.iter().find(|(u, _)| *u == pf.url) {
                cache.insert_by_id(pf.request_id, resp.clone());
            }
        }
    }

    #[test]
    fn xhr_event_listeners_response_json_headers_status_text_and_ready_states() {
        let html = r#"<!doctype html><html><body>
            <div id="json">init</div>
            <div id="badjson">init</div>
            <div id="removed">init</div>
            <div id="status404">init</div>
        </body></html>"#;
        let mut dom = parse_html_chunked(html);
        let mut cache = FetchCacheMap::default();
        let responses = [
            (
                "https://example.test/api/data",
                make_get_response(
                    "https://example.test/api/data",
                    200,
                    &[("X-Custom", "w15"), ("Content-Type", "application/json")],
                    r#"{"code":"JSON-OK","n":7}"#,
                ),
            ),
            (
                "https://example.test/api/bad",
                make_get_response("https://example.test/api/bad", 201, &[], "not-json"),
            ),
            (
                "https://example.test/api/missing",
                make_get_response("https://example.test/api/missing", 404, &[], "gone"),
            ),
        ];

        let script = r#"
            var states = [];
            var x = new XMLHttpRequest();
            states.push(x.readyState);
            x.responseType = 'json';
            function onState() { states.push(x.readyState); }
            function removedFn() { document.getElementById('removed').textContent = 'fired'; }
            x.addEventListener('readystatechange', onState);
            x.addEventListener('load', removedFn);
            x.removeEventListener('load', removedFn);
            x.addEventListener('load', function() {
                var hdrs = x.getAllResponseHeaders();
                document.getElementById('json').textContent =
                    states.join(',') + '|' +
                    x.statusText + '|' +
                    x.response.code + '|' +
                    x.response.n + '|' +
                    String(hdrs === 'content-type: application/json\r\nx-custom: w15\r\n');
            });
            x.open('GET', '/api/data');
            x.send();

            var bad = new XMLHttpRequest();
            bad.responseType = 'json';
            bad.open('GET', '/api/bad');
            bad.addEventListener('load', function() {
                document.getElementById('badjson').textContent =
                    bad.statusText + '|' + String(bad.response);
            });
            bad.send();

            var nf = new XMLHttpRequest();
            nf.open('GET', '/api/missing');
            nf.addEventListener('load', function() {
                document.getElementById('status404').textContent =
                    nf.status + '|' + nf.statusText + '|' + nf.response;
            });
            nf.send();
        "#;
        let mut realm = FrameJsRealm::new(1);
        let outcome = realm
            .eval_script(
                &mut dom,
                script,
                JsLimits::default(),
                Some("https://example.test/"),
                None,
                &cache,
            )
            .expect("eval xhr script");
        deliver_pending_by_url(&mut cache, &outcome.pending_fetches, &responses);
        let (_tick, err) = realm.tick_frame(
            &mut dom,
            0,
            JsLimits::default(),
            Some("https://example.test/"),
            None,
            &cache,
        );
        assert!(err.is_none(), "unexpected script error: {err:?}");
        assert_eq!(text_by_id(&dom, "json"), "0,1,2,3,4|OK|JSON-OK|7|true");
        assert_eq!(text_by_id(&dom, "badjson"), "Created|null");
        assert_eq!(text_by_id(&dom, "removed"), "init");
        assert_eq!(text_by_id(&dom, "status404"), "404|Not Found|gone");
    }

    #[test]
    fn xhr_abort_resets_state_and_fires_abort_handlers() {
        let html = r#"<!doctype html><html><body><div id="out">init</div></body></html>"#;
        let mut dom = parse_html_chunked(html);
        let script = r#"
            var log = [];
            var x = new XMLHttpRequest();
            x.open('GET', '/api/never');
            x.onabort = function(e) { log.push('prop:' + e.type + ':' + x.readyState); };
            x.addEventListener('abort', function(e) {
                log.push('listener:' + e.type + ':' + x.status + ':' + x.statusText + ':' + x.responseText);
            });
            x.abort();
            document.getElementById('out').textContent = log.join('|');
        "#;
        let (_outcome, err) = eval_script_on_dom_with_fetch(
            &mut dom,
            script,
            Some("https://example.test/"),
            JsLimits::default(),
            &FetchCacheMap::default(),
            None,
        );
        assert!(err.is_none(), "unexpected script error: {err:?}");
        assert_eq!(text_by_id(&dom, "out"), "prop:abort:0|listener:abort:0::");
    }

    #[test]
    fn xhr_arraybuffer_response_url_timeout_and_with_credentials() {
        let html = r#"<!doctype html><html><body>
            <div id="ab">init</div>
            <div id="props">init</div>
        </body></html>"#;
        let mut dom = parse_html_chunked(html);
        let mut cache = FetchCacheMap::default();
        seed_cached_get_response(
            &mut cache,
            "https://example.test/bin",
            JsFetchResponse {
                status: 200,
                url: "https://example.test/final-bin".to_owned(),
                headers: Vec::new(),
                body_bytes: std::sync::Arc::new(b"hello".to_vec()),
                timed_out: false,
            },
        );

        let script = r#"
            var x = new XMLHttpRequest();
            var initProps = [x.responseURL, x.timeout, x.withCredentials].join('|');
            x.timeout = 2500;
            x.withCredentials = true;
            var updatedProps = [x.timeout, x.withCredentials].join('|');
            x.withCredentials = 0;
            x.responseType = 'arraybuffer';
            x.open('GET', '/bin');
            var preResp = String(x.response);
            x.addEventListener('load', function() {
                var bytes = new Uint8Array(x.response);
                document.getElementById('ab').textContent =
                    preResp + '|' +
                    String(x.response instanceof ArrayBuffer) + '|' +
                    x.response.byteLength + '|' +
                    bytes[0] + ',' + bytes[4] + '|' +
                    x.responseURL;
                x.abort();
                document.getElementById('props').textContent =
                    initProps + '|' + updatedProps + '|' + afterCreds + '|' + x.responseURL;
            });
            x.send();
            var afterCreds = x.withCredentials;
        "#;
        let (_outcome, err) = eval_script_on_dom_with_fetch(
            &mut dom,
            script,
            Some("https://example.test/"),
            JsLimits::default(),
            &cache,
            None,
        );
        assert!(err.is_none(), "unexpected script error: {err:?}");
        assert_eq!(
            text_by_id(&dom, "ab"),
            "null|true|5|104,111|https://example.test/final-bin"
        );
        assert_eq!(text_by_id(&dom, "props"), "|0|false|2500|true|false|");
    }

    #[test]
    fn xhr_override_mime_type_and_comma_joined_duplicate_headers() {
        let html = r#"<!doctype html><html><body>
            <div id="hdrs">init</div>
            <div id="mime">init</div>
        </body></html>"#;
        let mut dom = parse_html_chunked(html);
        let mut cache = FetchCacheMap::default();
        let responses = [(
            "https://example.test/headers",
            JsFetchResponse {
                status: 200,
                url: "https://example.test/headers".to_owned(),
                headers: vec![
                    ("X-Tag".to_owned(), "first".to_owned()),
                    (
                        "Content-Type".to_owned(),
                        "application/octet-stream".to_owned(),
                    ),
                    ("x-tag".to_owned(), " second ".to_owned()),
                    ("Cache-Control".to_owned(), "no-cache".to_owned()),
                    ("cache-control".to_owned(), "no-store".to_owned()),
                ],
                body_bytes: std::sync::Arc::new(b"ok".to_vec()),
                timed_out: false,
            },
        )];

        let script = r#"
            var x = new XMLHttpRequest();
            x.open('GET', '/headers');
            x.overrideMimeType('text/plain; charset=utf-8');
            var preCt = String(x.getResponseHeader('content-type'));
            x.addEventListener('load', function() {
                var all = x.getAllResponseHeaders();
                var expected =
                    'cache-control: no-cache, no-store\r\n' +
                    'content-type: text/plain; charset=utf-8\r\n' +
                    'x-tag: first, second\r\n';
                document.getElementById('hdrs').textContent =
                    x.getResponseHeader('X-Tag') + '|' + String(all === expected);
                var lateErr = 'none';
                try {
                    x.overrideMimeType('text/html');
                } catch (e) {
                    lateErr = e.name;
                }
                document.getElementById('mime').textContent =
                    preCt + '|' +
                    x.getResponseHeader('content-type') + '|' +
                    x.getResponseHeader('Content-Type') + '|' +
                    lateErr;
            });
            x.send();
        "#;
        let mut realm = FrameJsRealm::new(1);
        let outcome = realm
            .eval_script(
                &mut dom,
                script,
                JsLimits::default(),
                Some("https://example.test/"),
                None,
                &cache,
            )
            .expect("eval xhr headers script");
        deliver_pending_by_url(&mut cache, &outcome.pending_fetches, &responses);
        let (_tick, err) = realm.tick_frame(
            &mut dom,
            0,
            JsLimits::default(),
            Some("https://example.test/"),
            None,
            &cache,
        );
        assert!(err.is_none(), "unexpected script error: {err:?}");
        assert_eq!(text_by_id(&dom, "hdrs"), "first, second|true");
        assert_eq!(
            text_by_id(&dom, "mime"),
            "null|text/plain; charset=utf-8|text/plain; charset=utf-8|InvalidStateError"
        );
    }

    #[test]
    fn xhr_binary_arraybuffer_lossless_and_response_text_throws_invalid_state() {
        let html = r#"<!doctype html><html><body>
            <div id="bytes">init</div>
            <div id="err">init</div>
        </body></html>"#;
        let mut dom = parse_html_chunked(html);
        let raw = vec![0xFFu8, 0x00, 0xFE, 0x01];
        let mut cache = FetchCacheMap::default();
        seed_cached_get_response(
            &mut cache,
            "https://example.test/raw.bin",
            JsFetchResponse {
                status: 200,
                url: "https://example.test/raw.bin".to_owned(),
                headers: vec![(
                    "content-type".to_owned(),
                    "application/octet-stream".to_owned(),
                )],
                body_bytes: std::sync::Arc::new(raw),
                timed_out: false,
            },
        );
        let script = r#"
            var x = new XMLHttpRequest();
            x.responseType = 'arraybuffer';
            x.open('GET', '/raw.bin');
            x.addEventListener('load', function() {
                var arr = new Uint8Array(x.response);
                document.getElementById('bytes').textContent = Array.from(arr).join(',');
                try {
                    void x.responseText;
                    document.getElementById('err').textContent = 'no-throw';
                } catch (e) {
                    document.getElementById('err').textContent =
                        String(e instanceof DOMException) + ':' + e.name;
                }
            });
            x.send();
        "#;
        let (_outcome, err) = eval_script_on_dom_with_fetch(
            &mut dom,
            script,
            Some("https://example.test/"),
            JsLimits::default(),
            &cache,
            None,
        );
        assert!(err.is_none(), "unexpected script error: {err:?}");
        assert_eq!(text_by_id(&dom, "bytes"), "255,0,254,1");
        assert_eq!(text_by_id(&dom, "err"), "true:InvalidStateError");
    }

    #[test]
    fn xhr_timeout_dispatches_ontimeout_and_pending_forwards_credentials_and_timeout() {
        let html = r#"<!doctype html><html><body>
            <div id="log">init</div>
        </body></html>"#;
        let mut dom = parse_html_chunked(html);
        let mut cache = FetchCacheMap::default();
        let responses = [(
            "https://example.test/slow",
            JsFetchResponse {
                status: 0,
                url: "https://example.test/slow".to_owned(),
                headers: Vec::new(),
                body_bytes: std::sync::Arc::new(Vec::new()),
                timed_out: true,
            },
        )];
        let script = r#"
            var events = [];
            var x = new XMLHttpRequest();
            x.open('GET', '/slow');
            x.ontimeout = function(e) { events.push('prop:' + e.type + ':' + x.readyState); };
            x.addEventListener('timeout', function(e) {
                events.push('listener:' + e.type);
                document.getElementById('log').textContent = events.join('|');
            });
            x.onerror = function() { events.push('error'); };
            x.send();

            var pending = new XMLHttpRequest();
            pending.withCredentials = true;
            pending.timeout = 1500;
            pending.open('GET', '/uncached');
            pending.send();
        "#;
        let mut realm = FrameJsRealm::new(1);
        let outcome = realm
            .eval_script(
                &mut dom,
                script,
                JsLimits::default(),
                Some("https://example.test/"),
                None,
                &cache,
            )
            .expect("eval xhr timeout script");
        let uncached = outcome
            .pending_fetches
            .iter()
            .find(|pf| pf.url == "https://example.test/uncached")
            .expect("uncached pending fetch");
        assert!(uncached.request_id > 0);
        assert_eq!(uncached.method, "GET");
        assert!(uncached.headers.is_empty());
        assert_eq!(uncached.body, None);
        assert_eq!(uncached.credentials, WireCredentialsMode::Include);
        assert_eq!(uncached.timeout_ms, Some(1500));
        assert_eq!(uncached.cache_mode, FetchCacheMode::Default);

        deliver_pending_by_url(&mut cache, &outcome.pending_fetches, &responses);
        let (_tick, err) = realm.tick_frame(
            &mut dom,
            0,
            JsLimits::default(),
            Some("https://example.test/"),
            None,
            &cache,
        );
        assert!(err.is_none(), "unexpected script error: {err:?}");
        assert_eq!(text_by_id(&dom, "log"), "prop:timeout:4|listener:timeout");
    }

    #[test]
    fn xhr_inherits_from_xhr_event_target_and_event_target() {
        let html = r#"<!doctype html><html><body><div id="out">init</div></body></html>"#;
        let mut dom = parse_html_chunked(html);
        let script = r#"
            var x = new XMLHttpRequest();
            var ctorErr = 'ok';
            try {
                new XMLHttpRequestEventTarget();
            } catch (e) {
                ctorErr = e.name;
            }
            document.getElementById('out').textContent = [
                x instanceof XMLHttpRequest,
                x instanceof XMLHttpRequestEventTarget,
                x instanceof EventTarget,
                Object.getPrototypeOf(XMLHttpRequest.prototype) === XMLHttpRequestEventTarget.prototype,
                Object.getPrototypeOf(XMLHttpRequestEventTarget.prototype) === EventTarget.prototype,
                ctorErr
            ].join('|');
        "#;
        let (_outcome, err) = eval_script_on_dom_with_fetch(
            &mut dom,
            script,
            Some("https://example.test/"),
            JsLimits::default(),
            &FetchCacheMap::default(),
            None,
        );
        assert!(err.is_none(), "unexpected script error: {err:?}");
        assert_eq!(
            text_by_id(&dom, "out"),
            "true|true|true|true|true|TypeError"
        );
    }

    #[test]
    fn event_target_add_event_listener_on_xhr_preserves_xhr_receiver() {
        let html = r#"<!doctype html><html><body><div id="out">init</div></body></html>"#;
        let mut dom = parse_html_chunked(html);
        let script = r#"
            var xhr = new XMLHttpRequest();
            var fired = false;
            EventTarget.prototype.addEventListener.call(xhr, "error", function() {
                fired = true;
            });
            xhr.open("GET", "https://example.test/missing");
            xhr.send();
            document.getElementById("out").textContent = String(xhr.readyState >= 1) + "|" + String(fired);
        "#;
        let (_outcome, err) = eval_script_on_dom_with_fetch(
            &mut dom,
            script,
            Some("https://example.test/"),
            JsLimits::default(),
            &FetchCacheMap::default(),
            None,
        );
        assert!(err.is_none(), "unexpected script error: {err:?}");
        assert_eq!(text_by_id(&dom, "out"), "true|false");
    }
}
