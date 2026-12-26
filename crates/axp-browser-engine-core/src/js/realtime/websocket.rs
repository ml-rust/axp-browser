//! `WebSocket` constructor, accessors, framing validation, and event delivery.

use std::any::Any;

use ecmar::{EcmaResult, Handle, HostData, JsValue, Vm};

use crate::js::ecmar_rt::{
    arg, arg_str, define_accessor, define_method, define_readonly_prop, get_this_data,
    get_this_data_mut, install_host_data_object, js_bool, js_null, js_num, js_str, js_undef,
    range_error, set_prop, throw_dom_exception,
};
use crate::js::fetch_response::{alloc_array_buffer, alloc_uint8_array};
use crate::js::iframe_lifecycle::active_doc_id;
use crate::js::web_apis::{TimerEntry, push_host_timer};

use super::queue::{
    MAX_REALTIME_SESSIONS, RealtimeCommand, SimpleListener, attach_event_target_methods,
    deliver_error, fire_event, lookup_handle, make_basic_event, make_message_event, origin_of,
    queue_mut, remove_handle, validate_url,
};

pub(super) const WS_CONNECTING: i32 = 0;
pub(super) const WS_OPEN: i32 = 1;
pub(super) const WS_CLOSING: i32 = 2;
pub(super) const WS_CLOSED: i32 = 3;

const MAX_WS_PAYLOAD_BYTES: usize = 16 * 1024 * 1024;
const MAX_WS_CLOSE_REASON_BYTES: usize = 123;

pub(super) struct WebSocketData {
    id: u64,
    pub(super) doc_id: Option<u32>,
    url: String,
    protocol: String,
    extensions: String,
    binary_type: String,
    buffered_amount: usize,
    ready_state: i32,
    pub(super) listeners: Vec<SimpleListener>,
}

impl HostData for WebSocketData {
    fn as_any(&self) -> &dyn Any {
        self
    }
    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }
    fn trace(&self, visitor: &mut dyn FnMut(JsValue)) {
        for l in &self.listeners {
            visitor(l.callback);
        }
    }
}

pub(super) fn deliver_ws_opened(vm: &mut Vm, id: u64, protocol: String) -> EcmaResult<()> {
    let Some(h) = lookup_handle(vm, id, true) else {
        return Ok(());
    };
    let listeners = {
        let Some(d) = vm.host_data_mut::<WebSocketData>(h) else {
            return Ok(());
        };
        d.ready_state = WS_OPEN;
        d.protocol = protocol;
        d.listeners.clone()
    };
    let ev = make_basic_event(vm, "open", h)?;
    fire_event(vm, h, "open", ev, &listeners)
}

pub(super) fn deliver_ws_text(vm: &mut Vm, id: u64, payload: String) -> EcmaResult<()> {
    let Some(h) = lookup_handle(vm, id, true) else {
        return Ok(());
    };
    let (origin, listeners) = {
        let Some(d) = vm.host_data::<WebSocketData>(h) else {
            return Ok(());
        };
        (origin_of(&d.url), d.listeners.clone())
    };
    let data_val = js_str(vm, &payload)?;
    let ev = make_message_event(vm, "message", data_val, &origin, None, h)?;
    fire_event(vm, h, "message", ev, &listeners)
}

pub(super) fn deliver_ws_binary(vm: &mut Vm, id: u64, payload: Vec<u8>) -> EcmaResult<()> {
    let Some(h) = lookup_handle(vm, id, true) else {
        return Ok(());
    };
    let (origin, binary_type, listeners) = {
        let Some(d) = vm.host_data::<WebSocketData>(h) else {
            return Ok(());
        };
        (
            origin_of(&d.url),
            d.binary_type.clone(),
            d.listeners.clone(),
        )
    };
    let data_val = if binary_type == "arraybuffer" {
        JsValue::from_handle(alloc_array_buffer(vm, payload)?)
    } else {
        JsValue::from_handle(alloc_uint8_array(vm, payload)?)
    };
    let ev = make_message_event(vm, "message", data_val, &origin, None, h)?;
    fire_event(vm, h, "message", ev, &listeners)
}

pub(super) fn deliver_ws_closed(
    vm: &mut Vm,
    id: u64,
    code: u16,
    reason: String,
    was_clean: bool,
) -> EcmaResult<()> {
    let Some(h) = lookup_handle(vm, id, true) else {
        return Ok(());
    };
    let listeners = {
        let Some(d) = vm.host_data_mut::<WebSocketData>(h) else {
            return Ok(());
        };
        d.ready_state = WS_CLOSED;
        d.buffered_amount = 0;
        d.listeners.clone()
    };
    remove_handle(vm, id, true);
    let ev = make_basic_event(vm, "close", h)?;
    set_prop(vm, ev, "code", js_num(f64::from(code)))?;
    let reason_val = js_str(vm, &reason)?;
    set_prop(vm, ev, "reason", reason_val)?;
    set_prop(vm, ev, "wasClean", js_bool(was_clean))?;
    fire_event(vm, h, "close", ev, &listeners)
}

