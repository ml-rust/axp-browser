//! Bounded Web Storage (`localStorage`, `sessionStorage`) and `XMLHttpRequest` bindings.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use boa_engine::object::{FunctionObjectBuilder, ObjectInitializer};
use boa_engine::property::Attribute;
use boa_engine::{
    Context, Finalize, JsArgs, JsData, JsNativeError, JsObject, JsResult, JsString, JsValue,
    NativeFunction, Trace, js_string,
};

use crate::js::dom_bridge::{
    DomBridgeState, check_string_limit, decode_data_url, dispatch_window_event, make_accessor_fn,
    read_str_arg, with_bridge,
};
use crate::js::runtime::{parse_fetch_method, validate_fetch_header_name};
use crate::js::web_apis::make_dom_exception_error;

const MAX_STORAGE_KEYS: usize = 256;
const MAX_STORAGE_VALUE_BYTES: usize = 65_536;
const MAX_XHR_HEADERS: usize = 64;

#[derive(Clone, PartialEq, Eq, Trace, Finalize, JsData)]
enum StorageKind {
    Local,
    Session,
}

/// Install bounded `localStorage` and `sessionStorage` objects onto `window` and globalThis.
pub(crate) fn install_web_storage(context: &mut Context, window_obj: &JsObject) -> JsResult<()> {
    let local_obj = build_storage_object(StorageKind::Local, context);
    let session_obj = build_storage_object(StorageKind::Session, context);
    window_obj.set(
        js_string!("localStorage"),
        local_obj.clone(),
        false,
        context,
    )?;
    window_obj.set(
        js_string!("sessionStorage"),
        session_obj.clone(),
        false,
        context,
    )?;
    context.register_global_property(js_string!("localStorage"), local_obj, Attribute::all())?;
    context.register_global_property(
        js_string!("sessionStorage"),
        session_obj,
        Attribute::all(),
    )?;
    Ok(())
}

fn build_storage_object(kind: StorageKind, context: &mut Context) -> JsObject {
    let length_getter = make_accessor_fn(context, "get length", 0, storage_get_length);
    ObjectInitializer::with_native_data(kind, context)
        .function(
            NativeFunction::from_fn_ptr(storage_get_item),
            js_string!("getItem"),
            1,
        )
        .function(
            NativeFunction::from_fn_ptr(storage_set_item),
            js_string!("setItem"),
            2,
        )
        .function(
            NativeFunction::from_fn_ptr(storage_remove_item),
            js_string!("removeItem"),
            1,
        )
        .function(
            NativeFunction::from_fn_ptr(storage_clear),
            js_string!("clear"),
            0,
        )
        .function(
            NativeFunction::from_fn_ptr(storage_key),
            js_string!("key"),
            1,
        )
        .accessor(
            js_string!("length"),
            Some(length_getter),
            None,
            Attribute::CONFIGURABLE | Attribute::ENUMERABLE,
        )
        .build()
}

fn read_storage_kind(this: &JsValue) -> JsResult<StorageKind> {
    this.as_object()
        .and_then(|obj| obj.downcast_ref::<StorageKind>().map(|k| (*k).clone()))
        .ok_or_else(|| {
            JsNativeError::typ()
                .with_message("invalid Storage receiver")
                .into()
        })
}

fn storage_map_mut<'a>(
    state: &'a mut DomBridgeState,
    kind: &StorageKind,
) -> &'a mut HashMap<String, String> {
    match kind {
        StorageKind::Local => &mut state.local_storage,
        StorageKind::Session => &mut state.session_storage,
    }
}

fn storage_get_item(this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let kind = read_storage_kind(this)?;
    let key = read_str_arg(args, 0, context)?;
    let val = with_bridge(context, |state| {
        storage_map_mut(state, &kind).get(&key).cloned()
    })?;
    Ok(val.map_or_else(JsValue::null, |v| JsString::from(v).into()))
}

fn current_document_url(state: &DomBridgeState) -> String {
    state
        .last_url
        .clone()
        .or_else(|| state.base_url.clone())
        .unwrap_or_default()
}

fn dispatch_storage_event(
    context: &mut Context,
    key: Option<&str>,
    old_value: Option<&str>,
    new_value: Option<&str>,
    url: &str,
) -> JsResult<()> {
    let attrs = Attribute::READONLY | Attribute::ENUMERABLE;
    let key_js = key.map_or_else(JsValue::null, |k| JsString::from(k).into());
    let old_js = old_value.map_or_else(JsValue::null, |v| JsString::from(v).into());
    let new_js = new_value.map_or_else(JsValue::null, |v| JsString::from(v).into());
    let event_obj: JsValue = ObjectInitializer::new(context)
        .property(js_string!("type"), js_string!("storage"), attrs)
        .property(js_string!("key"), key_js, attrs)
        .property(js_string!("oldValue"), old_js, attrs)
        .property(js_string!("newValue"), new_js, attrs)
        .property(js_string!("url"), JsString::from(url), attrs)
        .build()
        .into();
    dispatch_window_event(context, "storage", event_obj)
}

