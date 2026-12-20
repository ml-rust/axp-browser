//! Zero-network constructor surfaces for `EventSource` and `WebSocket`.

use std::cell::Cell;

use boa_engine::object::{FunctionObjectBuilder, ObjectInitializer};
use boa_engine::property::Attribute;
use boa_engine::{
    Context, Finalize, JsArgs, JsData, JsNativeError, JsObject, JsResult, JsString, JsValue,
    NativeFunction, Trace, js_string,
};
use boa_gc::GcRefCell;
use url::Url;

use crate::js::dom_bridge::{check_string_limit, make_accessor_fn, with_bridge};
use crate::js::web_apis::make_dom_exception_error;

const ES_CONNECTING: i32 = 0;
const ES_OPEN: i32 = 1;
const ES_CLOSED: i32 = 2;

const WS_CONNECTING: i32 = 0;
const WS_OPEN: i32 = 1;
const WS_CLOSING: i32 = 2;
const WS_CLOSED: i32 = 3;

const MAX_LISTENERS: usize = 64;

#[derive(Clone, Trace, Finalize)]
struct SimpleListener {
    event_type: String,
    callback: JsObject,
}

#[derive(Trace, Finalize, JsData)]
struct EventSourceData {
    #[unsafe_ignore_trace]
    url: String,
    #[unsafe_ignore_trace]
    ready_state: Cell<i32>,
    listeners: GcRefCell<Vec<SimpleListener>>,
}

#[derive(Trace, Finalize, JsData)]
struct WebSocketData {
    #[unsafe_ignore_trace]
    url: String,
    #[unsafe_ignore_trace]
    ready_state: Cell<i32>,
    listeners: GcRefCell<Vec<SimpleListener>>,
}

/// Register `EventSource` and `WebSocket` constructors on `window_obj` and globals.
pub(crate) fn install_realtime_apis(context: &mut Context, window_obj: &JsObject) -> JsResult<()> {
    let es_ctor: JsObject = FunctionObjectBuilder::new(
        context.realm(),
        NativeFunction::from_fn_ptr(event_source_ctor),
    )
    .name(js_string!("EventSource"))
    .length(1)
    .constructor(true)
    .build()
    .into();
    es_ctor.set(js_string!("CONNECTING"), ES_CONNECTING, false, context)?;
    es_ctor.set(js_string!("OPEN"), ES_OPEN, false, context)?;
    es_ctor.set(js_string!("CLOSED"), ES_CLOSED, false, context)?;
    window_obj.set(js_string!("EventSource"), es_ctor.clone(), false, context)?;
    context.register_global_property(js_string!("EventSource"), es_ctor, Attribute::all())?;

    let ws_ctor: JsObject = FunctionObjectBuilder::new(
        context.realm(),
        NativeFunction::from_fn_ptr(web_socket_ctor),
    )
    .name(js_string!("WebSocket"))
    .length(1)
    .constructor(true)
    .build()
    .into();
    ws_ctor.set(js_string!("CONNECTING"), WS_CONNECTING, false, context)?;
    ws_ctor.set(js_string!("OPEN"), WS_OPEN, false, context)?;
    ws_ctor.set(js_string!("CLOSING"), WS_CLOSING, false, context)?;
    ws_ctor.set(js_string!("CLOSED"), WS_CLOSED, false, context)?;
    window_obj.set(js_string!("WebSocket"), ws_ctor.clone(), false, context)?;
    context.register_global_property(js_string!("WebSocket"), ws_ctor, Attribute::all())?;
    Ok(())
}

fn validate_url(
    raw: &str,
    allowed_schemes: &[&str],
    api_name: &str,
    context: &mut Context,
) -> JsResult<String> {
    let max_bytes = with_bridge(context, |state| state.limits.max_string_bytes)?;
    check_string_limit(raw, max_bytes, api_name)?;
    let base_url = with_bridge(context, |state| state.base_url.clone())?;
    let parsed = Url::parse(raw)
        .or_else(|_| {
            base_url
                .as_deref()
                .ok_or(url::ParseError::RelativeUrlWithoutBase)
                .and_then(Url::parse)
                .and_then(|base| base.join(raw))
        })
        .map_err(|_| {
            make_dom_exception_error(
                context,
                &format!("Failed to construct '{api_name}': invalid URL '{raw}'"),
                "SyntaxError",
            )
        })?;
    if !allowed_schemes.contains(&parsed.scheme()) {
        return Err(make_dom_exception_error(
            context,
            &format!(
                "Failed to construct '{api_name}': unsupported scheme '{}'",
                parsed.scheme()
            ),
            "SyntaxError",
        ));
    }
    Ok(parsed.to_string())
}