fn parse_protocols(vm: &mut Vm, val: JsValue) -> EcmaResult<Vec<String>> {
    if val.is_nullish() {
        return Ok(Vec::new());
    }
    let items = if let Some(h) = val.as_handle()
        && let Some(elems) = vm.heap.array(h)
    {
        elems.iter().map(|v| vm.format_value(*v)).collect()
    } else {
        vec![vm.format_value(val)]
    };
    let mut seen = Vec::with_capacity(items.len());
    for proto in items {
        if proto.is_empty() || seen.contains(&proto) {
            return Err(throw_dom_exception(
                vm,
                "SyntaxError",
                "Failed to construct 'WebSocket': invalid or duplicate subprotocol",
            ));
        }
        seen.push(proto);
    }
    Ok(seen)
}

fn extract_binary_payload(vm: &Vm, val: JsValue) -> Option<Vec<u8>> {
    let h = val.as_handle()?;
    match vm.heap.cell(h) {
        Some(ecmar::heap::CellRef::ArrayBuffer(ab)) => Some(ab.data.clone()),
        Some(ecmar::heap::CellRef::TypedArray(ta)) => {
            let len = ta.length.saturating_mul(ta.kind.byte_width());
            let end = ta.byte_offset.checked_add(len)?;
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

pub(super) fn web_socket_ctor(
    vm: &mut Vm,
    _this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    let url = validate_url(vm, &arg_str(vm, args, 0), &["ws", "wss"], "WebSocket")?;
    let protocols = parse_protocols(vm, arg(args, 1))?;
    let id = {
        let q = queue_mut(vm)?;
        if q.ws_handles.len() >= MAX_REALTIME_SESSIONS {
            return Err(throw_dom_exception(
                vm,
                "InvalidStateError",
                "Failed to construct 'WebSocket': session limit reached",
            ));
        }
        q.alloc_id()
    };
    let doc_id = active_doc_id(vm);
    let data = WebSocketData {
        id,
        doc_id,
        url: url.clone(),
        protocol: String::new(),
        extensions: String::new(),
        binary_type: "blob".to_owned(),
        buffered_amount: 0,
        ready_state: WS_CONNECTING,
        listeners: Vec::new(),
    };
    let obj = install_host_data_object(vm, vm.object_proto(), data)?;
    define_readonly_prop(vm, obj, "CONNECTING", js_num(WS_CONNECTING as f64))?;
    define_readonly_prop(vm, obj, "OPEN", js_num(WS_OPEN as f64))?;
    define_readonly_prop(vm, obj, "CLOSING", js_num(WS_CLOSING as f64))?;
    define_readonly_prop(vm, obj, "CLOSED", js_num(WS_CLOSED as f64))?;
    attach_ws_accessors(vm, obj)?;
    for prop in ["onopen", "onmessage", "onerror", "onclose"] {
        set_prop(vm, obj, prop, js_null())?;
    }
    define_method(vm, obj, "send", Box::new(ws_send))?;
    define_method(vm, obj, "close", Box::new(ws_close))?;
    attach_event_target_methods(vm, obj, true)?;
    let q = queue_mut(vm)?;
    q.ws_handles.insert(id, obj);
    q.push_command(RealtimeCommand::WsOpen { id, url, protocols })?;
    if let Ok((timer_id, max_timers)) = crate::js::dom_bridge::with_bridge(vm, |state| {
        let next = state.next_timer_id;
        state.next_timer_id = state.next_timer_id.saturating_add(1);
        (next, state.limits.max_timers)
    }) {
        struct WsFallbackData(u64);
        impl HostData for WsFallbackData {
            fn as_any(&self) -> &dyn Any {
                self
            }
            fn as_any_mut(&mut self) -> &mut dyn Any {
                self
            }
        }
        fn run_ws_fallback(
            vm: &mut Vm,
            callee: Handle,
            _this: JsValue,
            _args: &[JsValue],
        ) -> EcmaResult<JsValue> {
            let Some(id) = vm.host_data::<WsFallbackData>(callee).map(|d| d.0) else {
                return Ok(js_undef());
            };
            let still_connecting = lookup_handle(vm, id, true)
                .and_then(|h| vm.host_data::<WebSocketData>(h))
                .is_some_and(|d| d.ready_state == WS_CONNECTING);
            if still_connecting {
                let _ = deliver_error(vm, id, true, "WebSocket connection failed".to_owned());
                let _ = deliver_ws_closed(vm, id, 1006, String::new(), false);
            }
            Ok(js_undef())
        }
        let cb =
            vm.alloc_host_fn_with_data(run_ws_fallback, Box::new(WsFallbackData(id)), "", 0)?;
        let _ = push_host_timer(
            vm,
            TimerEntry {
                id: timer_id,
                delay_ms: 50,
                interval_ms: None,
                nesting_level: 0,
                doc_id,
                callback: cb,
            },
            max_timers,
        );
    }
    Ok(JsValue::from_handle(obj))
}

fn attach_ws_accessors(vm: &mut Vm, obj: Handle) -> EcmaResult<()> {
    define_accessor(
        vm,
        obj,
        "readyState",
        Some(Box::new(|vm, this, _| {
            Ok(js_num(
                get_this_data::<WebSocketData>(vm, this).map_or(WS_CLOSED, |d| d.ready_state)
                    as f64,
            ))
        })),
        None,
    )?;
    define_accessor(
        vm,
        obj,
        "url",
        Some(Box::new(|vm, this, _| {
            let u = get_this_data::<WebSocketData>(vm, this)
                .map(|d| d.url.clone())
                .unwrap_or_default();
            js_str(vm, &u)
        })),
        None,
    )?;
    define_accessor(
        vm,
        obj,
        "protocol",
        Some(Box::new(|vm, this, _| {
            let p = get_this_data::<WebSocketData>(vm, this)
                .map(|d| d.protocol.clone())
                .unwrap_or_default();
            js_str(vm, &p)
        })),
        None,
    )?;
    define_accessor(
        vm,
        obj,
        "extensions",
        Some(Box::new(|vm, this, _| {
            let e = get_this_data::<WebSocketData>(vm, this)
                .map(|d| d.extensions.clone())
                .unwrap_or_default();
            js_str(vm, &e)
        })),
        None,
    )?;
    define_accessor(
        vm,
        obj,
        "bufferedAmount",
        Some(Box::new(|vm, this, _| {
            Ok(js_num(
                get_this_data::<WebSocketData>(vm, this).map_or(0, |d| d.buffered_amount) as f64,
            ))
        })),
        None,
    )?;
    define_accessor(
        vm,
        obj,
        "binaryType",
        Some(Box::new(|vm, this, _| {
            let k = get_this_data::<WebSocketData>(vm, this)
                .map(|d| d.binary_type.clone())
                .unwrap_or_else(|| "blob".to_owned());
            js_str(vm, &k)
        })),
        Some(Box::new(|vm, this, args| {
            let k = arg_str(vm, args, 0);
            if (k == "blob" || k == "arraybuffer")
                && let Some(d) = get_this_data_mut::<WebSocketData>(vm, this)
            {
                d.binary_type = k;
            }
            Ok(js_undef())
        })),
    )
}

fn ws_send(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let (id, state) =
        get_this_data::<WebSocketData>(vm, this).map_or((0, WS_CLOSED), |d| (d.id, d.ready_state));
    if state != WS_OPEN {
        return Err(throw_dom_exception(
            vm,
            "InvalidStateError",
            "Failed to execute 'send' on 'WebSocket': Still in CONNECTING or CLOSED state",
        ));
    }
    let val = arg(args, 0);
    let (cmd, len) = if let Some(bytes) = extract_binary_payload(vm, val) {
        if bytes.len() > MAX_WS_PAYLOAD_BYTES {
            return Err(range_error("WebSocket binary payload exceeds size limit"));
        }
        let len = bytes.len();
        (RealtimeCommand::WsSendBinary { id, data: bytes }, len)
    } else {
        let text = vm.format_value(val);
        if text.len() > MAX_WS_PAYLOAD_BYTES {
            return Err(range_error("WebSocket text payload exceeds size limit"));
        }
        let len = text.len();
        (RealtimeCommand::WsSendText { id, data: text }, len)
    };
    if let Some(d) = get_this_data_mut::<WebSocketData>(vm, this) {
        d.buffered_amount = d.buffered_amount.saturating_add(len);
    }
    queue_mut(vm)?.push_command(cmd)?;
    Ok(js_undef())
}

fn ws_close(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let code = if arg(args, 0).is_undefined() {
        1000u16
    } else {
        let raw = vm.to_number(arg(args, 0));
        if !raw.is_finite() || raw < 0.0 || raw > f64::from(u16::MAX) {
            return Err(throw_dom_exception(
                vm,
                "InvalidAccessError",
                "Failed to execute 'close' on 'WebSocket': invalid close code",
            ));
        }
        let c = raw as u16;
        if c != 1000 && !(3000..=4999).contains(&c) {
            return Err(throw_dom_exception(
                vm,
                "InvalidAccessError",
                "Failed to execute 'close' on 'WebSocket': close code must be 1000 or 3000-4999",
            ));
        }
        c
    };
    let reason = if arg(args, 1).is_undefined() {
        String::new()
    } else {
        arg_str(vm, args, 1)
    };
    if reason.len() > MAX_WS_CLOSE_REASON_BYTES {
        return Err(throw_dom_exception(
            vm,
            "SyntaxError",
            "Failed to execute 'close' on 'WebSocket': close reason exceeds 123 bytes",
        ));
    }
    let id = {
        let Some(d) = get_this_data_mut::<WebSocketData>(vm, this) else {
            return Ok(js_undef());
        };
        if d.ready_state == WS_CLOSED {
            return Ok(js_undef());
        }
        d.ready_state = WS_CLOSED;
        d.buffered_amount = 0;
        d.id
    };
    remove_handle(vm, id, true);
    queue_mut(vm)?.push_command(RealtimeCommand::WsClose { id, code, reason })?;
    Ok(js_undef())
}
