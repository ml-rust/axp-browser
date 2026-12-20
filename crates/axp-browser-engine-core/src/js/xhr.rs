//! Host-brokered `XMLHttpRequest` bindings for `boa_engine`.

use std::cell::{Ref, RefCell, RefMut};
use std::collections::BTreeMap;
use std::rc::Rc;

use axp_browser_ipc::WireCredentialsMode;
use boa_engine::object::builtins::{AlignedVec, JsArrayBuffer};
use boa_engine::object::{FunctionObjectBuilder, ObjectInitializer};
use boa_engine::property::Attribute;
use boa_engine::{
    Context, Finalize, JsArgs, JsData, JsNativeError, JsObject, JsResult, JsString, JsValue,
    NativeFunction, Trace, js_string,
};
use boa_gc::GcRefCell;

use crate::js::backend::JsFetchResponse;
use crate::js::dom_bridge::{check_string_limit, make_accessor_fn, read_str_arg, with_bridge};
use crate::js::fetch_api::{decode_data_url, parse_fetch_method, validate_fetch_header_name};
use crate::js::web_apis::make_dom_exception_error;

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

#[derive(Default, Trace, Finalize, JsData)]
struct XhrData {
    #[unsafe_ignore_trace]
    inner: Rc<RefCell<XhrInner>>,
    listeners: GcRefCell<Vec<(String, JsObject)>>,
}

#[derive(Clone, Trace, Finalize, JsData)]
struct XhrProto {
    proto: JsObject,
}

/// Install the host-brokered `XMLHttpRequest` constructor onto `window` and globalThis.
pub(crate) fn install_xml_http_request(
    context: &mut Context,
    window_obj: &JsObject,
) -> JsResult<()> {
    let ctor: JsObject =
        FunctionObjectBuilder::new(context.realm(), NativeFunction::from_fn_ptr(xhr_ctor))
            .name(js_string!("XMLHttpRequest"))
            .length(0)
            .constructor(true)
            .build()
            .into();
    let proto = match ctor.get(js_string!("prototype"), context)?.as_object() {
        Some(existing) => existing,
        None => {
            let created = ObjectInitializer::new(context)
                .property(
                    js_string!("constructor"),
                    ctor.clone(),
                    Attribute::WRITABLE | Attribute::CONFIGURABLE,
                )
                .build();
            ctor.set(js_string!("prototype"), created.clone(), false, context)?;
            created
        }
    };
    for (name, val) in [
        ("UNSENT", 0i32),
        ("OPENED", 1),
        ("HEADERS_RECEIVED", 2),
        ("LOADING", 3),
        ("DONE", 4),
    ] {
        ctor.set(JsString::from(name), JsValue::from(val), false, context)?;
    }
    context.insert_data(XhrProto { proto });
    window_obj.set(js_string!("XMLHttpRequest"), ctor.clone(), false, context)?;
    context.register_global_property(js_string!("XMLHttpRequest"), ctor, Attribute::all())?;
    Ok(())
}

