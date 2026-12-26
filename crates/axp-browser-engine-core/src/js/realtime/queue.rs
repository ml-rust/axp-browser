//! Bounded command/event queue and shared event helpers for `EventSource` and `WebSocket`.

use std::any::Any;
use std::collections::{HashMap, VecDeque};

use ecmar::{EcmaResult, Handle, HostData, JsValue, Vm};
use url::Url;

use crate::js::dom_bridge::{check_string_limit, with_bridge};
use crate::js::ecmar_rt::{
    alloc_object, arg, arg_str, define_method_with_data, get_this_data, get_this_data_mut,
    get_vm_data, js_bool, js_num, js_str, js_undef, pin_internal_gc_root, range_error, set_prop,
    set_vm_data, throw_dom_exception, type_error,
};
use crate::js::iframe_lifecycle::call_in_doc;

use super::event_source::{
    ES_CLOSED, ES_CONNECTING, ES_OPEN, EventSourceData, deliver_sse_event, deliver_sse_opened,
    event_source_ctor,
};
use super::websocket::{
    WS_CLOSED, WS_CLOSING, WS_CONNECTING, WS_OPEN, WebSocketData, deliver_ws_binary,
    deliver_ws_closed, deliver_ws_opened, deliver_ws_text, web_socket_ctor,
};

pub(super) const MAX_LISTENERS: usize = 64;
pub(super) const MAX_REALTIME_SESSIONS: usize = 64;
const MAX_REALTIME_COMMANDS: usize = 1024;
const DEFAULT_MAX_URL_BYTES: usize = 64 * 1024;

/// Outbound command emitted by JS `WebSocket` or `EventSource` operations.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum RealtimeCommand {
    WsOpen {
        id: u64,
        url: String,
        protocols: Vec<String>,
    },
    WsSendText {
        id: u64,
        data: String,
    },
    WsSendBinary {
        id: u64,
        data: Vec<u8>,
    },
    WsClose {
        id: u64,
        code: u16,
        reason: String,
    },
    SseOpen {
        id: u64,
        url: String,
        with_credentials: bool,
    },
    SseClose {
        id: u64,
    },
}

/// Inbound transport event delivered from the host into the VM.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum RealtimeEvent {
    WsOpened {
        id: u64,
        protocol: String,
    },
    WsMessageText {
        id: u64,
        data: String,
    },
    WsMessageBinary {
        id: u64,
        data: Vec<u8>,
    },
    WsClosed {
        id: u64,
        code: u16,
        reason: String,
        was_clean: bool,
    },
    WsError {
        id: u64,
        message: String,
    },
    #[allow(dead_code)]
    SseOpened {
        id: u64,
    },
    #[allow(dead_code)]
    SseEvent {
        id: u64,
        event_type: String,
        data: String,
        last_event_id: Option<String>,
    },
    #[allow(dead_code)]
    SseError {
        id: u64,
        message: String,
    },
}

#[derive(Debug, Clone, Copy)]
struct RealtimeQueueRoot(Handle);

pub(super) struct RealtimeQueue {
    next_id: u64,
    commands: VecDeque<RealtimeCommand>,
    pub(super) ws_handles: HashMap<u64, Handle>,
    pub(super) sse_handles: HashMap<u64, Handle>,
}

impl RealtimeQueue {
    fn new() -> Self {
        Self {
            next_id: 1,
            commands: VecDeque::new(),
            ws_handles: HashMap::new(),
            sse_handles: HashMap::new(),
        }
    }

    pub(super) fn alloc_id(&mut self) -> u64 {
        let id = self.next_id;
        self.next_id = self.next_id.saturating_add(1);
        id
    }

    pub(super) fn push_command(&mut self, cmd: RealtimeCommand) -> EcmaResult<()> {
        if self.commands.len() >= MAX_REALTIME_COMMANDS {
            return Err(range_error("realtime command queue capacity exceeded"));
        }
        self.commands.push_back(cmd);
        Ok(())
    }
}

impl HostData for RealtimeQueue {
    fn as_any(&self) -> &dyn Any {
        self
    }
    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }
    fn trace(&self, visitor: &mut dyn FnMut(JsValue)) {
        for &h in self.ws_handles.values().chain(self.sse_handles.values()) {
            visitor(JsValue::from_handle(h));
        }
    }
}

