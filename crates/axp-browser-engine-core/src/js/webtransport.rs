//! W3C `WebTransport` API surface backed by a bounded command/event store
//! and `ReadableStream`/`WritableStream` datagram and stream pairs.

#![allow(dead_code)]

use std::any::Any;
use std::collections::{HashMap, VecDeque};

use ecmar::heap::TypedArrayKind;
use ecmar::{EcmaResult, Handle, HostData, JsValue, Vm};
use url::Url;

use crate::js::dom_bridge::{check_string_limit, with_bridge};
use crate::js::ecmar_rt::{
    alloc_object, arg, arg_str, define_method, define_readonly_prop, get_prop, get_this_data,
    get_this_data_mut, get_vm_data, install_host_data_object, js_num, js_str, js_undef,
    make_pending_promise, make_resolved_promise, range_error, set_prop, set_vm_data,
    throw_dom_exception, type_error,
};
use crate::js::fetch_response::alloc_uint8_array;
use crate::js::iframe_lifecycle::{active_doc_id, call_in_doc};

const MAX_WEBTRANSPORT_SESSIONS: usize = 32;
const MAX_WEBTRANSPORT_COMMANDS: usize = 1024;
const MAX_DATAGRAM_BYTES: usize = 65_535;
const DEFAULT_MAX_URL_BYTES: usize = 64 * 1024;
const WEBTRANSPORT_STORE_GLOBAL: &str = "__axp_webtransport_store";

/// Outbound command emitted by a JS `WebTransport` session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum WebTransportCommand {
    /// Open a WebTransport session for `id`.
    Open {
        id: u64,
        url: String,
        allow_pooling: bool,
        require_unreliable: bool,
    },
    /// Send an unreliable datagram on session `id`.
    SendDatagram { id: u64, data: Vec<u8> },
    /// Close session `id` with an application code and reason string.
    Close {
        id: u64,
        close_code: u32,
        reason: String,
    },
}

/// Inbound host event delivered to a live JS `WebTransport` session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum WebTransportEvent {
    /// Session `id` completed handshake and is ready.
    Ready { id: u64 },
    /// Session `id` received an unreliable datagram payload.
    Datagram { id: u64, data: Vec<u8> },
    /// Session `id` closed gracefully.
    Closed {
        id: u64,
        close_code: u32,
        reason: String,
    },
    /// Session `id` failed with a transport error.
    Error { id: u64, message: String },
}

#[derive(Debug, Clone, Copy)]
struct WebTransportStoreRoot(Handle);

struct WebTransportStore {
    next_id: u64,
    commands: VecDeque<WebTransportCommand>,
    sessions: HashMap<u64, Handle>,
}

impl WebTransportStore {
    fn new() -> Self {
        Self {
            next_id: 1,
            commands: VecDeque::new(),
            sessions: HashMap::new(),
        }
    }

    fn alloc_id(&mut self) -> u64 {
        let id = self.next_id;
        self.next_id = self.next_id.saturating_add(1);
        id
    }

    fn push_command(&mut self, cmd: WebTransportCommand) -> EcmaResult<()> {
        if self.commands.len() >= MAX_WEBTRANSPORT_COMMANDS {
            return Err(range_error("WebTransport command queue capacity exceeded"));
        }
        self.commands.push_back(cmd);
        Ok(())
    }
}

impl HostData for WebTransportStore {
    fn as_any(&self) -> &dyn Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }

    fn trace(&self, visitor: &mut dyn FnMut(JsValue)) {
        for &handle in self.sessions.values() {
            visitor(JsValue::from_handle(handle));
        }
    }
}

struct WebTransportData {
    id: u64,
    doc_id: Option<u32>,
    closed: bool,
    ready_settled: bool,
    ready_resolve: Option<JsValue>,
    ready_reject: Option<JsValue>,
    closed_resolve: Option<JsValue>,
    closed_reject: Option<JsValue>,
    datagram_controller: Option<Handle>,
}