fn xhr_ctor(_this: &JsValue, _args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let attrs = Attribute::WRITABLE | Attribute::CONFIGURABLE | Attribute::ENUMERABLE;
    let accessor_attrs = Attribute::CONFIGURABLE | Attribute::ENUMERABLE;
    let response_text_getter =
        make_accessor_fn(context, "get responseText", 0, xhr_get_response_text);
    let response_type_getter =
        make_accessor_fn(context, "get responseType", 0, xhr_get_response_type);
    let response_type_setter =
        make_accessor_fn(context, "set responseType", 1, xhr_set_response_type);
    let timeout_getter = make_accessor_fn(context, "get timeout", 0, xhr_get_timeout);
    let timeout_setter = make_accessor_fn(context, "set timeout", 1, xhr_set_timeout);
    let with_creds_getter =
        make_accessor_fn(context, "get withCredentials", 0, xhr_get_with_credentials);
    let with_creds_setter =
        make_accessor_fn(context, "set withCredentials", 1, xhr_set_with_credentials);
    let mut init = ObjectInitializer::with_native_data(XhrData::default(), context);
    init.property(js_string!("readyState"), JsValue::from(0), attrs)
        .property(js_string!("status"), JsValue::from(0), attrs)
        .property(js_string!("statusText"), js_string!(""), attrs)
        .property(js_string!("responseURL"), js_string!(""), attrs)
        .property(js_string!("response"), js_string!(""), attrs)
        .property(js_string!("onload"), JsValue::null(), attrs)
        .property(js_string!("onerror"), JsValue::null(), attrs)
        .property(js_string!("onabort"), JsValue::null(), attrs)
        .property(js_string!("ontimeout"), JsValue::null(), attrs)
        .property(js_string!("onreadystatechange"), JsValue::null(), attrs)
        .accessor(
            js_string!("responseText"),
            Some(response_text_getter),
            None,
            accessor_attrs,
        )
        .accessor(
            js_string!("responseType"),
            Some(response_type_getter),
            Some(response_type_setter),
            accessor_attrs,
        )
        .accessor(
            js_string!("timeout"),
            Some(timeout_getter),
            Some(timeout_setter),
            accessor_attrs,
        )
        .accessor(
            js_string!("withCredentials"),
            Some(with_creds_getter),
            Some(with_creds_setter),
            accessor_attrs,
        );
    type XhrFn = fn(&JsValue, &[JsValue], &mut Context) -> JsResult<JsValue>;
    for (name, func, len) in [
        ("open", xhr_open as XhrFn, 2),
        ("setRequestHeader", xhr_set_request_header, 2),
        ("overrideMimeType", xhr_override_mime_type, 1),
        ("send", xhr_send, 1),
        ("abort", xhr_abort, 0),
        ("getResponseHeader", xhr_get_response_header, 1),
        ("getAllResponseHeaders", xhr_get_all_response_headers, 0),
        ("addEventListener", xhr_add_event_listener, 2),
        ("removeEventListener", xhr_remove_event_listener, 2),
    ] {
        init.function(NativeFunction::from_fn_ptr(func), JsString::from(name), len);
    }
    let obj = init.build();
    if let Some(proto_data) = context.get_data::<XhrProto>() {
        obj.set_prototype(Some(proto_data.proto.clone()));
    }
    Ok(obj.into())
}

fn require_xhr_object(this: &JsValue) -> JsResult<(JsObject, Rc<RefCell<XhrInner>>)> {
    let obj = this
        .as_object()
        .ok_or_else(|| JsNativeError::typ().with_message("invalid XMLHttpRequest receiver"))?;
    let inner = {
        let data = obj
            .downcast_ref::<XhrData>()
            .ok_or_else(|| JsNativeError::typ().with_message("invalid XMLHttpRequest receiver"))?;
        Rc::clone(&data.inner)
    };
    Ok((obj, inner))
}

fn borrow_xhr(inner_rc: &RefCell<XhrInner>) -> JsResult<Ref<'_, XhrInner>> {
    inner_rc.try_borrow().map_err(|_| {
        JsNativeError::error()
            .with_message("XMLHttpRequest re-entrancy error")
            .into()
    })
}

fn borrow_xhr_mut(inner_rc: &RefCell<XhrInner>) -> JsResult<RefMut<'_, XhrInner>> {
    inner_rc.try_borrow_mut().map_err(|_| {
        JsNativeError::error()
            .with_message("XMLHttpRequest re-entrancy error")
            .into()
    })
}

fn xhr_get_response_text(
    this: &JsValue,
    _args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let (_this_obj, inner_rc) = require_xhr_object(this)?;
    let inner = borrow_xhr(&inner_rc)?;
    if !matches!(inner.response_type.as_str(), "" | "text") {
        return Err(make_dom_exception_error(
            context,
            "responseText is only available when responseType is '' or 'text'",
            "InvalidStateError",
        ));
    }
    Ok(JsString::from(inner.response_text.as_str()).into())
}

fn xhr_get_response_type(
    this: &JsValue,
    _args: &[JsValue],
    _context: &mut Context,
) -> JsResult<JsValue> {
    let (_this_obj, inner_rc) = require_xhr_object(this)?;
    let inner = borrow_xhr(&inner_rc)?;
    Ok(JsString::from(inner.response_type.as_str()).into())
}