#[derive(Clone)]
pub(super) struct SimpleListener {
    pub(super) event_type: String,
    pub(super) callback: JsValue,
}

fn ensure_realtime_queue(vm: &mut Vm) -> EcmaResult<Handle> {
    if let Some(root) = get_vm_data::<RealtimeQueueRoot>(vm) {
        return Ok(root.0);
    }
    let holder = vm.heap.alloc_object(None)?;
    vm.set_host_data(holder, Box::new(RealtimeQueue::new()))?;
    pin_internal_gc_root(vm, holder);
    set_vm_data(vm, RealtimeQueueRoot(holder));
    Ok(holder)
}

pub(super) fn queue_mut(vm: &mut Vm) -> EcmaResult<&mut RealtimeQueue> {
    let root = ensure_realtime_queue(vm)?;
    vm.host_data_mut::<RealtimeQueue>(root)
        .ok_or_else(|| type_error("realtime queue not initialized"))
}

pub(super) fn lookup_handle(vm: &Vm, id: u64, is_ws: bool) -> Option<Handle> {
    let root = get_vm_data::<RealtimeQueueRoot>(vm)?;
    let queue = vm.host_data::<RealtimeQueue>(root.0)?;
    if is_ws {
        queue.ws_handles.get(&id).copied()
    } else {
        queue.sse_handles.get(&id).copied()
    }
}

pub(super) fn remove_handle(vm: &mut Vm, id: u64, is_ws: bool) {
    if let Some(root) = get_vm_data::<RealtimeQueueRoot>(vm).copied()
        && let Some(queue) = vm.host_data_mut::<RealtimeQueue>(root.0)
    {
        if is_ws {
            queue.ws_handles.remove(&id);
        } else {
            queue.sse_handles.remove(&id);
        }
    }
}

/// Drain all queued outbound `WebSocket` and `EventSource` commands.
pub(crate) fn take_realtime_commands(vm: &mut Vm) -> Vec<RealtimeCommand> {
    let Some(root) = get_vm_data::<RealtimeQueueRoot>(vm).copied() else {
        return Vec::new();
    };
    vm.host_data_mut::<RealtimeQueue>(root.0)
        .map(|q| q.commands.drain(..).collect())
        .unwrap_or_default()
}

/// Convert an internal [`RealtimeCommand`] to its IPC wire representation, if host-bound.
pub(crate) fn realtime_command_to_wire(
    cmd: RealtimeCommand,
) -> Option<axp_browser_ipc::WireRealtimeCommand> {
    match cmd {
        RealtimeCommand::WsOpen { id, url, protocols } => {
            Some(axp_browser_ipc::WireRealtimeCommand::WsOpen {
                ws_id: id,
                url,
                protocols,
            })
        }
        RealtimeCommand::WsSendText { id, data } => {
            Some(axp_browser_ipc::WireRealtimeCommand::WsSendText {
                ws_id: id,
                text: data,
            })
        }
        RealtimeCommand::WsSendBinary { id, data } => {
            Some(axp_browser_ipc::WireRealtimeCommand::WsSendBinary { ws_id: id, data })
        }
        RealtimeCommand::WsClose { id, code, reason } => {
            Some(axp_browser_ipc::WireRealtimeCommand::WsClose {
                ws_id: id,
                code: (code != 0).then_some(code),
                reason,
            })
        }
        RealtimeCommand::SseOpen { .. } | RealtimeCommand::SseClose { .. } => None,
    }
}