impl HostData for WebTransportData {
    fn as_any(&self) -> &dyn Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }

    fn trace(&self, visitor: &mut dyn FnMut(JsValue)) {
        for val in [
            self.ready_resolve,
            self.ready_reject,
            self.closed_resolve,
            self.closed_reject,
        ]
        .into_iter()
        .flatten()
        {
            visitor(val);
        }
        if let Some(ctrl) = self.datagram_controller {
            visitor(JsValue::from_handle(ctrl));
        }
    }
}

struct DatagramSinkData {
    id: u64,
}

impl HostData for DatagramSinkData {
    fn as_any(&self) -> &dyn Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }
}

struct DatagramSourceData {
    controller: Option<Handle>,
}

impl HostData for DatagramSourceData {
    fn as_any(&self) -> &dyn Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }

    fn trace(&self, visitor: &mut dyn FnMut(JsValue)) {
        if let Some(ctrl) = self.controller {
            visitor(JsValue::from_handle(ctrl));
        }
    }
}

fn ensure_store(vm: &mut Vm) -> EcmaResult<Handle> {
    if let Some(root) = get_vm_data::<WebTransportStoreRoot>(vm) {
        return Ok(root.0);
    }
    let holder = vm.heap.alloc_object(None)?;
    vm.set_host_data(holder, Box::new(WebTransportStore::new()))?;
    vm.set_global(WEBTRANSPORT_STORE_GLOBAL, JsValue::from_handle(holder));
    set_vm_data(vm, WebTransportStoreRoot(holder));
    Ok(holder)
}

fn store_mut(vm: &mut Vm) -> EcmaResult<&mut WebTransportStore> {
    let root = ensure_store(vm)?;
    vm.host_data_mut::<WebTransportStore>(root)
        .ok_or_else(|| type_error("WebTransport store not initialized"))
}

fn session_handle_for(vm: &Vm, id: u64) -> Option<Handle> {
    let root = get_vm_data::<WebTransportStoreRoot>(vm)?;
    let store = vm.host_data::<WebTransportStore>(root.0)?;
    store.sessions.get(&id).copied()
}

fn remove_session_handle(vm: &mut Vm, id: u64) {
    if let Some(root) = get_vm_data::<WebTransportStoreRoot>(vm).copied()
        && let Some(store) = vm.host_data_mut::<WebTransportStore>(root.0)
    {
        store.sessions.remove(&id);
    }
}

/// Register the `WebTransport` constructor on `window` and global scope.
pub(crate) fn install_webtransport_api(vm: &mut Vm, window: Handle) -> EcmaResult<()> {
    let _ = ensure_store(vm)?;
    let (ctor, _proto) = vm.create_constructor(Box::new(webtransport_ctor))?;
    let val = JsValue::from_handle(ctor);
    set_prop(vm, window, "WebTransport", val)?;
    vm.set_global("WebTransport", val);
    Ok(())
}

/// Drain all queued outbound `WebTransport` commands.
pub(crate) fn take_webtransport_commands(vm: &mut Vm) -> Vec<WebTransportCommand> {
    let Some(root) = get_vm_data::<WebTransportStoreRoot>(vm).copied() else {
        return Vec::new();
    };
    let Some(store) = vm.host_data_mut::<WebTransportStore>(root.0) else {
        return Vec::new();
    };
    store.commands.drain(..).collect()
}

/// Deliver inbound host events to active `WebTransport` sessions.
pub(crate) fn deliver_webtransport_events(
    vm: &mut Vm,
    events: Vec<WebTransportEvent>,
) -> EcmaResult<()> {
    for event in events {
        match event {
            WebTransportEvent::Ready { id } => deliver_wt_ready(vm, id)?,
            WebTransportEvent::Datagram { id, data } => deliver_wt_datagram(vm, id, data)?,
            WebTransportEvent::Closed {
                id,
                close_code,
                reason,
            } => deliver_wt_closed(vm, id, close_code, reason)?,
            WebTransportEvent::Error { id, message } => deliver_wt_error(vm, id, message)?,
        }
    }
    vm.drain_microtasks()?;
    Ok(())
}