fn xhr_set_response_type(
    this: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let (_this_obj, inner_rc) = require_xhr_object(this)?;
    let raw = read_str_arg(args, 0, context)?;
    if matches!(raw.as_str(), "" | "text" | "json" | "arraybuffer") {
        borrow_xhr_mut(&inner_rc)?.response_type = raw;
    }
    Ok(JsValue::undefined())
}

fn xhr_get_timeout(this: &JsValue, _args: &[JsValue], _context: &mut Context) -> JsResult<JsValue> {
    let (_this_obj, inner_rc) = require_xhr_object(this)?;
    Ok(JsValue::from(borrow_xhr(&inner_rc)?.timeout))
}

fn xhr_set_timeout(this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let (_this_obj, inner_rc) = require_xhr_object(this)?;
    let ms = args.get_or_undefined(0).to_u32(context)?;
    borrow_xhr_mut(&inner_rc)?.timeout = ms;
    Ok(JsValue::undefined())
}

fn xhr_get_with_credentials(
    this: &JsValue,
    _args: &[JsValue],
    _context: &mut Context,
) -> JsResult<JsValue> {
    let (_this_obj, inner_rc) = require_xhr_object(this)?;
    Ok(JsValue::from(borrow_xhr(&inner_rc)?.with_credentials))
}

fn xhr_set_with_credentials(
    this: &JsValue,
    args: &[JsValue],
    _context: &mut Context,
) -> JsResult<JsValue> {
    let (_this_obj, inner_rc) = require_xhr_object(this)?;
    let flag = args.get_or_undefined(0).to_boolean();
    borrow_xhr_mut(&inner_rc)?.with_credentials = flag;
    Ok(JsValue::undefined())
}

fn xhr_override_mime_type(
    this: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let (_this_obj, inner_rc) = require_xhr_object(this)?;
    let max_bytes = with_bridge(context, |state| state.limits.max_string_bytes)?;
    let mime = read_str_arg(args, 0, context)?;
    check_string_limit(&mime, max_bytes, "XMLHttpRequest MIME type")?;
    let mut inner = borrow_xhr_mut(&inner_rc)?;
    if inner.ready_state >= 3 {
        return Err(make_dom_exception_error(
            context,
            "XMLHttpRequest cannot override MIME type in LOADING or DONE state",
            "InvalidStateError",
        ));
    }
    inner.override_mime = Some(mime);
    Ok(JsValue::undefined())
}

fn xhr_add_event_listener(
    this: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let (this_obj, _inner_rc) = require_xhr_object(this)?;
    let max_bytes = with_bridge(context, |state| state.limits.max_string_bytes)?;
    let event_type = read_str_arg(args, 0, context)?;
    check_string_limit(&event_type, max_bytes, "XMLHttpRequest event type")?;
    let Some(callback) = args
        .get_or_undefined(1)
        .as_object()
        .filter(|obj| obj.is_callable())
    else {
        return Ok(JsValue::undefined());
    };
    let data = this_obj
        .downcast_ref::<XhrData>()
        .ok_or_else(|| JsNativeError::typ().with_message("invalid XMLHttpRequest receiver"))?;
    let mut listeners = data
        .listeners
        .try_borrow_mut()
        .map_err(|_| JsNativeError::error().with_message("XMLHttpRequest re-entrancy error"))?;
    if listeners.len() < MAX_XHR_LISTENERS
        && !listeners
            .iter()
            .any(|(kind, cb)| kind == &event_type && JsObject::equals(cb, &callback))
    {
        listeners.push((event_type, callback));
    }
    Ok(JsValue::undefined())
}

fn xhr_remove_event_listener(
    this: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let (this_obj, _inner_rc) = require_xhr_object(this)?;
    let event_type = read_str_arg(args, 0, context)?;
    let Some(callback) = args
        .get_or_undefined(1)
        .as_object()
        .filter(|obj| obj.is_callable())
    else {
        return Ok(JsValue::undefined());
    };
    let data = this_obj
        .downcast_ref::<XhrData>()
        .ok_or_else(|| JsNativeError::typ().with_message("invalid XMLHttpRequest receiver"))?;
    let mut listeners = data
        .listeners
        .try_borrow_mut()
        .map_err(|_| JsNativeError::error().with_message("XMLHttpRequest re-entrancy error"))?;
    listeners.retain(|(kind, cb)| !(kind == &event_type && JsObject::equals(cb, &callback)));
    Ok(JsValue::undefined())
}

