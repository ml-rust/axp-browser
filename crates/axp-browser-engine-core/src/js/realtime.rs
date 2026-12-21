//! Zero-network constructor surfaces for `EventSource` and `WebSocket`.

use std::any::Any;

use ecmar::heap::HeapObject;
use ecmar::{EcmaResult, Handle, HostData, JsValue, Vm};
use url::Url;

use crate::js::dom_bridge::{check_string_limit, with_bridge};
use crate::js::ecmar_rt::{
    arg, arg_str, define_accessor, define_method, define_readonly_prop, get_this_data,
    get_this_data_mut, install_host_data_object, js_null, js_num, js_str, js_undef, set_prop,
    throw_dom_exception, type_error,
};

const ES_CONNECTING: i32 = 0;
const ES_OPEN: i32 = 1;
const ES_CLOSED: i32 = 2;

const WS_CONNECTING: i32 = 0;
const WS_OPEN: i32 = 1;
const WS_CLOSING: i32 = 2;
const WS_CLOSED: i32 = 3;

const MAX_LISTENERS: usize = 64;

#[derive(Clone)]
struct SimpleListener {
    event_type: String,
    callback: JsValue,
}

struct EventSourceData {
    url: String,
    ready_state: i32,
    listeners: Vec<SimpleListener>,
}

impl HostData for EventSourceData {
    fn as_any(&self) -> &dyn Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }

    fn trace(&self, visitor: &mut dyn FnMut(JsValue)) {
        for listener in &self.listeners {
            visitor(listener.callback);
        }
    }
}

struct WebSocketData {
    url: String,
    ready_state: i32,
    listeners: Vec<SimpleListener>,
}

impl HostData for WebSocketData {
    fn as_any(&self) -> &dyn Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }

    fn trace(&self, visitor: &mut dyn FnMut(JsValue)) {
        for listener in &self.listeners {
            visitor(listener.callback);
        }
    }
}

/// Register `EventSource` and `WebSocket` constructors on `window_obj` and globals.
pub(crate) fn install_realtime_apis(vm: &mut Vm, window_obj: Handle) -> EcmaResult<()> {
    let es_ctor = vm.alloc_host_method(Box::new(event_source_ctor))?;
    if let Some(es_handle) = es_ctor.as_handle() {
        set_prop(vm, es_handle, "CONNECTING", js_num(ES_CONNECTING as f64))?;
        set_prop(vm, es_handle, "OPEN", js_num(ES_OPEN as f64))?;
        set_prop(vm, es_handle, "CLOSED", js_num(ES_CLOSED as f64))?;
    }
    set_prop(vm, window_obj, "EventSource", es_ctor)?;
    vm.set_global("EventSource", es_ctor);

    let ws_ctor = vm.alloc_host_method(Box::new(web_socket_ctor))?;
    if let Some(ws_handle) = ws_ctor.as_handle() {
        set_prop(vm, ws_handle, "CONNECTING", js_num(WS_CONNECTING as f64))?;
        set_prop(vm, ws_handle, "OPEN", js_num(WS_OPEN as f64))?;
        set_prop(vm, ws_handle, "CLOSING", js_num(WS_CLOSING as f64))?;
        set_prop(vm, ws_handle, "CLOSED", js_num(WS_CLOSED as f64))?;
    }
    set_prop(vm, window_obj, "WebSocket", ws_ctor)?;
    vm.set_global("WebSocket", ws_ctor);
    Ok(())
}

fn is_callable(vm: &Vm, val: JsValue) -> bool {
    val.as_handle().is_some_and(|handle| {
        matches!(
            vm.heap.get(handle),
            Some(HeapObject::Function(_) | HeapObject::NativeFn(_))
        )
    })
}

fn validate_url(
    vm: &mut Vm,
    raw: &str,
    allowed_schemes: &[&str],
    api_name: &str,
) -> EcmaResult<String> {
    let max_bytes = with_bridge(vm, |state| state.limits.max_string_bytes)?;
    check_string_limit(raw, max_bytes, api_name)?;
    let base_url = with_bridge(vm, |state| state.base_url.clone())?;
    let parsed = match Url::parse(raw).or_else(|_| {
        base_url
            .as_deref()
            .ok_or(url::ParseError::RelativeUrlWithoutBase)
            .and_then(Url::parse)
            .and_then(|base| base.join(raw))
    }) {
        Ok(p) => p,
        Err(_) => {
            return Err(throw_dom_exception(
                vm,
                "SyntaxError",
                &format!("Failed to construct '{api_name}': invalid URL '{raw}'"),
            ));
        }
    };
    if !allowed_schemes.contains(&parsed.scheme()) {
        return Err(throw_dom_exception(
            vm,
            "SyntaxError",
            &format!(
                "Failed to construct '{api_name}': unsupported scheme '{}'",
                parsed.scheme()
            ),
        ));
    }
    Ok(parsed.to_string())
}

fn event_source_ctor(vm: &mut Vm, _this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let raw_url = arg_str(vm, args, 0);
    let url = validate_url(vm, &raw_url, &["http", "https"], "EventSource")?;
    let data = EventSourceData {
        url,
        ready_state: ES_CONNECTING,
        listeners: Vec::new(),
    };
    let obj = install_host_data_object(vm, vm.object_proto(), data)?;
    define_readonly_prop(vm, obj, "CONNECTING", js_num(ES_CONNECTING as f64))?;
    define_readonly_prop(vm, obj, "OPEN", js_num(ES_OPEN as f64))?;
    define_readonly_prop(vm, obj, "CLOSED", js_num(ES_CLOSED as f64))?;
    define_accessor(
        vm,
        obj,
        "readyState",
        Some(Box::new(es_get_ready_state)),
        None,
    )?;
    define_accessor(vm, obj, "url", Some(Box::new(es_get_url)), None)?;
    set_prop(vm, obj, "onopen", js_null())?;
    set_prop(vm, obj, "onmessage", js_null())?;
    set_prop(vm, obj, "onerror", js_null())?;
    define_method(vm, obj, "close", Box::new(es_close))?;
    define_method(vm, obj, "addEventListener", Box::new(es_add_listener))?;
    define_method(vm, obj, "removeEventListener", Box::new(es_remove_listener))?;
    Ok(JsValue::from_handle(obj))
}