fn deliver_wt_ready(vm: &mut Vm, id: u64) -> EcmaResult<()> {
    let Some(handle) = session_handle_for(vm, id) else {
        return Ok(());
    };
    let (doc_id, resolve) = {
        let Some(data) = vm.host_data_mut::<WebTransportData>(handle) else {
            return Ok(());
        };
        if data.ready_settled || data.closed {
            return Ok(());
        }
        data.ready_settled = true;
        data.ready_reject = None;
        (data.doc_id, data.ready_resolve.take())
    };
    if let Some(res) = resolve {
        let _ = call_in_doc(vm, doc_id, res, js_undef(), &[js_undef()])?;
    }
    Ok(())
}

fn deliver_wt_datagram(vm: &mut Vm, id: u64, bytes: Vec<u8>) -> EcmaResult<()> {
    let Some(handle) = session_handle_for(vm, id) else {
        return Ok(());
    };
    let (doc_id, ctrl) = vm
        .host_data::<WebTransportData>(handle)
        .map_or((None, None), |d| (d.doc_id, d.datagram_controller));
    if let Some(ctrl_handle) = ctrl {
        let arr = alloc_uint8_array(vm, bytes)?;
        let enqueue = get_prop(vm, ctrl_handle, "enqueue")?;
        let _ = call_in_doc(
            vm,
            doc_id,
            enqueue,
            JsValue::from_handle(ctrl_handle),
            &[JsValue::from_handle(arr)],
        )?;
    }
    Ok(())
}

fn deliver_wt_closed(vm: &mut Vm, id: u64, close_code: u32, reason: String) -> EcmaResult<()> {
    let Some(handle) = session_handle_for(vm, id) else {
        return Ok(());
    };
    let (doc_id, ready_rej, closed_res, ctrl) = {
        let Some(data) = vm.host_data_mut::<WebTransportData>(handle) else {
            return Ok(());
        };
        if data.closed {
            return Ok(());
        }
        data.closed = true;
        let ready_rej = if data.ready_settled {
            None
        } else {
            data.ready_settled = true;
            data.ready_resolve = None;
            data.ready_reject.take()
        };
        data.closed_reject = None;
        (
            data.doc_id,
            ready_rej,
            data.closed_resolve.take(),
            data.datagram_controller.take(),
        )
    };
    remove_session_handle(vm, id);
    let info = make_close_info(vm, close_code, &reason)?;
    if let Some(rej) = ready_rej {
        let _ = call_in_doc(vm, doc_id, rej, js_undef(), &[info])?;
    }
    if let Some(res) = closed_res {
        let _ = call_in_doc(vm, doc_id, res, js_undef(), &[info])?;
    }
    if let Some(ctrl_handle) = ctrl
        && let Ok(close_fn) = get_prop(vm, ctrl_handle, "close")
    {
        let _ = call_in_doc(vm, doc_id, close_fn, JsValue::from_handle(ctrl_handle), &[]);
    }
    Ok(())
}