fn collect_xhr_listeners(this_obj: &JsObject, event_type: &str) -> JsResult<Vec<JsObject>> {
    let data = this_obj
        .downcast_ref::<XhrData>()
        .ok_or_else(|| JsNativeError::typ().with_message("invalid XMLHttpRequest receiver"))?;
    let listeners = data
        .listeners
        .try_borrow()
        .map_err(|_| JsNativeError::error().with_message("XMLHttpRequest re-entrancy error"))?;
    Ok(listeners
        .iter()
        .filter(|(kind, _)| kind == event_type)
        .map(|(_, cb)| cb.clone())
        .collect())
}

fn dispatch_xhr_event(
    this_obj: &JsObject,
    prop_name: &str,
    event_type: &str,
    context: &mut Context,
) -> JsResult<()> {
    let handler = this_obj.get(JsString::from(prop_name), context)?;
    let prop_cb = handler.as_object().filter(|obj| obj.is_callable());
    let listeners = collect_xhr_listeners(this_obj, event_type)?;
    if prop_cb.is_none() && listeners.is_empty() {
        return Ok(());
    }
    let attrs = Attribute::READONLY | Attribute::ENUMERABLE;
    let event_obj: JsValue = ObjectInitializer::new(context)
        .property(js_string!("type"), JsString::from(event_type), attrs)
        .property(js_string!("target"), JsValue::from(this_obj.clone()), attrs)
        .property(
            js_string!("currentTarget"),
            JsValue::from(this_obj.clone()),
            attrs,
        )
        .build()
        .into();
    let receiver = JsValue::from(this_obj.clone());
    if let Some(callback) = prop_cb {
        callback.call(&receiver, std::slice::from_ref(&event_obj), context)?;
    }
    for callback in listeners {
        callback.call(&receiver, std::slice::from_ref(&event_obj), context)?;
    }
    Ok(())
}

fn empty_response_for_type(response_type: &str) -> JsValue {
    if matches!(response_type, "json" | "arraybuffer") {
        JsValue::null()
    } else {
        js_string!("").into()
    }
}

fn reset_xhr_response_props(
    this_obj: &JsObject,
    ready_state: u8,
    response_type: &str,
    context: &mut Context,
) -> JsResult<()> {
    this_obj.set(
        js_string!("readyState"),
        JsValue::from(i32::from(ready_state)),
        false,
        context,
    )?;
    this_obj.set(js_string!("status"), JsValue::from(0), false, context)?;
    this_obj.set(js_string!("statusText"), js_string!(""), false, context)?;
    this_obj.set(js_string!("responseURL"), js_string!(""), false, context)?;
    this_obj.set(
        js_string!("response"),
        empty_response_for_type(response_type),
        false,
        context,
    )?;
    Ok(())
}

fn xhr_open(this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let (this_obj, inner_rc) = require_xhr_object(this)?;
    let max_bytes = with_bridge(context, |state| state.limits.max_string_bytes)?;
    let raw_method = read_str_arg(args, 0, context)?;
    let url = read_str_arg(args, 1, context)?;
    check_string_limit(&raw_method, max_bytes, "XMLHttpRequest method")?;
    check_string_limit(&url, max_bytes, "XMLHttpRequest URL")?;
    let method =
        parse_fetch_method(&raw_method).map_err(|msg| JsNativeError::syntax().with_message(msg))?;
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
    reset_xhr_response_props(&this_obj, 1, &response_type, context)?;
    dispatch_xhr_event(&this_obj, "onreadystatechange", "readystatechange", context)?;
    Ok(JsValue::undefined())
}