fn event_source_ctor(
    _this: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let raw_url = args
        .get_or_undefined(0)
        .to_string(context)?
        .to_std_string_escaped();
    let url = validate_url(&raw_url, &["http", "https"], "EventSource", context)?;
    let data = EventSourceData {
        url: url.clone(),
        ready_state: Cell::new(ES_CONNECTING),
        listeners: GcRefCell::new(Vec::new()),
    };
    let rs_get = make_accessor_fn(context, "get readyState", 0, es_get_ready_state);
    let url_get = make_accessor_fn(context, "get url", 0, es_get_url);
    let acc_attrs = Attribute::CONFIGURABLE | Attribute::ENUMERABLE;
    let handler_attrs = Attribute::WRITABLE | Attribute::CONFIGURABLE | Attribute::ENUMERABLE;
    let const_attrs = Attribute::READONLY | Attribute::ENUMERABLE;

    let obj = ObjectInitializer::with_native_data(data, context)
        .property(js_string!("CONNECTING"), ES_CONNECTING, const_attrs)
        .property(js_string!("OPEN"), ES_OPEN, const_attrs)
        .property(js_string!("CLOSED"), ES_CLOSED, const_attrs)
        .accessor(js_string!("readyState"), Some(rs_get), None, acc_attrs)
        .accessor(js_string!("url"), Some(url_get), None, acc_attrs)
        .property(js_string!("onopen"), JsValue::null(), handler_attrs)
        .property(js_string!("onmessage"), JsValue::null(), handler_attrs)
        .property(js_string!("onerror"), JsValue::null(), handler_attrs)
        .function(
            NativeFunction::from_fn_ptr(es_close),
            js_string!("close"),
            0,
        )
        .function(
            NativeFunction::from_fn_ptr(es_add_listener),
            js_string!("addEventListener"),
            2,
        )
        .function(
            NativeFunction::from_fn_ptr(es_remove_listener),
            js_string!("removeEventListener"),
            2,
        )
        .build();
    Ok(obj.into())
}

fn es_get_ready_state(
    this: &JsValue,
    _args: &[JsValue],
    _context: &mut Context,
) -> JsResult<JsValue> {
    let rs = this
        .as_object()
        .and_then(|o| {
            o.downcast_ref::<EventSourceData>()
                .map(|d| d.ready_state.get())
        })
        .unwrap_or(ES_CLOSED);
    Ok(JsValue::from(rs))
}

fn es_get_url(this: &JsValue, _args: &[JsValue], _context: &mut Context) -> JsResult<JsValue> {
    let url = this
        .as_object()
        .and_then(|o| o.downcast_ref::<EventSourceData>().map(|d| d.url.clone()))
        .unwrap_or_default();
    Ok(JsString::from(url).into())
}

fn es_close(this: &JsValue, _args: &[JsValue], _context: &mut Context) -> JsResult<JsValue> {
    if let Some(obj) = this.as_object()
        && let Some(data) = obj.downcast_ref::<EventSourceData>()
    {
        data.ready_state.set(ES_CLOSED);
    }
    Ok(JsValue::undefined())
}

fn es_add_listener(this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let event_type = args
        .get_or_undefined(0)
        .to_string(context)?
        .to_std_string_escaped()
        .to_ascii_lowercase();
    let Some(cb) = args
        .get_or_undefined(1)
        .as_object()
        .filter(|o| o.is_callable())
    else {
        return Err(JsNativeError::typ()
            .with_message("addEventListener requires a callable")
            .into());
    };
    if let Some(obj) = this.as_object()
        && let Some(data) = obj.downcast_ref::<EventSourceData>()
    {
        let mut listeners = data
            .listeners
            .try_borrow_mut()
            .map_err(|_| JsNativeError::error().with_message("listener re-entrancy error"))?;
        if listeners.len() < MAX_LISTENERS {
            listeners.push(SimpleListener {
                event_type,
                callback: cb,
            });
        }
    }
    Ok(JsValue::undefined())
}

fn es_remove_listener(
    this: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let event_type = args
        .get_or_undefined(0)
        .to_string(context)?
        .to_std_string_escaped()
        .to_ascii_lowercase();
    let Some(cb) = args.get_or_undefined(1).as_object() else {
        return Ok(JsValue::undefined());
    };
    if let Some(obj) = this.as_object()
        && let Some(data) = obj.downcast_ref::<EventSourceData>()
    {
        let mut listeners = data
            .listeners
            .try_borrow_mut()
            .map_err(|_| JsNativeError::error().with_message("listener re-entrancy error"))?;
        if let Some(pos) = listeners
            .iter()
            .position(|l| l.event_type == event_type && l.callback == cb)
        {
            listeners.remove(pos);
        }
    }
    Ok(JsValue::undefined())
}