fn deliver_wt_error(vm: &mut Vm, id: u64, message: String) -> EcmaResult<()> {
    let Some(handle) = session_handle_for(vm, id) else {
        return Ok(());
    };
    let (doc_id, ready_rej, closed_rej, ctrl) = {
        let Some(data) = vm.host_data_mut::<WebTransportData>(handle) else {
            return Ok(());
        };
        if data.closed {
            return Ok(());
        }
        data.closed = true;
        let ready_rej = if data.ready_settled {
            None
        } else {
            data.ready_settled = true;
            data.ready_resolve = None;
            data.ready_reject.take()
        };
        data.closed_resolve = None;
        (
            data.doc_id,
            ready_rej,
            data.closed_reject.take(),
            data.datagram_controller.take(),
        )
    };
    remove_session_handle(vm, id);
    let err = make_error_obj(vm, "WebTransportError", &message)?;
    if let Some(rej) = ready_rej {
        let _ = call_in_doc(vm, doc_id, rej, js_undef(), &[err])?;
    }
    if let Some(rej) = closed_rej {
        let _ = call_in_doc(vm, doc_id, rej, js_undef(), &[err])?;
    }
    if let Some(ctrl_handle) = ctrl
        && let Ok(err_fn) = get_prop(vm, ctrl_handle, "error")
    {
        let _ = call_in_doc(
            vm,
            doc_id,
            err_fn,
            JsValue::from_handle(ctrl_handle),
            &[err],
        );
    }
    Ok(())
}

fn make_close_info(vm: &mut Vm, close_code: u32, reason: &str) -> EcmaResult<JsValue> {
    let obj = alloc_object(vm)?;
    set_prop(vm, obj, "closeCode", js_num(f64::from(close_code)))?;
    let reason_val = js_str(vm, reason)?;
    set_prop(vm, obj, "reason", reason_val)?;
    Ok(JsValue::from_handle(obj))
}

fn make_error_obj(vm: &mut Vm, name: &str, message: &str) -> EcmaResult<JsValue> {
    let obj = alloc_object(vm)?;
    let name_val = js_str(vm, name)?;
    let msg_val = js_str(vm, message)?;
    set_prop(vm, obj, "name", name_val)?;
    set_prop(vm, obj, "message", msg_val)?;
    Ok(JsValue::from_handle(obj))
}

fn validate_webtransport_url(vm: &mut Vm, raw: &str) -> EcmaResult<String> {
    let max_bytes =
        with_bridge(vm, |state| state.limits.max_string_bytes).unwrap_or(DEFAULT_MAX_URL_BYTES);
    check_string_limit(raw, max_bytes, "WebTransport")?;
    let parsed = Url::parse(raw).map_err(|_| {
        throw_dom_exception(
            vm,
            "SyntaxError",
            &format!("Failed to construct 'WebTransport': invalid URL '{raw}'"),
        )
    })?;
    if parsed.scheme() != "https" {
        return Err(throw_dom_exception(
            vm,
            "SyntaxError",
            &format!(
                "Failed to construct 'WebTransport': URL scheme must be 'https', got '{}'",
                parsed.scheme()
            ),
        ));
    }
    if parsed.host_str().is_none() {
        return Err(throw_dom_exception(
            vm,
            "SyntaxError",
            "Failed to construct 'WebTransport': missing host",
        ));
    }
    Ok(parsed.to_string())
}

fn new_readable_stream(vm: &mut Vm, source: Option<Handle>) -> EcmaResult<Handle> {
    let ctor = vm
        .get_global("ReadableStream")
        .ok_or_else(|| type_error("ReadableStream constructor is not installed"))?;
    let val = if let Some(src) = source {
        vm.call_value(ctor, js_undef(), &[JsValue::from_handle(src)])?
    } else {
        vm.call_value(ctor, js_undef(), &[])?
    };
    val.as_handle()
        .ok_or_else(|| type_error("ReadableStream constructor did not return an object"))
}

fn new_writable_stream(vm: &mut Vm, sink: Option<Handle>) -> EcmaResult<Handle> {
    let ctor = vm
        .get_global("WritableStream")
        .ok_or_else(|| type_error("WritableStream constructor is not installed"))?;
    let val = if let Some(s) = sink {
        vm.call_value(ctor, js_undef(), &[JsValue::from_handle(s)])?
    } else {
        vm.call_value(ctor, js_undef(), &[])?
    };
    val.as_handle()
        .ok_or_else(|| type_error("WritableStream constructor did not return an object"))
}

