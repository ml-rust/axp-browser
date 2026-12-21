//! Host-brokered `XMLHttpRequest` bindings for `ecmar`.

use std::any::Any;
use std::cell::{Ref, RefCell, RefMut};
use std::collections::BTreeMap;
use std::rc::Rc;

use axp_browser_ipc::WireCredentialsMode;
use ecmar::heap::HeapObject;
use ecmar::{EcmaResult, Handle, HostData, JsValue, Vm};

use crate::js::backend::JsFetchResponse;
use crate::js::dom_bridge::{check_string_limit, with_bridge};
use crate::js::ecmar_rt::{
    alloc_object, arg, arg_bool, arg_f64, arg_str, define_accessor, define_method,
    define_readonly_prop, get_prop, get_this_data, install_host_data_object, js_bool, js_null,
    js_num, js_str, js_undef, set_prop, throw_dom_exception, type_error,
};
use crate::js::fetch_api::{decode_data_url, parse_fetch_method, validate_fetch_header_name};
use crate::js::fetch_response::{alloc_array_buffer, json_value_to_js};

const MAX_XHR_HEADERS: usize = 64;
const MAX_XHR_LISTENERS: usize = 64;

#[derive(Default)]
struct XhrInner {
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
}

#[derive(Default)]
struct XhrData {
    inner: Rc<RefCell<XhrInner>>,
    listeners: RefCell<Vec<(String, JsValue)>>,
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
    }
}

fn is_callable(vm: &Vm, val: JsValue) -> bool {
    val.as_handle().is_some_and(|handle| {
        matches!(
            vm.heap.get(handle),
            Some(HeapObject::Function(_) | HeapObject::NativeFn(_))
        )
    })
}

/// Install the host-brokered `XMLHttpRequest` constructor onto `window` and globalThis.
pub(crate) fn install_xml_http_request(vm: &mut Vm, window_obj: Handle) -> EcmaResult<()> {
    let ctor = vm.alloc_host_method(Box::new(xhr_ctor))?;
    if let Some(ctor_handle) = ctor.as_handle() {
        for (name, val) in [
            ("UNSENT", 0.0),
            ("OPENED", 1.0),
            ("HEADERS_RECEIVED", 2.0),
            ("LOADING", 3.0),
            ("DONE", 4.0),
        ] {
            set_prop(vm, ctor_handle, name, js_num(val))?;
        }
    }
    set_prop(vm, window_obj, "XMLHttpRequest", ctor)?;
    vm.set_global("XMLHttpRequest", ctor);
    Ok(())
}