/// Convert an inbound IPC [`axp_browser_ipc::WireRealtimeEvent`] into a VM [`RealtimeEvent`].
pub(crate) fn wire_to_realtime_event(event: axp_browser_ipc::WireRealtimeEvent) -> RealtimeEvent {
    match event {
        axp_browser_ipc::WireRealtimeEvent::WsOpened { ws_id, protocol } => {
            RealtimeEvent::WsOpened {
                id: ws_id,
                protocol,
            }
        }
        axp_browser_ipc::WireRealtimeEvent::WsMessageText { ws_id, text } => {
            RealtimeEvent::WsMessageText {
                id: ws_id,
                data: text,
            }
        }
        axp_browser_ipc::WireRealtimeEvent::WsMessageBinary { ws_id, data } => {
            RealtimeEvent::WsMessageBinary { id: ws_id, data }
        }
        axp_browser_ipc::WireRealtimeEvent::WsClosed {
            ws_id,
            code,
            reason,
            was_clean,
        } => RealtimeEvent::WsClosed {
            id: ws_id,
            code,
            reason,
            was_clean,
        },
        axp_browser_ipc::WireRealtimeEvent::WsError { ws_id, message } => {
            RealtimeEvent::WsError { id: ws_id, message }
        }
    }
}

/// Deliver host transport events to live `WebSocket` and `EventSource` instances.
pub(crate) fn deliver_realtime_events(vm: &mut Vm, events: Vec<RealtimeEvent>) -> EcmaResult<()> {
    for event in events {
        match event {
            RealtimeEvent::WsOpened { id, protocol } => deliver_ws_opened(vm, id, protocol)?,
            RealtimeEvent::WsMessageText { id, data } => deliver_ws_text(vm, id, data)?,
            RealtimeEvent::WsMessageBinary { id, data } => deliver_ws_binary(vm, id, data)?,
            RealtimeEvent::WsClosed {
                id,
                code,
                reason,
                was_clean,
            } => deliver_ws_closed(vm, id, code, reason, was_clean)?,
            RealtimeEvent::WsError { id, message } => deliver_error(vm, id, true, message)?,
            RealtimeEvent::SseOpened { id } => deliver_sse_opened(vm, id)?,
            RealtimeEvent::SseEvent {
                id,
                event_type,
                data,
                last_event_id,
            } => deliver_sse_event(vm, id, event_type, data, last_event_id)?,
            RealtimeEvent::SseError { id, message } => deliver_error(vm, id, false, message)?,
        }
        let _ = vm.drain_microtasks();
    }
    Ok(())
}

/// Register `EventSource` and `WebSocket` constructors on `window_obj` and globals.
pub(crate) fn install_realtime_apis(vm: &mut Vm, window_obj: Handle) -> EcmaResult<()> {
    let _ = ensure_realtime_queue(vm)?;
    let (es_h, es_proto) = vm.create_constructor(Box::new(event_source_ctor))?;
    crate::js::ecmar_rt::define_to_string_tag(vm, es_proto, "EventSource")?;
    let es_ctor = JsValue::from_handle(es_h);
    set_prop(vm, es_h, "CONNECTING", js_num(ES_CONNECTING as f64))?;
    set_prop(vm, es_h, "OPEN", js_num(ES_OPEN as f64))?;
    set_prop(vm, es_h, "CLOSED", js_num(ES_CLOSED as f64))?;
    set_prop(vm, window_obj, "EventSource", es_ctor)?;
    vm.set_global("EventSource", es_ctor);

    let (ws_h, ws_proto) = vm.create_constructor(Box::new(web_socket_ctor))?;
    crate::js::ecmar_rt::define_to_string_tag(vm, ws_proto, "WebSocket")?;
    let ws_ctor = JsValue::from_handle(ws_h);
    set_prop(vm, ws_h, "CONNECTING", js_num(WS_CONNECTING as f64))?;
    set_prop(vm, ws_h, "OPEN", js_num(WS_OPEN as f64))?;
    set_prop(vm, ws_h, "CLOSING", js_num(WS_CLOSING as f64))?;
    set_prop(vm, ws_h, "CLOSED", js_num(WS_CLOSED as f64))?;
    set_prop(vm, window_obj, "WebSocket", ws_ctor)?;
    vm.set_global("WebSocket", ws_ctor);
    Ok(())
}

pub(super) fn origin_of(url: &str) -> String {
    Url::parse(url)
        .map(|u| u.origin().ascii_serialization())
        .unwrap_or_default()
}