fn make_datagrams_pair(vm: &mut Vm, id: u64) -> EcmaResult<(Handle, Option<Handle>)> {
    let source = install_host_data_object(
        vm,
        vm.object_proto(),
        DatagramSourceData { controller: None },
    )?;
    define_method(
        vm,
        source,
        "start",
        Box::new(|vm, this, args| {
            let ctrl = arg(args, 0).as_handle();
            if let Some(data) = get_this_data_mut::<DatagramSourceData>(vm, this) {
                data.controller = ctrl;
            }
            Ok(js_undef())
        }),
    )?;
    let readable = new_readable_stream(vm, Some(source))?;
    let controller = vm
        .host_data::<DatagramSourceData>(source)
        .and_then(|d| d.controller);

    let sink = install_host_data_object(vm, vm.object_proto(), DatagramSinkData { id })?;
    define_method(vm, sink, "write", Box::new(datagram_sink_write))?;
    let writable = new_writable_stream(vm, Some(sink))?;

    let datagrams = alloc_object(vm)?;
    define_readonly_prop(vm, datagrams, "readable", JsValue::from_handle(readable))?;
    define_readonly_prop(vm, datagrams, "writable", JsValue::from_handle(writable))?;
    Ok((datagrams, controller))
}

fn datagram_sink_write(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let id = get_this_data::<DatagramSinkData>(vm, this)
        .ok_or_else(|| type_error("invalid datagram sink"))?
        .id;
    let payload = extract_bytes(vm, arg(args, 0));
    if payload.len() > MAX_DATAGRAM_BYTES {
        return Err(range_error("WebTransport datagram exceeds 65535 bytes"));
    }
    store_mut(vm)?.push_command(WebTransportCommand::SendDatagram { id, data: payload })?;
    Ok(js_undef())
}

fn extract_bytes(vm: &Vm, val: JsValue) -> Vec<u8> {
    if let Some(handle) = val.as_handle() {
        match vm.heap.cell(handle) {
            Some(ecmar::heap::CellRef::ArrayBuffer(ab)) => return ab.data.clone(),
            Some(ecmar::heap::CellRef::TypedArray(ta)) => {
                let width = match ta.kind {
                    TypedArrayKind::Int8 | TypedArrayKind::Uint8 | TypedArrayKind::Uint8Clamped => {
                        1
                    }
                    _ => ta.kind.byte_width(),
                };
                let len = ta.length.saturating_mul(width);
                if let Some(end) = ta.byte_offset.checked_add(len)
                    && let Some(bytes) = vm.heap.buffer_bytes(ta.buffer)
                    && let Some(slice) = bytes.get(ta.byte_offset..end)
                {
                    return slice.to_vec();
                }
            }
            _ => {}
        }
    }
    vm.format_value(val).into_bytes()
}