fn xhr_ctor(vm: &mut Vm, _this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let obj = install_host_data_object(vm, vm.object_proto(), XhrData::default())?;
    let empty = js_str(vm, "")?;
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

    define_accessor(
        vm,
        obj,
        "responseText",
        Some(Box::new(xhr_get_response_text)),
        None,
    )?;
    define_accessor(
        vm,
        obj,
        "responseType",
        Some(Box::new(xhr_get_response_type)),
        Some(Box::new(xhr_set_response_type)),
    )?;
    define_accessor(
        vm,
        obj,
        "timeout",
        Some(Box::new(xhr_get_timeout)),
        Some(Box::new(xhr_set_timeout)),
    )?;
    define_accessor(
        vm,
        obj,
        "withCredentials",
        Some(Box::new(xhr_get_with_credentials)),
        Some(Box::new(xhr_set_with_credentials)),
    )?;

    define_method(vm, obj, "open", Box::new(xhr_open))?;
    define_method(
        vm,
        obj,
        "setRequestHeader",
        Box::new(xhr_set_request_header),
    )?;
    define_method(
        vm,
        obj,
        "overrideMimeType",
        Box::new(xhr_override_mime_type),
    )?;
    define_method(vm, obj, "send", Box::new(xhr_send))?;
    define_method(vm, obj, "abort", Box::new(xhr_abort))?;
    define_method(
        vm,
        obj,
        "getResponseHeader",
        Box::new(xhr_get_response_header),
    )?;
    define_method(
        vm,
        obj,
        "getAllResponseHeaders",
        Box::new(xhr_get_all_response_headers),
    )?;
    define_method(
        vm,
        obj,
        "addEventListener",
        Box::new(xhr_add_event_listener),
    )?;
    define_method(
        vm,
        obj,
        "removeEventListener",
        Box::new(xhr_remove_event_listener),
    )?;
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

fn xhr_add_event_listener(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let (_h, _inner_rc) = require_xhr(vm, this)?;
    let max_bytes = with_bridge(vm, |state| state.limits.max_string_bytes)?;
    let event_type = arg_str(vm, args, 0);
    check_string_limit(&event_type, max_bytes, "XMLHttpRequest event type")?;
    let callback = arg(args, 1);
    if !is_callable(vm, callback) {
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

fn xhr_remove_event_listener(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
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
    let listeners: Vec<JsValue> = {
        let data = get_this_data::<XhrData>(vm, JsValue::from_handle(this_handle))
            .ok_or_else(|| type_error("invalid XMLHttpRequest receiver"))?;
        let guard = data
            .listeners
            .try_borrow()
            .map_err(|_| type_error("XMLHttpRequest re-entrancy error"))?;
        guard
            .iter()
            .filter(|(kind, _)| kind == event_type)
            .map(|(_, cb)| *cb)
            .collect()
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
        let _ = vm.call_value(callback, receiver, &[ev_val])?;
    }
    for callback in listeners {
        let _ = vm.call_value(callback, receiver, &[ev_val])?;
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

fn xhr_abort(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let (this_handle, inner_rc) = require_xhr(vm, this)?;
    let response_type = {
        let mut inner = borrow_xhr_mut(&inner_rc)?;
        inner.method.clear();
        inner.url.clear();
        inner.request_headers.clear();
        inner.response_headers.clear();
        inner.response_text.clear();
        inner.ready_state = 0;
        inner.response_type.clone()
    };
    reset_xhr_response_props(vm, this_handle, 0, &response_type)?;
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

fn compute_xhr_response_value(
    vm: &mut Vm,
    response_type: &str,
    body: &str,
    body_bytes: &[u8],
) -> EcmaResult<JsValue> {
    match response_type {
        "json" => match serde_json::from_str::<serde_json::Value>(body) {
            Ok(parsed) => json_value_to_js(vm, &parsed),
            Err(_) => Ok(js_null()),
        },
        "arraybuffer" => {
            let buf = alloc_array_buffer(vm, body_bytes.to_vec())?;
            Ok(JsValue::from_handle(buf))
        }
        _ => js_str(vm, body),
    }
}

fn complete_xhr_success(
    vm: &mut Vm,
    this_handle: Handle,
    inner_rc: &Rc<RefCell<XhrInner>>,
    mut resp: JsFetchResponse,
    method: &str,
) -> EcmaResult<()> {
    if method == "HEAD" {
        resp.body_bytes.clear();
    }
    let response_type = {
        let mut inner = borrow_xhr_mut(inner_rc)?;
        inner.response_headers = std::mem::take(&mut resp.headers);
        inner.ready_state = 2;
        inner.response_type.clone()
    };
    let status_text = js_str(vm, http_status_text(resp.status))?;
    let resp_url = js_str(vm, &resp.url)?;
    set_prop(vm, this_handle, "status", js_num(f64::from(resp.status)))?;
    set_prop(vm, this_handle, "statusText", status_text)?;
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

fn complete_xhr_failure(
    vm: &mut Vm,
    this_handle: Handle,
    inner_rc: &Rc<RefCell<XhrInner>>,
    prop_name: &str,
    event_type: &str,
) -> EcmaResult<()> {
    let response_type = {
        let mut inner = borrow_xhr_mut(inner_rc)?;
        inner.response_headers.clear();
        inner.response_text.clear();
        inner.ready_state = 4;
        inner.response_type.clone()
    };
    reset_xhr_response_props(vm, this_handle, 4, &response_type)?;
    dispatch_xhr_event(vm, this_handle, "onreadystatechange", "readystatechange")?;
    if borrow_xhr(inner_rc)?.ready_state == 0 {
        return Ok(());
    }
    dispatch_xhr_event(vm, this_handle, prop_name, event_type)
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
    let (method, url, request_headers, with_credentials, timeout_ms) = {
        let inner = borrow_xhr(&inner_rc)?;
        if inner.ready_state != 1 {
            drop(inner);
            return Err(throw_dom_exception(
                vm,
                "InvalidStateError",
                "XMLHttpRequest must be in OPENED state before calling send",
            ));
        }
        (
            inner.method.clone(),
            inner.url.clone(),
            inner.request_headers.clone(),
            inner.with_credentials,
            (inner.timeout > 0).then_some(inner.timeout),
        )
    };

    let resolved = if url
        .get(..5)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case("blob:"))
    {
        crate::js::blob::lookup_blob(vm, &url).map(|(bytes, mime)| JsFetchResponse {
            status: 200,
            url: url.clone(),
            headers: vec![("content-type".to_owned(), mime)],
            body_bytes: bytes,
            timed_out: false,
        })
    } else if url
        .get(..5)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case("data:"))
    {
        decode_data_url(&url, max_bytes)
    } else {
        let credentials = if with_credentials {
            WireCredentialsMode::Include
        } else {
            WireCredentialsMode::SameOrigin
        };
        with_bridge(vm, |state| {
            state.lookup_or_record_fetch(
                &url,
                &method,
                request_headers,
                body,
                credentials,
                timeout_ms,
            )
        })?
    };

    match resolved {
        Some(resp) if resp.timed_out => {
            complete_xhr_failure(vm, this_handle, &inner_rc, "ontimeout", "timeout")?;
        }
        Some(resp) if resp.status != 0 => {
            complete_xhr_success(vm, this_handle, &inner_rc, resp, &method)?;
        }
        _ => {
            complete_xhr_failure(vm, this_handle, &inner_rc, "onerror", "error")?;
        }
    }
    Ok(js_undef())
}

fn xhr_get_response_header(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let (_h, inner_rc) = require_xhr(vm, this)?;
    let name = arg_str(vm, args, 0);
    let inner = borrow_xhr(&inner_rc)?;
    if inner.ready_state < 2 {
        return Ok(js_null());
    }
    if name.eq_ignore_ascii_case("content-type")
        && let Some(ref mime) = inner.override_mime
    {
        return js_str(vm, mime);
    }
    let vals: Vec<&str> = inner
        .response_headers
        .iter()
        .filter(|(k, _)| k.eq_ignore_ascii_case(&name))
        .map(|(_, v)| v.trim())
        .collect();
    if vals.is_empty() {
        Ok(js_null())
    } else {
        js_str(vm, &vals.join(", "))
    }
}

fn xhr_get_all_response_headers(
    vm: &mut Vm,
    this: JsValue,
    _args: &[JsValue],
) -> EcmaResult<JsValue> {
    let (_h, inner_rc) = require_xhr(vm, this)?;
    let inner = borrow_xhr(&inner_rc)?;
    if inner.ready_state < 2 {
        return js_str(vm, "");
    }
    let mut grouped: BTreeMap<String, Vec<&str>> = BTreeMap::new();
    for (k, v) in &inner.response_headers {
        grouped
            .entry(k.to_ascii_lowercase())
            .or_default()
            .push(v.trim());
    }
    if let Some(ref mime) = inner.override_mime {
        grouped.insert("content-type".to_owned(), vec![mime.trim()]);
    }
    if grouped.is_empty() {
        return js_str(vm, "");
    }
    let mut out = String::new();
    for (k, vals) in grouped {
        out.push_str(&k);
        out.push_str(": ");
        out.push_str(&vals.join(", "));
        out.push_str("\r\n");
    }
    js_str(vm, &out)
}

fn http_status_text(status: u16) -> &'static str {
    match status {
        200 => "OK",
        201 => "Created",
        202 => "Accepted",
        204 => "No Content",
        206 => "Partial Content",
        301 => "Moved Permanently",
        302 => "Found",
        304 => "Not Modified",
        307 => "Temporary Redirect",
        308 => "Permanent Redirect",
        400 => "Bad Request",
        401 => "Unauthorized",
        403 => "Forbidden",
        404 => "Not Found",
        405 => "Method Not Allowed",
        408 => "Request Timeout",
        409 => "Conflict",
        410 => "Gone",
        413 => "Payload Too Large",
        415 => "Unsupported Media Type",
        422 => "Unprocessable Entity",
        429 => "Too Many Requests",
        500 => "Internal Server Error",
        501 => "Not Implemented",
        502 => "Bad Gateway",
        503 => "Service Unavailable",
        504 => "Gateway Timeout",
        _ => "",
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use axp_browser_ipc::WireCredentialsMode;

    use crate::dom::parse_html_chunked;
    use crate::js::{JsFetchResponse, JsLimits, JsPendingFetch, eval_script_on_dom_with_fetch};

    fn text_by_id(dom: &crate::dom::SlabDom, id: &str) -> String {
        let slot = dom
            .iter_slots()
            .find(|s| s.attr("id") == Some(id))
            .expect("element with id")
            .slot_index;
        dom.text_content(slot)
    }

    fn insert_get_response(
        cache: &mut HashMap<(String, String, String, String), JsFetchResponse>,
        url: &str,
        status: u16,
        headers: &[(&str, &str)],
        body: &str,
    ) {
        cache.insert(
            (
                "GET".to_owned(),
                url.to_owned(),
                String::new(),
                "same-origin".to_owned(),
            ),
            JsFetchResponse {
                status,
                url: url.to_owned(),
                headers: headers
                    .iter()
                    .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
                    .collect(),
                body_bytes: body.as_bytes().to_vec(),
                timed_out: false,
            },
        );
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
        let mut cache = HashMap::new();
        insert_get_response(
            &mut cache,
            "https://example.test/api/data",
            200,
            &[("X-Custom", "w15"), ("Content-Type", "application/json")],
            r#"{"code":"JSON-OK","n":7}"#,
        );
        insert_get_response(
            &mut cache,
            "https://example.test/api/bad",
            201,
            &[],
            "not-json",
        );
        insert_get_response(
            &mut cache,
            "https://example.test/api/missing",
            404,
            &[],
            "gone",
        );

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
        let (_outcome, err) = eval_script_on_dom_with_fetch(
            &mut dom,
            script,
            Some("https://example.test/"),
            JsLimits::default(),
            &cache,
            None,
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
            &HashMap::new(),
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
        let mut cache = HashMap::new();
        cache.insert(
            (
                "GET".to_owned(),
                "https://example.test/bin".to_owned(),
                String::new(),
                "same-origin".to_owned(),
            ),
            JsFetchResponse {
                status: 200,
                url: "https://example.test/final-bin".to_owned(),
                headers: Vec::new(),
                body_bytes: b"hello".to_vec(),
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
            });
            x.send();
            var afterCreds = x.withCredentials;
            x.abort();
            document.getElementById('props').textContent =
                initProps + '|' + updatedProps + '|' + afterCreds + '|' + x.responseURL;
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
        let mut cache = HashMap::new();
        cache.insert(
            (
                "GET".to_owned(),
                "https://example.test/headers".to_owned(),
                String::new(),
                "same-origin".to_owned(),
            ),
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
                body_bytes: b"ok".to_vec(),
                timed_out: false,
            },
        );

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
        let (_outcome, err) = eval_script_on_dom_with_fetch(
            &mut dom,
            script,
            Some("https://example.test/"),
            JsLimits::default(),
            &cache,
            None,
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
        let mut cache = HashMap::new();
        cache.insert(
            (
                "GET".to_owned(),
                "https://example.test/raw.bin".to_owned(),
                String::new(),
                "same-origin".to_owned(),
            ),
            JsFetchResponse {
                status: 200,
                url: "https://example.test/raw.bin".to_owned(),
                headers: vec![(
                    "content-type".to_owned(),
                    "application/octet-stream".to_owned(),
                )],
                body_bytes: raw,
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
        let mut cache = HashMap::new();
        cache.insert(
            (
                "GET".to_owned(),
                "https://example.test/slow".to_owned(),
                String::new(),
                "same-origin".to_owned(),
            ),
            JsFetchResponse {
                status: 0,
                url: "https://example.test/slow".to_owned(),
                headers: Vec::new(),
                body_bytes: Vec::new(),
                timed_out: true,
            },
        );
        let script = r#"
            var events = [];
            var x = new XMLHttpRequest();
            x.open('GET', '/slow');
            x.ontimeout = function(e) { events.push('prop:' + e.type + ':' + x.readyState); };
            x.addEventListener('timeout', function(e) { events.push('listener:' + e.type); });
            x.onerror = function() { events.push('error'); };
            x.send();
            document.getElementById('log').textContent = events.join('|');

            var pending = new XMLHttpRequest();
            pending.withCredentials = true;
            pending.timeout = 1500;
            pending.open('GET', '/uncached');
            pending.send();
        "#;
        let (outcome, err) = eval_script_on_dom_with_fetch(
            &mut dom,
            script,
            Some("https://example.test/"),
            JsLimits::default(),
            &cache,
            None,
        );
        assert!(err.is_none(), "unexpected script error: {err:?}");
        assert_eq!(text_by_id(&dom, "log"), "prop:timeout:4|listener:timeout");
        assert_eq!(
            outcome.pending_fetches,
            vec![JsPendingFetch {
                url: "https://example.test/uncached".to_owned(),
                method: "GET".to_owned(),
                headers: Vec::new(),
                body: None,
                credentials: WireCredentialsMode::Include,
                timeout_ms: Some(1500),
            }]
        );
    }
}