pub(super) fn deliver_error(vm: &mut Vm, id: u64, is_ws: bool, message: String) -> EcmaResult<()> {
    let Some(h) = lookup_handle(vm, id, is_ws) else {
        return Ok(());
    };
    let listeners = if is_ws {
        vm.host_data::<WebSocketData>(h)
            .map(|d| d.listeners.clone())
    } else {
        vm.host_data::<EventSourceData>(h)
            .map(|d| d.listeners.clone())
    };
    let Some(listeners) = listeners else {
        return Ok(());
    };
    let ev = make_basic_event(vm, "error", h)?;
    let msg_val = js_str(vm, &message)?;
    set_prop(vm, ev, "message", msg_val)?;
    fire_event(vm, h, "error", ev, &listeners)
}

pub(super) fn make_basic_event(
    vm: &mut Vm,
    event_type: &str,
    target: Handle,
) -> EcmaResult<Handle> {
    let ev = alloc_object(vm)?;
    let t = js_str(vm, event_type)?;
    set_prop(vm, ev, "type", t)?;
    set_prop(vm, ev, "target", JsValue::from_handle(target))?;
    Ok(ev)
}

pub(super) fn make_message_event(
    vm: &mut Vm,
    event_type: &str,
    data: JsValue,
    origin: &str,
    last_event_id: Option<&str>,
    target: Handle,
) -> EcmaResult<Handle> {
    let ev = make_basic_event(vm, event_type, target)?;
    set_prop(vm, ev, "data", data)?;
    let origin_val = js_str(vm, origin)?;
    set_prop(vm, ev, "origin", origin_val)?;
    if let Some(last_id) = last_event_id {
        let id_val = js_str(vm, last_id)?;
        set_prop(vm, ev, "lastEventId", id_val)?;
    }
    Ok(ev)
}

pub(super) fn fire_event(
    vm: &mut Vm,
    target: Handle,
    event_type: &str,
    event_obj: Handle,
    listeners: &[SimpleListener],
) -> EcmaResult<()> {
    let doc_id = vm
        .host_data::<WebSocketData>(target)
        .map(|d| d.doc_id)
        .or_else(|| vm.host_data::<EventSourceData>(target).map(|d| d.doc_id))
        .flatten();
    let ev_val = JsValue::from_handle(event_obj);
    let target_val = JsValue::from_handle(target);
    let prop_name = format!("on{event_type}");
    if let Ok(handler) = vm.get_property(target_val, &prop_name)
        && is_callable(vm, handler)
    {
        let _ = call_in_doc(vm, doc_id, handler, target_val, &[ev_val])?;
    }
    for l in listeners {
        if l.event_type == event_type && is_callable(vm, l.callback) {
            let _ = call_in_doc(vm, doc_id, l.callback, target_val, &[ev_val])?;
        }
    }
    Ok(())
}

fn is_callable(vm: &Vm, val: JsValue) -> bool {
    val.as_handle().is_some_and(|h| {
        matches!(
            vm.heap.cell(h),
            Some(ecmar::heap::CellRef::Function(_) | ecmar::heap::CellRef::NativeFn(_))
        )
    })
}