fn webtransport_ctor(vm: &mut Vm, _this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let raw_url = arg_str(vm, args, 0);
    let url = validate_webtransport_url(vm, &raw_url)?;
    let opts = arg(args, 1).as_handle();
    let allow_pooling = opts
        .and_then(|h| get_prop(vm, h, "allowPooling").ok())
        .is_some_and(|v| vm.is_truthy(v));
    let require_unreliable = opts
        .and_then(|h| get_prop(vm, h, "requireUnreliable").ok())
        .is_some_and(|v| vm.is_truthy(v));

    let id = {
        let store = store_mut(vm)?;
        if store.sessions.len() >= MAX_WEBTRANSPORT_SESSIONS {
            return Err(throw_dom_exception(
                vm,
                "InvalidStateError",
                "Failed to construct 'WebTransport': session limit reached",
            ));
        }
        store.alloc_id()
    };

    let (ready_p, ready_res, ready_rej) = make_pending_promise(vm)?;
    let (closed_p, closed_res, closed_rej) = make_pending_promise(vm)?;
    let (datagrams, datagram_controller) = make_datagrams_pair(vm, id)?;
    let incoming_bidi = new_readable_stream(vm, None)?;
    let incoming_uni = new_readable_stream(vm, None)?;

    let data = WebTransportData {
        id,
        doc_id: active_doc_id(vm),
        closed: false,
        ready_settled: false,
        ready_resolve: Some(ready_res),
        ready_reject: Some(ready_rej),
        closed_resolve: Some(closed_res),
        closed_reject: Some(closed_rej),
        datagram_controller,
    };
    let obj = install_host_data_object(vm, vm.object_proto(), data)?;
    define_readonly_prop(vm, obj, "ready", JsValue::from_handle(ready_p))?;
    define_readonly_prop(vm, obj, "closed", JsValue::from_handle(closed_p))?;
    define_readonly_prop(vm, obj, "datagrams", JsValue::from_handle(datagrams))?;
    define_readonly_prop(
        vm,
        obj,
        "incomingBidirectionalStreams",
        JsValue::from_handle(incoming_bidi),
    )?;
    define_readonly_prop(
        vm,
        obj,
        "incomingUnidirectionalStreams",
        JsValue::from_handle(incoming_uni),
    )?;
    define_method(vm, obj, "close", Box::new(wt_close))?;
    define_method(
        vm,
        obj,
        "createBidirectionalStream",
        Box::new(wt_create_bidi),
    )?;
    define_method(
        vm,
        obj,
        "createUnidirectionalStream",
        Box::new(wt_create_uni),
    )?;

    let store = store_mut(vm)?;
    store.sessions.insert(id, obj);
    store.push_command(WebTransportCommand::Open {
        id,
        url,
        allow_pooling,
        require_unreliable,
    })?;
    Ok(JsValue::from_handle(obj))
}

fn wt_close(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let opts = arg(args, 0).as_handle();
    let close_code = opts
        .and_then(|h| get_prop(vm, h, "closeCode").ok())
        .map(|v| vm.to_number(v))
        .filter(|n| n.is_finite() && *n >= 0.0)
        .map_or(0, |n| n as u32);
    let reason = opts
        .and_then(|h| get_prop(vm, h, "reason").ok())
        .map(|v| vm.format_value(v))
        .unwrap_or_default();

    let (id, ready_rej, closed_res, ctrl) = {
        let Some(data) = get_this_data_mut::<WebTransportData>(vm, this) else {
            return Ok(js_undef());
        };
        if data.closed {
            return Ok(js_undef());
        }
        data.closed = true;
        let ready_rej = if data.ready_settled {
            None
        } else {
            data.ready_settled = true;
            data.ready_resolve = None;
            data.ready_reject.take()
        };
        data.closed_reject = None;
        (
            data.id,
            ready_rej,
            data.closed_resolve.take(),
            data.datagram_controller.take(),
        )
    };
    remove_session_handle(vm, id);
    let info = make_close_info(vm, close_code, &reason)?;
    if let Some(rej) = ready_rej {
        let _ = vm.call_value(rej, js_undef(), &[info])?;
    }
    if let Some(res) = closed_res {
        let _ = vm.call_value(res, js_undef(), &[info])?;
    }
    if let Some(ctrl_handle) = ctrl
        && let Ok(close_fn) = get_prop(vm, ctrl_handle, "close")
    {
        let _ = vm.call_value(close_fn, JsValue::from_handle(ctrl_handle), &[]);
    }
    store_mut(vm)?.push_command(WebTransportCommand::Close {
        id,
        close_code,
        reason,
    })?;
    Ok(js_undef())
}

fn wt_create_bidi(vm: &mut Vm, _this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let readable = new_readable_stream(vm, None)?;
    let writable = new_writable_stream(vm, None)?;
    let pair = alloc_object(vm)?;
    define_readonly_prop(vm, pair, "readable", JsValue::from_handle(readable))?;
    define_readonly_prop(vm, pair, "writable", JsValue::from_handle(writable))?;
    make_resolved_promise(vm, JsValue::from_handle(pair))
}