fn storage_set_item(this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let kind = read_storage_kind(this)?;
    let key = read_str_arg(args, 0, context)?;
    let val = read_str_arg(args, 1, context)?;
    check_string_limit(&key, MAX_STORAGE_VALUE_BYTES, "storage key")?;
    check_string_limit(&val, MAX_STORAGE_VALUE_BYTES, "storage value")?;
    let outcome = with_bridge(context, |state| {
        let url = current_document_url(state);
        let map = storage_map_mut(state, &kind);
        if !map.contains_key(&key) && map.len() >= MAX_STORAGE_KEYS {
            return None;
        }
        let old = map.get(&key).cloned();
        if old.as_deref() == Some(val.as_str()) {
            return Some((false, old, url));
        }
        map.insert(key.clone(), val.clone());
        Some((true, old, url))
    })?;
    let Some((changed, old, url)) = outcome else {
        return Err(make_dom_exception_error(
            context,
            "QuotaExceededError: storage key limit exceeded",
            "QuotaExceededError",
        ));
    };
    if changed && kind == StorageKind::Local {
        dispatch_storage_event(context, Some(&key), old.as_deref(), Some(&val), &url)?;
    }
    Ok(JsValue::undefined())
}

fn storage_remove_item(
    this: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let kind = read_storage_kind(this)?;
    let key = read_str_arg(args, 0, context)?;
    let (removed, url) = with_bridge(context, |state| {
        let url = current_document_url(state);
        let removed = storage_map_mut(state, &kind).remove(&key);
        (removed, url)
    })?;
    if let Some(old) = removed
        && kind == StorageKind::Local
    {
        dispatch_storage_event(context, Some(&key), Some(&old), None, &url)?;
    }
    Ok(JsValue::undefined())
}

fn storage_clear(this: &JsValue, _args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let kind = read_storage_kind(this)?;
    let (was_non_empty, url) = with_bridge(context, |state| {
        let url = current_document_url(state);
        let map = storage_map_mut(state, &kind);
        let non_empty = !map.is_empty();
        map.clear();
        (non_empty, url)
    })?;
    if was_non_empty && kind == StorageKind::Local {
        dispatch_storage_event(context, None, None, None, &url)?;
    }
    Ok(JsValue::undefined())
}

fn storage_key(this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let kind = read_storage_kind(this)?;
    let raw = args.get_or_undefined(0).to_number(context)?;
    if !raw.is_finite() || raw < 0.0 {
        return Ok(JsValue::null());
    }
    let idx = raw as usize;
    let found = with_bridge(context, |state| {
        let mut keys: Vec<&str> = storage_map_mut(state, &kind)
            .keys()
            .map(String::as_str)
            .collect();
        keys.sort_unstable();
        keys.get(idx).map(|k| (*k).to_owned())
    })?;
    Ok(found.map_or_else(JsValue::null, |k| JsString::from(k).into()))
}

fn storage_get_length(
    this: &JsValue,
    _args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let kind = read_storage_kind(this)?;
    let len = with_bridge(context, |state| storage_map_mut(state, &kind).len())?;
    Ok(JsValue::from(len as u32))
}

#[derive(Default)]
struct XhrInner {
    method: String,
    url: String,
    request_headers: Vec<(String, String)>,
    response_headers: Vec<(String, String)>,
    ready_state: u8,
}