fn xhr_set_request_header(
    this: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let (_this_obj, inner_rc) = require_xhr_object(this)?;
    let max_bytes = with_bridge(context, |state| state.limits.max_string_bytes)?;
    let name = read_str_arg(args, 0, context)?;
    let value = read_str_arg(args, 1, context)?;
    check_string_limit(&name, max_bytes, "XMLHttpRequest header name")?;
    check_string_limit(&value, max_bytes, "XMLHttpRequest header value")?;
    validate_fetch_header_name(&name).map_err(|msg| JsNativeError::syntax().with_message(msg))?;
    let mut inner = borrow_xhr_mut(&inner_rc)?;
    if inner.ready_state != 1 {
        return Err(make_dom_exception_error(
            context,
            "XMLHttpRequest must be in OPENED state to set request headers",
            "InvalidStateError",
        ));
    }
    if inner.request_headers.len() < MAX_XHR_HEADERS {
        inner.request_headers.push((name, value));
    }
    Ok(JsValue::undefined())
}

fn xhr_abort(this: &JsValue, _args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let (this_obj, inner_rc) = require_xhr_object(this)?;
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
    reset_xhr_response_props(&this_obj, 0, &response_type, context)?;
    dispatch_xhr_event(&this_obj, "onabort", "abort", context)?;
    Ok(JsValue::undefined())
}

fn parse_xhr_send_body(
    args: &[JsValue],
    max_bytes: usize,
    context: &mut Context,
) -> JsResult<Option<Vec<u8>>> {
    match args.first() {
        Some(val) if !val.is_undefined() && !val.is_null() => {
            let s = val.to_string(context)?.to_std_string_escaped();
            check_string_limit(&s, max_bytes, "XMLHttpRequest body")?;
            Ok(Some(s.into_bytes()))
        }
        _ => Ok(None),
    }
}

fn set_xhr_ready_state(
    this_obj: &JsObject,
    inner_rc: &Rc<RefCell<XhrInner>>,
    state: u8,
    context: &mut Context,
) -> JsResult<()> {
    borrow_xhr_mut(inner_rc)?.ready_state = state;
    this_obj.set(
        js_string!("readyState"),
        JsValue::from(i32::from(state)),
        false,
        context,
    )?;
    Ok(())
}

fn current_xhr_ready_state(inner_rc: &Rc<RefCell<XhrInner>>) -> JsResult<u8> {
    Ok(borrow_xhr(inner_rc)?.ready_state)
}

fn compute_xhr_response_value(
    response_type: &str,
    body: &str,
    body_bytes: &[u8],
    context: &mut Context,
) -> JsResult<JsValue> {
    match response_type {
        "json" => match serde_json::from_str::<serde_json::Value>(body) {
            Ok(parsed) => JsValue::from_json(&parsed, context),
            Err(_) => Ok(JsValue::null()),
        },
        "arraybuffer" => {
            let block = AlignedVec::from_iter(0, body_bytes.iter().copied());
            let buf = JsArrayBuffer::from_byte_block(block, context)?;
            Ok(buf.into())
        }
        _ => Ok(JsString::from(body).into()),
    }
}

fn complete_xhr_success(
    this_obj: &JsObject,
    inner_rc: &Rc<RefCell<XhrInner>>,
    mut resp: JsFetchResponse,
    method: &str,
    context: &mut Context,
) -> JsResult<()> {
    if method == "HEAD" {
        resp.body_bytes.clear();
    }
    let response_type = {
        let mut inner = borrow_xhr_mut(inner_rc)?;
        inner.response_headers = std::mem::take(&mut resp.headers);
        inner.ready_state = 2;
        inner.response_type.clone()
    };
    this_obj.set(
        js_string!("status"),
        JsValue::from(i32::from(resp.status)),
        false,
        context,
    )?;
    this_obj.set(
        js_string!("statusText"),
        JsString::from(http_status_text(resp.status)),
        false,
        context,
    )?;
    this_obj.set(
        js_string!("responseURL"),
        JsString::from(resp.url.as_str()),
        false,
        context,
    )?;
    this_obj.set(js_string!("readyState"), JsValue::from(2), false, context)?;
    dispatch_xhr_event(this_obj, "onreadystatechange", "readystatechange", context)?;
    if current_xhr_ready_state(inner_rc)? == 0 {
        return Ok(());
    }

    set_xhr_ready_state(this_obj, inner_rc, 3, context)?;
    dispatch_xhr_event(this_obj, "onreadystatechange", "readystatechange", context)?;
    if current_xhr_ready_state(inner_rc)? == 0 {
        return Ok(());
    }

    let body_text = resp.body_text();
    let response_val =
        compute_xhr_response_value(&response_type, &body_text, &resp.body_bytes, context)?;
    borrow_xhr_mut(inner_rc)?.response_text = body_text.into_owned();
    this_obj.set(js_string!("response"), response_val, false, context)?;
    set_xhr_ready_state(this_obj, inner_rc, 4, context)?;
    dispatch_xhr_event(this_obj, "onreadystatechange", "readystatechange", context)?;
    if current_xhr_ready_state(inner_rc)? == 0 {
        return Ok(());
    }
    dispatch_xhr_event(this_obj, "onload", "load", context)
}