pub(super) fn validate_url(
    vm: &mut Vm,
    raw: &str,
    allowed_schemes: &[&str],
    api_name: &str,
) -> EcmaResult<String> {
    let (max_bytes, base_url) = with_bridge(vm, |state| {
        (state.limits.max_string_bytes, state.base_url.clone())
    })
    .unwrap_or((DEFAULT_MAX_URL_BYTES, None));
    check_string_limit(raw, max_bytes, api_name)?;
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

fn push_listener(
    vm: &mut Vm,
    target: JsValue,
    args: &[JsValue],
    is_ws: bool,
) -> EcmaResult<JsValue> {
    let event_type = arg_str(vm, args, 0).to_ascii_lowercase();
    let cb = arg(args, 1);
    if !is_callable(vm, cb) {
        return Err(type_error("addEventListener requires a callable"));
    }
    let list = if is_ws {
        get_this_data_mut::<WebSocketData>(vm, target).map(|d| &mut d.listeners)
    } else {
        get_this_data_mut::<EventSourceData>(vm, target).map(|d| &mut d.listeners)
    };
    if let Some(listeners) = list
        && listeners.len() < MAX_LISTENERS
    {
        listeners.push(SimpleListener {
            event_type,
            callback: cb,
        });
    }
    Ok(js_undef())
}

fn drop_listener(
    vm: &mut Vm,
    target: JsValue,
    args: &[JsValue],
    is_ws: bool,
) -> EcmaResult<JsValue> {
    let event_type = arg_str(vm, args, 0).to_ascii_lowercase();
    let cb = arg(args, 1);
    let list = if is_ws {
        get_this_data_mut::<WebSocketData>(vm, target).map(|d| &mut d.listeners)
    } else {
        get_this_data_mut::<EventSourceData>(vm, target).map(|d| &mut d.listeners)
    };
    if let Some(listeners) = list
        && let Some(pos) = listeners
            .iter()
            .position(|l| l.event_type == event_type && l.callback == cb)
    {
        listeners.remove(pos);
    }
    Ok(js_undef())
}

fn dispatch_simple_event(
    vm: &mut Vm,
    this: JsValue,
    args: &[JsValue],
    is_ws: bool,
) -> EcmaResult<JsValue> {
    let (Some(target), Some(ev)) = (this.as_handle(), arg(args, 0).as_handle()) else {
        return Ok(js_bool(false));
    };
    let event_type = vm
        .get_property(JsValue::from_handle(ev), "type")
        .map(|v| vm.format_value(v).to_ascii_lowercase())
        .unwrap_or_default();
    let listeners = if is_ws {
        get_this_data::<WebSocketData>(vm, this).map(|d| d.listeners.clone())
    } else {
        get_this_data::<EventSourceData>(vm, this).map(|d| d.listeners.clone())
    }
    .unwrap_or_default();
    fire_event(vm, target, &event_type, ev, &listeners)?;
    Ok(js_bool(true))
}

pub(super) fn attach_event_target_methods(vm: &mut Vm, obj: Handle, is_ws: bool) -> EcmaResult<()> {
    struct RealtimeKind(bool);
    impl HostData for RealtimeKind {
        fn as_any(&self) -> &dyn Any {
            self
        }
        fn as_any_mut(&mut self) -> &mut dyn Any {
            self
        }
    }
    fn run_push_listener(
        vm: &mut Vm,
        callee: Handle,
        this: JsValue,
        args: &[JsValue],
    ) -> EcmaResult<JsValue> {
        let is_ws = vm.host_data::<RealtimeKind>(callee).is_some_and(|k| k.0);
        push_listener(vm, this, args, is_ws)
    }
    fn run_drop_listener(
        vm: &mut Vm,
        callee: Handle,
        this: JsValue,
        args: &[JsValue],
    ) -> EcmaResult<JsValue> {
        let is_ws = vm.host_data::<RealtimeKind>(callee).is_some_and(|k| k.0);
        drop_listener(vm, this, args, is_ws)
    }
    fn run_dispatch_simple_event(
        vm: &mut Vm,
        callee: Handle,
        this: JsValue,
        args: &[JsValue],
    ) -> EcmaResult<JsValue> {
        let is_ws = vm.host_data::<RealtimeKind>(callee).is_some_and(|k| k.0);
        dispatch_simple_event(vm, this, args, is_ws)
    }
    define_method_with_data(
        vm,
        obj,
        "addEventListener",
        run_push_listener,
        Box::new(RealtimeKind(is_ws)),
        2,
    )?;
    define_method_with_data(
        vm,
        obj,
        "removeEventListener",
        run_drop_listener,
        Box::new(RealtimeKind(is_ws)),
        2,
    )?;
    define_method_with_data(
        vm,
        obj,
        "dispatchEvent",
        run_dispatch_simple_event,
        Box::new(RealtimeKind(is_ws)),
        1,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use ecmar::Realm;

    fn setup_realm() -> Realm {
        let mut realm = Realm::new().unwrap();
        let window = alloc_object(realm.vm_mut()).unwrap();
        realm
            .vm_mut()
            .set_global("window", JsValue::from_handle(window));
        install_realtime_apis(realm.vm_mut(), window).unwrap();
        realm
    }

    #[test]
    fn websocket_emits_commands_and_delivers_events() {
        let mut realm = setup_realm();
        realm
            .eval(
                r#"
                var log = [];
                var ws = new WebSocket("wss://example.test/chat", ["json"]);
                ws.onopen = () => log.push("open:" + ws.readyState + ":" + ws.protocol);
                ws.onmessage = (e) => log.push("msg:" + e.data);
                ws.addEventListener("close", (e) => log.push("close:" + e.code + ":" + e.wasClean));
                "#,
            )
            .unwrap();

        assert_eq!(
            take_realtime_commands(realm.vm_mut()),
            vec![RealtimeCommand::WsOpen {
                id: 1,
                url: "wss://example.test/chat".to_owned(),
                protocols: vec!["json".to_owned()],
            }]
        );

        deliver_realtime_events(
            realm.vm_mut(),
            vec![RealtimeEvent::WsOpened {
                id: 1,
                protocol: "json".to_owned(),
            }],
        )
        .unwrap();

        realm.eval(r#"ws.send("hello");"#).unwrap();
        let buffered = realm.eval("ws.bufferedAmount").unwrap();
        assert_eq!(realm.format_value(buffered), "5");
        assert_eq!(
            take_realtime_commands(realm.vm_mut()),
            vec![RealtimeCommand::WsSendText {
                id: 1,
                data: "hello".to_owned(),
            }]
        );

        deliver_realtime_events(
            realm.vm_mut(),
            vec![
                RealtimeEvent::WsMessageText {
                    id: 1,
                    data: "world".to_owned(),
                },
                RealtimeEvent::WsClosed {
                    id: 1,
                    code: 1000,
                    reason: "bye".to_owned(),
                    was_clean: true,
                },
            ],
        )
        .unwrap();

        let ws_log = realm.eval("log.join('|')").unwrap();
        assert_eq!(
            realm.format_value(ws_log),
            "open:1:json|msg:world|close:1000:true"
        );
        let ws_state = realm.eval("ws.readyState").unwrap();
        assert_eq!(realm.format_value(ws_state), "3");
    }

    #[test]
    fn event_source_emits_commands_and_delivers_events() {
        let mut realm = setup_realm();
        realm
            .eval(
                r#"
                var esLog = [];
                var es = new EventSource("https://example.test/events", { withCredentials: true });
                es.onopen = () => esLog.push("open:" + es.readyState + ":" + es.withCredentials);
                es.addEventListener("update", (e) => esLog.push(e.type + ":" + e.data + ":" + e.lastEventId));
                "#,
            )
            .unwrap();

        assert_eq!(
            take_realtime_commands(realm.vm_mut()),
            vec![RealtimeCommand::SseOpen {
                id: 1,
                url: "https://example.test/events".to_owned(),
                with_credentials: true,
            }]
        );

        deliver_realtime_events(
            realm.vm_mut(),
            vec![
                RealtimeEvent::SseOpened { id: 1 },
                RealtimeEvent::SseEvent {
                    id: 1,
                    event_type: "update".to_owned(),
                    data: "payload".to_owned(),
                    last_event_id: Some("evt-7".to_owned()),
                },
            ],
        )
        .unwrap();

        let es_log = realm.eval("esLog.join('|')").unwrap();
        assert_eq!(
            realm.format_value(es_log),
            "open:1:true|update:payload:evt-7"
        );

        realm.eval("es.close();").unwrap();
        assert_eq!(
            take_realtime_commands(realm.vm_mut()),
            vec![RealtimeCommand::SseClose { id: 1 }]
        );
    }

    #[test]
    fn rejects_invalid_ws_close_code_and_duplicate_protocols() {
        let mut realm = setup_realm();
        let out = realm
            .eval(
                r#"
                let dupErr = "";
                try { new WebSocket("wss://example.test/ws", ["a", "a"]); } catch (e) { dupErr = e.name; }
                const ws = new WebSocket("wss://example.test/ws");
                let codeErr = "";
                try { ws.close(1002); } catch (e) { codeErr = e.name; }
                dupErr + "," + codeErr;
                "#,
            )
            .unwrap();
        assert_eq!(realm.format_value(out), "SyntaxError,InvalidAccessError");
    }
}