fn wt_create_uni(vm: &mut Vm, _this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let writable = new_writable_stream(vm, None)?;
    make_resolved_promise(vm, JsValue::from_handle(writable))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::js::streams::install_streams_apis;
    use ecmar::Realm;

    fn setup_realm() -> Realm {
        let mut realm = Realm::new().unwrap();
        let window = alloc_object(realm.vm_mut()).unwrap();
        realm
            .vm_mut()
            .set_global("window", JsValue::from_handle(window));
        install_streams_apis(realm.vm_mut(), window).unwrap();
        install_webtransport_api(realm.vm_mut(), window).unwrap();
        realm
    }

    #[test]
    fn validates_https_scheme_on_construction() {
        let mut realm = setup_realm();
        let out = realm
            .eval(
                r#"
                let httpErr = "";
                try { new WebTransport("http://example.test/wt"); } catch (e) { httpErr = e.name; }
                let badErr = "";
                try { new WebTransport("not a url"); } catch (e) { badErr = e.name; }
                httpErr + "," + badErr;
                "#,
            )
            .unwrap();
        assert_eq!(realm.format_value(out), "SyntaxError,SyntaxError");
    }

    #[test]
    fn emits_open_datagram_close_and_delivers_events() {
        let mut realm = setup_realm();
        realm
            .eval(
                r#"
                var wtLog = [];
                var wt = new WebTransport("https://example.test/wt", { allowPooling: true });
                wt.ready.then(() => wtLog.push("ready"));
                wt.closed.then((info) => wtLog.push("closed:" + info.closeCode + ":" + info.reason));
                const writer = wt.datagrams.writable.getWriter();
                writer.write(new Uint8Array([1, 2, 3]));
                const reader = wt.datagrams.readable.getReader();
                reader.read().then((res) => wtLog.push("dgram:" + res.value.length));
                "#,
            )
            .unwrap();

        let cmds = take_webtransport_commands(realm.vm_mut());
        assert_eq!(
            cmds,
            vec![
                WebTransportCommand::Open {
                    id: 1,
                    url: "https://example.test/wt".to_owned(),
                    allow_pooling: true,
                    require_unreliable: false,
                },
                WebTransportCommand::SendDatagram {
                    id: 1,
                    data: vec![1, 2, 3],
                },
            ]
        );

        deliver_webtransport_events(
            realm.vm_mut(),
            vec![
                WebTransportEvent::Ready { id: 1 },
                WebTransportEvent::Datagram {
                    id: 1,
                    data: vec![9, 8, 7, 6],
                },
                WebTransportEvent::Closed {
                    id: 1,
                    close_code: 42,
                    reason: "done".to_owned(),
                },
            ],
        )
        .unwrap();

        let log = realm.eval("wtLog.join('|')").unwrap();
        assert_eq!(realm.format_value(log), "ready|dgram:4|closed:42:done");
    }

    #[test]
    fn close_emits_command_and_is_idempotent() {
        let mut realm = setup_realm();
        realm
            .eval(
                r#"
                const wt = new WebTransport("https://example.test/wt");
                wt.close({ closeCode: 7, reason: "bye" });
                wt.close({ closeCode: 8, reason: "ignored" });
                "#,
            )
            .unwrap();
        let cmds = take_webtransport_commands(realm.vm_mut());
        assert_eq!(
            cmds,
            vec![
                WebTransportCommand::Open {
                    id: 1,
                    url: "https://example.test/wt".to_owned(),
                    allow_pooling: false,
                    require_unreliable: false,
                },
                WebTransportCommand::Close {
                    id: 1,
                    close_code: 7,
                    reason: "bye".to_owned(),
                },
            ]
        );
    }
}