fn complete_xhr_failure(
    this_obj: &JsObject,
    inner_rc: &Rc<RefCell<XhrInner>>,
    prop_name: &str,
    event_type: &str,
    context: &mut Context,
) -> JsResult<()> {
    let response_type = {
        let mut inner = borrow_xhr_mut(inner_rc)?;
        inner.response_headers.clear();
        inner.response_text.clear();
        inner.ready_state = 4;
        inner.response_type.clone()
    };
    reset_xhr_response_props(this_obj, 4, &response_type, context)?;
    dispatch_xhr_event(this_obj, "onreadystatechange", "readystatechange", context)?;
    if current_xhr_ready_state(inner_rc)? == 0 {
        return Ok(());
    }
    dispatch_xhr_event(this_obj, prop_name, event_type, context)
}

fn xhr_send(this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let (this_obj, inner_rc) = require_xhr_object(this)?;
    let max_bytes = with_bridge(context, |state| state.limits.max_string_bytes)?;
    let body = parse_xhr_send_body(args, max_bytes, context)?;
    let (method, url, request_headers, with_credentials, timeout_ms) = {
        let inner = borrow_xhr(&inner_rc)?;
        if inner.ready_state != 1 {
            return Err(make_dom_exception_error(
                context,
                "XMLHttpRequest must be in OPENED state before calling send",
                "InvalidStateError",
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
        crate::js::blob::lookup_blob(context, &url).map(|(bytes, mime)| JsFetchResponse {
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
        with_bridge(context, |state| {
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
            complete_xhr_failure(&this_obj, &inner_rc, "ontimeout", "timeout", context)?;
        }
        Some(resp) if resp.status != 0 => {
            complete_xhr_success(&this_obj, &inner_rc, resp, &method, context)?;
        }
        _ => {
            complete_xhr_failure(&this_obj, &inner_rc, "onerror", "error", context)?;
        }
    }
    Ok(JsValue::undefined())
}

fn xhr_get_response_header(
    this: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let (_this_obj, inner_rc) = require_xhr_object(this)?;
    let name = read_str_arg(args, 0, context)?;
    let inner = borrow_xhr(&inner_rc)?;
    if inner.ready_state < 2 {
        return Ok(JsValue::null());
    }
    if name.eq_ignore_ascii_case("content-type")
        && let Some(ref mime) = inner.override_mime
    {
        return Ok(JsString::from(mime.as_str()).into());
    }
    let vals: Vec<&str> = inner
        .response_headers
        .iter()
        .filter(|(k, _)| k.eq_ignore_ascii_case(&name))
        .map(|(_, v)| v.trim())
        .collect();
    if vals.is_empty() {
        Ok(JsValue::null())
    } else {
        Ok(JsString::from(vals.join(", ")).into())
    }
}

fn xhr_get_all_response_headers(
    this: &JsValue,
    _args: &[JsValue],
    _context: &mut Context,
) -> JsResult<JsValue> {
    let (_this_obj, inner_rc) = require_xhr_object(this)?;
    let inner = borrow_xhr(&inner_rc)?;
    if inner.ready_state < 2 {
        return Ok(js_string!("").into());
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
        return Ok(js_string!("").into());
    }
    let mut out = String::new();
    for (k, vals) in grouped {
        out.push_str(&k);
        out.push_str(": ");
        out.push_str(&vals.join(", "));
        out.push_str("\r\n");
    }
    Ok(JsString::from(out).into())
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