fn web_socket_ctor(_this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let raw_url = args
        .get_or_undefined(0)
        .to_string(context)?
        .to_std_string_escaped();
    let url = validate_url(&raw_url, &["ws", "wss"], "WebSocket", context)?;
    let data = WebSocketData {
        url,
        ready_state: Cell::new(WS_CONNECTING),
        listeners: GcRefCell::new(Vec::new()),
    };
    let rs_get = make_accessor_fn(context, "get readyState", 0, ws_get_ready_state);
    let url_get = make_accessor_fn(context, "get url", 0, ws_get_url);
    let acc_attrs = Attribute::CONFIGURABLE | Attribute::ENUMERABLE;
    let handler_attrs = Attribute::WRITABLE | Attribute::CONFIGURABLE | Attribute::ENUMERABLE;
    let const_attrs = Attribute::READONLY | Attribute::ENUMERABLE;

    let obj = ObjectInitializer::with_native_data(data, context)
        .property(js_string!("CONNECTING"), WS_CONNECTING, const_attrs)
        .property(js_string!("OPEN"), WS_OPEN, const_attrs)
        .property(js_string!("CLOSING"), WS_CLOSING, const_attrs)
        .property(js_string!("CLOSED"), WS_CLOSED, const_attrs)
        .accessor(js_string!("readyState"), Some(rs_get), None, acc_attrs)
        .accessor(js_string!("url"), Some(url_get), None, acc_attrs)
        .property(js_string!("onopen"), JsValue::null(), handler_attrs)
        .property(js_string!("onmessage"), JsValue::null(), handler_attrs)
        .property(js_string!("onerror"), JsValue::null(), handler_attrs)
        .property(js_string!("onclose"), JsValue::null(), handler_attrs)
        .function(NativeFunction::from_fn_ptr(ws_send), js_string!("send"), 1)
        .function(
            NativeFunction::from_fn_ptr(ws_close),
            js_string!("close"),
            0,
        )
        .function(
            NativeFunction::from_fn_ptr(ws_add_listener),
            js_string!("addEventListener"),
            2,
        )
        .function(
            NativeFunction::from_fn_ptr(ws_remove_listener),
            js_string!("removeEventListener"),
            2,
        )
        .build();
    Ok(obj.into())
}

fn ws_get_ready_state(
    this: &JsValue,
    _args: &[JsValue],
    _context: &mut Context,
) -> JsResult<JsValue> {
    let rs = this
        .as_object()
        .and_then(|o| {
            o.downcast_ref::<WebSocketData>()
                .map(|d| d.ready_state.get())
        })
        .unwrap_or(WS_CLOSED);
    Ok(JsValue::from(rs))
}

fn ws_get_url(this: &JsValue, _args: &[JsValue], _context: &mut Context) -> JsResult<JsValue> {
    let url = this
        .as_object()
        .and_then(|o| o.downcast_ref::<WebSocketData>().map(|d| d.url.clone()))
        .unwrap_or_default();
    Ok(JsString::from(url).into())
}

fn ws_send(this: &JsValue, _args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let state = this
        .as_object()
        .and_then(|o| {
            o.downcast_ref::<WebSocketData>()
                .map(|d| d.ready_state.get())
        })
        .unwrap_or(WS_CLOSED);
    if state != WS_OPEN {
        return Err(make_dom_exception_error(
            context,
            "Failed to execute 'send' on 'WebSocket': Still in CONNECTING or CLOSED state",
            "InvalidStateError",
        ));
    }
    Ok(JsValue::undefined())
}

fn ws_close(this: &JsValue, _args: &[JsValue], _context: &mut Context) -> JsResult<JsValue> {
    if let Some(obj) = this.as_object()
        && let Some(data) = obj.downcast_ref::<WebSocketData>()
    {
        data.ready_state.set(WS_CLOSED);
    }
    Ok(JsValue::undefined())
}

fn ws_add_listener(this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let event_type = args
        .get_or_undefined(0)
        .to_string(context)?
        .to_std_string_escaped()
        .to_ascii_lowercase();
    let Some(cb) = args
        .get_or_undefined(1)
        .as_object()
        .filter(|o| o.is_callable())
    else {
        return Err(JsNativeError::typ()
            .with_message("addEventListener requires a callable")
            .into());
    };
    if let Some(obj) = this.as_object()
        && let Some(data) = obj.downcast_ref::<WebSocketData>()
    {
        let mut listeners = data
            .listeners
            .try_borrow_mut()
            .map_err(|_| JsNativeError::error().with_message("listener re-entrancy error"))?;
        if listeners.len() < MAX_LISTENERS {
            listeners.push(SimpleListener {
                event_type,
                callback: cb,
            });
        }
    }
    Ok(JsValue::undefined())
}

fn ws_remove_listener(
    this: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let event_type = args
        .get_or_undefined(0)
        .to_string(context)?
        .to_std_string_escaped()
        .to_ascii_lowercase();
    let Some(cb) = args.get_or_undefined(1).as_object() else {
        return Ok(JsValue::undefined());
    };
    if let Some(obj) = this.as_object()
        && let Some(data) = obj.downcast_ref::<WebSocketData>()
    {
        let mut listeners = data
            .listeners
            .try_borrow_mut()
            .map_err(|_| JsNativeError::error().with_message("listener re-entrancy error"))?;
        if let Some(pos) = listeners
            .iter()
            .position(|l| l.event_type == event_type && l.callback == cb)
        {
            listeners.remove(pos);
        }
    }
    Ok(JsValue::undefined())
}