#[derive(Clone, Default, Trace, Finalize, JsData)]
struct XhrData {
    #[unsafe_ignore_trace]
    inner: Rc<RefCell<XhrInner>>,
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
    let obj = ObjectInitializer::with_native_data(XhrData::default(), context)
        .property(js_string!("readyState"), JsValue::from(0), attrs)
        .property(js_string!("status"), JsValue::from(0), attrs)
        .property(js_string!("responseText"), js_string!(""), attrs)
        .property(js_string!("onload"), JsValue::null(), attrs)
        .property(js_string!("onerror"), JsValue::null(), attrs)
        .property(js_string!("onreadystatechange"), JsValue::null(), attrs)
        .function(NativeFunction::from_fn_ptr(xhr_open), js_string!("open"), 2)
        .function(
            NativeFunction::from_fn_ptr(xhr_set_request_header),
            js_string!("setRequestHeader"),
            2,
        )
        .function(NativeFunction::from_fn_ptr(xhr_send), js_string!("send"), 1)
        .function(
            NativeFunction::from_fn_ptr(xhr_get_response_header),
            js_string!("getResponseHeader"),
            1,
        )
        .build();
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

fn invoke_xhr_handler(
    this_obj: &JsObject,
    prop_name: &str,
    event_type: &str,
    context: &mut Context,
) -> JsResult<()> {
    let handler = this_obj.get(JsString::from(prop_name), context)?;
    let Some(callback) = handler.as_object().filter(|obj| obj.is_callable()) else {
        return Ok(());
    };
    let attrs = Attribute::READONLY | Attribute::ENUMERABLE;
    let event_obj: JsValue = ObjectInitializer::new(context)
        .property(js_string!("type"), JsString::from(event_type), attrs)
        .property(js_string!("target"), JsValue::from(this_obj.clone()), attrs)
        .build()
        .into();
    let receiver = JsValue::from(this_obj.clone());
    callback.call(&receiver, std::slice::from_ref(&event_obj), context)?;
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
    {
        let mut inner = inner_rc
            .try_borrow_mut()
            .map_err(|_| JsNativeError::error().with_message("XMLHttpRequest re-entrancy error"))?;
        inner.method = method;
        inner.url = url;
        inner.request_headers.clear();
        inner.response_headers.clear();
        inner.ready_state = 1;
    }
    this_obj.set(js_string!("readyState"), JsValue::from(1), false, context)?;
    this_obj.set(js_string!("status"), JsValue::from(0), false, context)?;
    this_obj.set(js_string!("responseText"), js_string!(""), false, context)?;
    invoke_xhr_handler(&this_obj, "onreadystatechange", "readystatechange", context)?;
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
    let mut inner = inner_rc
        .try_borrow_mut()
        .map_err(|_| JsNativeError::error().with_message("XMLHttpRequest re-entrancy error"))?;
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

fn xhr_send(this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let (this_obj, inner_rc) = require_xhr_object(this)?;
    let max_bytes = with_bridge(context, |state| state.limits.max_string_bytes)?;
    let body = match args.first() {
        Some(val) if !val.is_undefined() && !val.is_null() => {
            let s = val.to_string(context)?.to_std_string_escaped();
            check_string_limit(&s, max_bytes, "XMLHttpRequest body")?;
            Some(s.into_bytes())
        }
        _ => None,
    };
    let (method, url, request_headers) = {
        let inner = inner_rc
            .try_borrow()
            .map_err(|_| JsNativeError::error().with_message("XMLHttpRequest re-entrancy error"))?;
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
        )
    };

    let resolved = if url
        .get(..5)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case("data:"))
    {
        decode_data_url(&url, max_bytes)
    } else {
        with_bridge(context, |state| {
            state.lookup_or_record_fetch(&url, &method, request_headers, body)
        })?
    };

    let is_ok = match resolved {
        Some(mut resp) if resp.status != 0 => {
            if method == "HEAD" {
                resp.body.clear();
            }
            {
                let mut inner = inner_rc.try_borrow_mut().map_err(|_| {
                    JsNativeError::error().with_message("XMLHttpRequest re-entrancy error")
                })?;
                inner.response_headers = resp.headers;
                inner.ready_state = 4;
            }
            this_obj.set(
                js_string!("status"),
                JsValue::from(i32::from(resp.status)),
                false,
                context,
            )?;
            this_obj.set(
                js_string!("responseText"),
                JsString::from(resp.body),
                false,
                context,
            )?;
            this_obj.set(js_string!("readyState"), JsValue::from(4), false, context)?;
            true
        }
        _ => {
            {
                let mut inner = inner_rc.try_borrow_mut().map_err(|_| {
                    JsNativeError::error().with_message("XMLHttpRequest re-entrancy error")
                })?;
                inner.response_headers.clear();
                inner.ready_state = 4;
            }
            this_obj.set(js_string!("status"), JsValue::from(0), false, context)?;
            this_obj.set(js_string!("responseText"), js_string!(""), false, context)?;
            this_obj.set(js_string!("readyState"), JsValue::from(4), false, context)?;
            false
        }
    };

    invoke_xhr_handler(&this_obj, "onreadystatechange", "readystatechange", context)?;
    if is_ok {
        invoke_xhr_handler(&this_obj, "onload", "load", context)?;
    } else {
        invoke_xhr_handler(&this_obj, "onerror", "error", context)?;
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
    let inner = inner_rc
        .try_borrow()
        .map_err(|_| JsNativeError::error().with_message("XMLHttpRequest re-entrancy error"))?;
    let vals: Vec<&str> = inner
        .response_headers
        .iter()
        .filter(|(k, _)| k.eq_ignore_ascii_case(&name))
        .map(|(_, v)| v.as_str())
        .collect();
    if vals.is_empty() {
        Ok(JsValue::null())
    } else {
        Ok(JsString::from(vals.join(", ")).into())
    }
}