fn es_get_ready_state(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let rs = get_this_data::<EventSourceData>(vm, this).map_or(ES_CLOSED, |d| d.ready_state);
    Ok(js_num(rs as f64))
}

fn es_get_url(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let url = get_this_data::<EventSourceData>(vm, this)
        .map(|d| d.url.clone())
        .unwrap_or_default();
    js_str(vm, &url)
}

fn es_close(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    if let Some(data) = get_this_data_mut::<EventSourceData>(vm, this) {
        data.ready_state = ES_CLOSED;
    }
    Ok(js_undef())
}

fn es_add_listener(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let event_type = arg_str(vm, args, 0).to_ascii_lowercase();
    let cb = arg(args, 1);
    if !is_callable(vm, cb) {
        return Err(type_error("addEventListener requires a callable"));
    }
    if let Some(data) = get_this_data_mut::<EventSourceData>(vm, this)
        && data.listeners.len() < MAX_LISTENERS
    {
        data.listeners.push(SimpleListener {
            event_type,
            callback: cb,
        });
    }
    Ok(js_undef())
}

fn es_remove_listener(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let event_type = arg_str(vm, args, 0).to_ascii_lowercase();
    let cb = arg(args, 1);
    if let Some(data) = get_this_data_mut::<EventSourceData>(vm, this)
        && let Some(pos) = data
            .listeners
            .iter()
            .position(|l| l.event_type == event_type && l.callback == cb)
    {
        data.listeners.remove(pos);
    }
    Ok(js_undef())
}

fn web_socket_ctor(vm: &mut Vm, _this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let raw_url = arg_str(vm, args, 0);
    let url = validate_url(vm, &raw_url, &["ws", "wss"], "WebSocket")?;
    let data = WebSocketData {
        url,
        ready_state: WS_CONNECTING,
        listeners: Vec::new(),
    };
    let obj = install_host_data_object(vm, vm.object_proto(), data)?;
    define_readonly_prop(vm, obj, "CONNECTING", js_num(WS_CONNECTING as f64))?;
    define_readonly_prop(vm, obj, "OPEN", js_num(WS_OPEN as f64))?;
    define_readonly_prop(vm, obj, "CLOSING", js_num(WS_CLOSING as f64))?;
    define_readonly_prop(vm, obj, "CLOSED", js_num(WS_CLOSED as f64))?;
    define_accessor(
        vm,
        obj,
        "readyState",
        Some(Box::new(ws_get_ready_state)),
        None,
    )?;
    define_accessor(vm, obj, "url", Some(Box::new(ws_get_url)), None)?;
    set_prop(vm, obj, "onopen", js_null())?;
    set_prop(vm, obj, "onmessage", js_null())?;
    set_prop(vm, obj, "onerror", js_null())?;
    set_prop(vm, obj, "onclose", js_null())?;
    define_method(vm, obj, "send", Box::new(ws_send))?;
    define_method(vm, obj, "close", Box::new(ws_close))?;
    define_method(vm, obj, "addEventListener", Box::new(ws_add_listener))?;
    define_method(vm, obj, "removeEventListener", Box::new(ws_remove_listener))?;
    Ok(JsValue::from_handle(obj))
}

fn ws_get_ready_state(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let rs = get_this_data::<WebSocketData>(vm, this).map_or(WS_CLOSED, |d| d.ready_state);
    Ok(js_num(rs as f64))
}

fn ws_get_url(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let url = get_this_data::<WebSocketData>(vm, this)
        .map(|d| d.url.clone())
        .unwrap_or_default();
    js_str(vm, &url)
}

fn ws_send(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let state = get_this_data::<WebSocketData>(vm, this).map_or(WS_CLOSED, |d| d.ready_state);
    if state != WS_OPEN {
        return Err(throw_dom_exception(
            vm,
            "InvalidStateError",
            "Failed to execute 'send' on 'WebSocket': Still in CONNECTING or CLOSED state",
        ));
    }
    Ok(js_undef())
}

fn ws_close(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    if let Some(data) = get_this_data_mut::<WebSocketData>(vm, this) {
        data.ready_state = WS_CLOSED;
    }
    Ok(js_undef())
}

fn ws_add_listener(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let event_type = arg_str(vm, args, 0).to_ascii_lowercase();
    let cb = arg(args, 1);
    if !is_callable(vm, cb) {
        return Err(type_error("addEventListener requires a callable"));
    }
    if let Some(data) = get_this_data_mut::<WebSocketData>(vm, this)
        && data.listeners.len() < MAX_LISTENERS
    {
        data.listeners.push(SimpleListener {
            event_type,
            callback: cb,
        });
    }
    Ok(js_undef())
}

fn ws_remove_listener(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let event_type = arg_str(vm, args, 0).to_ascii_lowercase();
    let cb = arg(args, 1);
    if let Some(data) = get_this_data_mut::<WebSocketData>(vm, this)
        && let Some(pos) = data
            .listeners
            .iter()
            .position(|l| l.event_type == event_type && l.callback == cb)
    {
        data.listeners.remove(pos);
    }
    Ok(js_undef())
}
