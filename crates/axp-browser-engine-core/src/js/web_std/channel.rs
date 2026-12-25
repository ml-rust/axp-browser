//! `MessageChannel` and `MessagePort` for `ecmar`.

use std::any::Any;
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::atomic::{AtomicU32, Ordering};

use ecmar::{EcmaResult, Handle, HostData, JsValue, Vm};

use crate::engine::CrossAgentMessage;
use crate::js::dom_bridge::with_bridge;
use crate::js::ecmar_rt::{
    alloc_array, alloc_object, arg, define_accessor, define_method, define_readonly_prop,
    get_this_data, get_this_data_mut, get_vm_data, install_host_data_object, js_null, js_str,
    js_undef, pin_internal_gc_root, range_error, set_vm_data, type_error,
};
use crate::js::gc_roots::{push_gc_root, push_gc_roots, restore_gc_roots, save_gc_roots};
use crate::js::iframe_lifecycle::with_child_frame_globals;

use super::helpers::{is_callable, read_str_arg, register_ctor, schedule_zero_delay_macrotask};
use super::structured_clone::SerializedValue;
use super::structured_clone_de::deserialize_value;
pub(super) use super::structured_clone_direct::structured_clone_with_ports;
pub(super) use super::structured_clone_ser::global_structured_clone;
use super::structured_clone_ser::serialize_for_transfer_with_ports;

const MAX_PORT_QUEUE: usize = 4096;
const MAX_PORT_LISTENERS: usize = 256;

static NEXT_PORT_SEQ: AtomicU32 = AtomicU32::new(1);

/// Allocate a process-scoped globally unique entangled `(port1_id, port2_id)` pair.
pub(super) fn alloc_port_pair_ids() -> (u64, u64) {
    let pid = u64::from(std::process::id()) << 32;
    let seq1 = NEXT_PORT_SEQ.fetch_add(2, Ordering::Relaxed);
    let seq2 = seq1.wrapping_add(1);
    (pid | u64::from(seq1), pid | u64::from(seq2))
}

struct PortMsgEntry {
    peer: Handle,
    data: JsValue,
    ports: Vec<Handle>,
}

#[derive(Default)]
struct MessagePortQueue {
    entries: Vec<PortMsgEntry>,
    helpers_root: Option<Handle>,
    by_id: HashMap<u64, Handle>,
}

impl HostData for MessagePortQueue {
    fn as_any(&self) -> &dyn Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }

    fn trace(&self, visitor: &mut dyn FnMut(JsValue)) {
        for entry in &self.entries {
            visitor(JsValue::from_handle(entry.peer));
            visitor(entry.data);
            for &p in &entry.ports {
                visitor(JsValue::from_handle(p));
            }
        }
        if let Some(h) = self.helpers_root {
            visitor(JsValue::from_handle(h));
        }
        for &h in self.by_id.values() {
            visitor(JsValue::from_handle(h));
        }
    }
}

#[derive(Clone, Copy)]
struct MessagePortQueueRoot(Handle);

#[derive(Clone, Copy)]
struct MessagePortProto(Handle);

fn ensure_message_port_queue(vm: &mut Vm) -> EcmaResult<Handle> {
    if let Some(root) = get_vm_data::<MessagePortQueueRoot>(vm).copied() {
        return Ok(root.0);
    }
    let holder = vm.heap.alloc_object(None)?;
    vm.set_host_data(holder, Box::new(MessagePortQueue::default()))?;
    pin_internal_gc_root(vm, holder);
    set_vm_data(vm, MessagePortQueueRoot(holder));
    Ok(holder)
}

fn register_port_by_id(vm: &mut Vm, port_id: u64, handle: Handle) {
    if port_id == 0 {
        return;
    }
    if let Ok(root) = ensure_message_port_queue(vm)
        && let Some(q) = vm.host_data_mut::<MessagePortQueue>(root)
    {
        q.by_id.insert(port_id, handle);
    }
}

fn unregister_port_by_id(vm: &mut Vm, port_id: u64) {
    if port_id == 0 {
        return;
    }
    if let Some(root) = get_vm_data::<MessagePortQueueRoot>(vm).copied()
        && let Some(q) = vm.host_data_mut::<MessagePortQueue>(root.0)
    {
        q.by_id.remove(&port_id);
    }
}

/// Root the internal structured-clone helpers handle inside the VM's port queue
/// without exposing any global binding on `globalThis`.
pub(super) fn root_clone_helpers(vm: &mut Vm, helpers: Handle) -> bool {
    let Some(root) = get_vm_data::<MessagePortQueueRoot>(vm).copied() else {
        return false;
    };
    let Some(q) = vm.host_data_mut::<MessagePortQueue>(root.0) else {
        return false;
    };
    q.helpers_root = Some(helpers);
    true
}

#[derive(Clone, Copy)]
struct PortListener {
    callback: JsValue,
    doc_id: Option<u32>,
}

#[derive(Default)]
struct MessagePortInner {
    port_id: u64,
    peer_id: u64,
    peer: Option<Handle>,
    closed: Cell<bool>,
    detached: Cell<bool>,
    transferred: Cell<bool>,
    entangled_remote: Cell<bool>,
    started: Cell<bool>,
    onmessage: Option<PortListener>,
    listeners: Vec<PortListener>,
    remote_inbox: Vec<(SerializedValue, Vec<u64>, Vec<u64>)>,
    drain_scheduled: Cell<bool>,
}

#[derive(Clone, Default)]
struct MessagePortData {
    inner: Rc<RefCell<MessagePortInner>>,
}

impl HostData for MessagePortData {
    fn as_any(&self) -> &dyn Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }

    fn trace(&self, visitor: &mut dyn FnMut(JsValue)) {
        if let Ok(inner) = self.inner.try_borrow() {
            if let Some(peer) = inner.peer {
                visitor(JsValue::from_handle(peer));
            }
            if let Some(onmessage) = inner.onmessage {
                visitor(onmessage.callback);
            }
            for listener in &inner.listeners {
                visitor(listener.callback);
            }
        }
    }
}

/// Return `true` if `h` is a `MessagePort` object.
pub(super) fn is_message_port(vm: &Vm, h: Handle) -> bool {
    vm.host_data::<MessagePortData>(h).is_some()
}

/// Return `true` if `MessagePort` `h` has already been detached or closed.
pub(super) fn is_port_detached(vm: &Vm, h: Handle) -> bool {
    vm.host_data::<MessagePortData>(h)
        .and_then(|d| d.inner.try_borrow().ok())
        .is_some_and(|inner| inner.detached.get())
}

/// Allocate a fresh, unentangled `MessagePort` object (used during transfer).
pub(super) fn alloc_message_port(vm: &mut Vm) -> EcmaResult<Handle> {
    build_message_port(vm, 0, 0)
}

/// Move `src`'s identity, peer link, and queued messages to `dst` and neuter `src`.
pub(super) fn complete_port_transfer(vm: &mut Vm, src: Handle, dst: Handle) {
    let extracted = vm.host_data::<MessagePortData>(src).and_then(|d| {
        let mut inner = d.inner.try_borrow_mut().ok()?;
        let port_id = inner.port_id;
        let peer_id = inner.peer_id;
        let peer = inner.peer.take();
        let entangled_remote = inner.entangled_remote.get();
        let remote_inbox = std::mem::take(&mut inner.remote_inbox);
        inner.port_id = 0;
        inner.peer_id = 0;
        inner.closed.set(true);
        inner.detached.set(true);
        inner.transferred.set(true);
        inner.entangled_remote.set(false);
        inner.started.set(false);
        inner.drain_scheduled.set(false);
        inner.onmessage = None;
        inner.listeners.clear();
        Some((port_id, peer_id, peer, entangled_remote, remote_inbox))
    });
    let Some((port_id, peer_id, peer, entangled_remote, remote_inbox)) = extracted else {
        return;
    };
    if let Some(d_dst) = vm.host_data::<MessagePortData>(dst)
        && let Ok(mut inner) = d_dst.inner.try_borrow_mut()
    {
        inner.port_id = port_id;
        inner.peer_id = peer_id;
        inner.peer = peer;
        inner.entangled_remote.set(entangled_remote);
        inner.remote_inbox = remote_inbox;
    }
    if port_id != 0 {
        register_port_by_id(vm, port_id, dst);
    }
    if let Some(peer_h) = peer
        && let Some(d_peer) = vm.host_data::<MessagePortData>(peer_h)
        && let Ok(mut inner) = d_peer.inner.try_borrow_mut()
        && inner.peer == Some(src)
    {
        inner.peer = Some(dst);
    }
    if let Some(root) = get_vm_data::<MessagePortQueueRoot>(vm).copied()
        && let Some(q) = vm.host_data_mut::<MessagePortQueue>(root.0)
    {
        for entry in &mut q.entries {
            if entry.peer == src {
                entry.peer = dst;
            }
        }
    }
}

/// Message queued for a remote port transferred across agents.
pub(crate) struct BufferedPortMessage {
    pub(crate) port_id: u64,
    pub(crate) peer_id: u64,
    pub(crate) payload: SerializedValue,
    pub(crate) transferred_port_ids: Vec<u64>,
    pub(crate) transferred_port_peers: Vec<u64>,
}

/// Prepare `port_handle` for cross-agent transfer, neutering it locally and draining
/// any messages already buffered for it in exact FIFO order.
pub(super) fn prepare_port_for_cross_agent_transfer(
    vm: &mut Vm,
    port_handle: Handle,
) -> EcmaResult<(u64, u64, Vec<BufferedPortMessage>)> {
    let extracted = vm.host_data::<MessagePortData>(port_handle).and_then(|d| {
        let mut inner = d.inner.try_borrow_mut().ok()?;
        let port_id = inner.port_id;
        let peer_id = inner.peer_id;
        let local_peer = inner.peer.take();
        let inbox = std::mem::take(&mut inner.remote_inbox);
        inner.closed.set(true);
        inner.detached.set(true);
        inner.transferred.set(true);
        inner.entangled_remote.set(false);
        inner.started.set(false);
        inner.drain_scheduled.set(false);
        inner.onmessage = None;
        inner.listeners.clear();
        Some((port_id, peer_id, local_peer, inbox))
    });
    let Some((port_id, peer_id, local_peer, inbox)) = extracted else {
        return Ok((0, 0, Vec::new()));
    };
    unregister_port_by_id(vm, port_id);
    if let Some(peer_h) = local_peer
        && let Some(d_peer) = vm.host_data::<MessagePortData>(peer_h)
        && let Ok(mut inner) = d_peer.inner.try_borrow_mut()
    {
        inner.peer = None;
        inner.entangled_remote.set(true);
    }
    let mut buffered = Vec::with_capacity(inbox.len());
    for (payload, transferred, transferred_peers) in inbox {
        buffered.push(BufferedPortMessage {
            port_id: peer_id,
            peer_id: port_id,
            payload,
            transferred_port_ids: transferred,
            transferred_port_peers: transferred_peers,
        });
    }
    let local_entries: Vec<(JsValue, Vec<Handle>)> = get_vm_data::<MessagePortQueueRoot>(vm)
        .copied()
        .and_then(|root| vm.host_data_mut::<MessagePortQueue>(root.0))
        .map(|q| {
            let mut drained = Vec::new();
            let mut keep = Vec::with_capacity(q.entries.len());
            for entry in q.entries.drain(..) {
                if entry.peer == port_handle {
                    drained.push((entry.data, entry.ports));
                } else {
                    keep.push(entry);
                }
            }
            q.entries = keep;
            drained
        })
        .unwrap_or_default();
    for (data, ports) in local_entries {
        let mut transferred = Vec::with_capacity(ports.len());
        let mut transferred_peers = Vec::with_capacity(ports.len());
        let mut nested_buffered = Vec::new();
        for p in ports {
            let (pid, p_peer, mut nb) = prepare_port_for_cross_agent_transfer(vm, p)?;
            if pid != 0 {
                transferred.push(pid);
                transferred_peers.push(p_peer);
            }
            nested_buffered.append(&mut nb);
        }
        let ser = serialize_for_transfer_with_ports(vm, data, js_undef())?;
        buffered.push(BufferedPortMessage {
            port_id: peer_id,
            peer_id: port_id,
            payload: ser.payload,
            transferred_port_ids: transferred,
            transferred_port_peers: transferred_peers,
        });
        buffered.extend(nested_buffered);
    }
    Ok((port_id, peer_id, buffered))
}

/// Materialize fresh `MessagePort` JS objects for transferred cross-agent `(port_ids, port_peers)`.
pub(crate) fn materialize_remote_ports(
    vm: &mut Vm,
    port_ids: &[u64],
    port_peers: &[u64],
) -> EcmaResult<Vec<Handle>> {
    let mut handles = Vec::with_capacity(port_ids.len());
    for (idx, &port_id) in port_ids.iter().enumerate() {
        let peer_id = port_peers.get(idx).copied().unwrap_or(0);
        let obj = build_message_port(vm, port_id, peer_id)?;
        if let Some(d) = vm.host_data::<MessagePortData>(obj)
            && let Ok(inner) = d.inner.try_borrow()
        {
            inner.entangled_remote.set(true);
        }
        register_port_by_id(vm, port_id, obj);
        handles.push(obj);
    }
    Ok(handles)
}

/// Deliver a cross-agent `MessagePort` message to the local port matching `port_id`.
pub(crate) fn deliver_remote_port_message(
    vm: &mut Vm,
    port_id: u64,
    payload: &SerializedValue,
    transferred_port_ids: &[u64],
    transferred_port_peers: &[u64],
) -> EcmaResult<()> {
    let port_opt = get_vm_data::<MessagePortQueueRoot>(vm)
        .copied()
        .and_then(|root| vm.host_data::<MessagePortQueue>(root.0))
        .and_then(|q| q.by_id.get(&port_id).copied());
    let Some(port_handle) = port_opt else {
        return Ok(());
    };
    let (closed, ready_now, inbox_empty, needs_drain) = vm
        .host_data::<MessagePortData>(port_handle)
        .map_or((true, false, true, false), |d| {
            let Ok(inner) = d.inner.try_borrow() else {
                return (true, false, true, false);
            };
            let has_cbs = inner.onmessage.is_some() || !inner.listeners.is_empty();
            let started = inner.started.get();
            let empty = inner.remote_inbox.is_empty();
            let ready = started && has_cbs;
            let schedule = ready && !inner.drain_scheduled.get();
            (
                inner.closed.get() || inner.detached.get(),
                ready,
                empty,
                schedule,
            )
        });
    if closed {
        return Ok(());
    }
    if ready_now && inbox_empty {
        return dispatch_remote_port_payload(
            vm,
            port_handle,
            payload,
            transferred_port_ids,
            transferred_port_peers,
        );
    }
    if let Some(d) = vm.host_data::<MessagePortData>(port_handle)
        && let Ok(mut inner) = d.inner.try_borrow_mut()
        && inner.remote_inbox.len() < MAX_PORT_QUEUE
    {
        inner.remote_inbox.push((
            payload.clone(),
            transferred_port_ids.to_vec(),
            transferred_port_peers.to_vec(),
        ));
        if needs_drain {
            inner.drain_scheduled.set(true);
        }
    }
    if needs_drain {
        schedule_remote_inbox_drain(vm, port_handle)?;
    }
    Ok(())
}

fn dispatch_remote_port_payload(
    vm: &mut Vm,
    port_handle: Handle,
    payload: &SerializedValue,
    transferred_port_ids: &[u64],
    transferred_port_peers: &[u64],
) -> EcmaResult<()> {
    let mark = save_gc_roots(vm);
    let res = (|| -> EcmaResult<()> {
        let peer_val = JsValue::from_handle(port_handle);
        push_gc_root(vm, peer_val);
        let data = deserialize_value(vm, payload)?;
        push_gc_root(vm, data);
        let ports = materialize_remote_ports(vm, transferred_port_ids, transferred_port_peers)?;
        for &p in &ports {
            push_gc_root(vm, JsValue::from_handle(p));
        }
        let _ = deliver_port_msg_inner(vm, port_handle, peer_val, data, &ports)?;
        Ok(())
    })();
    restore_gc_roots(vm, mark);
    res
}

fn schedule_remote_inbox_drain(vm: &mut Vm, port_handle: Handle) -> EcmaResult<()> {
    let cb = vm.alloc_host_method(Box::new(move |vm, _this, _args| {
        drain_remote_inbox_for_port(vm, port_handle)
    }))?;
    schedule_zero_delay_macrotask(vm, cb)
}

fn drain_remote_inbox_for_port(vm: &mut Vm, port_handle: Handle) -> EcmaResult<JsValue> {
    loop {
        let next = vm.host_data::<MessagePortData>(port_handle).and_then(|d| {
            let mut inner = d.inner.try_borrow_mut().ok()?;
            if inner.closed.get() || inner.detached.get() {
                inner.remote_inbox.clear();
                inner.drain_scheduled.set(false);
                return None;
            }
            if !inner.started.get() || (inner.onmessage.is_none() && inner.listeners.is_empty()) {
                inner.drain_scheduled.set(false);
                return None;
            }
            if inner.remote_inbox.is_empty() {
                inner.drain_scheduled.set(false);
                return None;
            }
            Some(inner.remote_inbox.remove(0))
        });
        let Some((payload, transferred, transferred_peers)) = next else {
            return Ok(js_undef());
        };
        dispatch_remote_port_payload(vm, port_handle, &payload, &transferred, &transferred_peers)?;
    }
}

/// Register the global `MessagePort` and `MessageChannel` constructors and delivery queue.
pub(crate) fn install_message_channel(vm: &mut Vm, window: Handle) -> EcmaResult<()> {
    let _ = ensure_message_port_queue(vm)?;
    let (_port_ctor, port_proto) = register_ctor(
        vm,
        window,
        "MessagePort",
        Box::new(|_vm, _this, _args| Err(type_error("Illegal constructor"))),
    )?;
    pin_internal_gc_root(vm, port_proto);
    set_vm_data(vm, MessagePortProto(port_proto));
    let _ = register_ctor(vm, window, "MessageChannel", Box::new(message_channel_ctor))?;
    // Pre-capture pristine builtins before any page script executes.
    let _ = super::structured_clone::ensure_helpers(vm)?;
    Ok(())
}

fn build_message_port(vm: &mut Vm, port_id: u64, peer_id: u64) -> EcmaResult<Handle> {
    let proto = get_vm_data::<MessagePortProto>(vm)
        .map(|p| p.0)
        .or_else(|| vm.object_proto());
    let data = MessagePortData {
        inner: Rc::new(RefCell::new(MessagePortInner {
            port_id,
            peer_id,
            ..MessagePortInner::default()
        })),
    };
    let obj = install_host_data_object(vm, proto, data)?;
    define_accessor(
        vm,
        obj,
        "onmessage",
        Some(Box::new(port_get_onmessage)),
        Some(Box::new(port_set_onmessage)),
    )?;
    define_method(vm, obj, "postMessage", Box::new(port_post_message))?;
    define_method(vm, obj, "start", Box::new(port_start))?;
    define_method(vm, obj, "close", Box::new(port_close))?;
    define_method(vm, obj, "addEventListener", Box::new(port_add_listener))?;
    Ok(obj)
}

fn message_channel_ctor(vm: &mut Vm, _this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let (id1, id2) = alloc_port_pair_ids();
    let port1 = build_message_port(vm, id1, id2)?;
    let port2 = build_message_port(vm, id2, id1)?;
    if let Some(d1) = vm.host_data_mut::<MessagePortData>(port1)
        && let Ok(mut inner) = d1.inner.try_borrow_mut()
    {
        inner.peer = Some(port2);
    }
    if let Some(d2) = vm.host_data_mut::<MessagePortData>(port2)
        && let Ok(mut inner) = d2.inner.try_borrow_mut()
    {
        inner.peer = Some(port1);
    }
    register_port_by_id(vm, id1, port1);
    register_port_by_id(vm, id2, port2);
    let ch = alloc_object(vm)?;
    define_readonly_prop(vm, ch, "port1", JsValue::from_handle(port1))?;
    define_readonly_prop(vm, ch, "port2", JsValue::from_handle(port2))?;
    Ok(JsValue::from_handle(ch))
}

fn port_get_onmessage(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let cb = get_this_data::<MessagePortData>(vm, this)
        .and_then(|d| d.inner.try_borrow().ok()?.onmessage.map(|l| l.callback))
        .unwrap_or_else(js_null);
    Ok(cb)
}

fn port_set_onmessage(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let raw = arg(args, 0);
    let doc_id = with_bridge(vm, |s| s.active_doc).ok().flatten();
    let cb = is_callable(vm, raw).then_some(PortListener {
        callback: raw,
        doc_id,
    });
    let mut should_drain = false;
    if let Some(d) = get_this_data_mut::<MessagePortData>(vm, this)
        && let Ok(mut inner) = d.inner.try_borrow_mut()
    {
        let has_cb = cb.is_some();
        inner.onmessage = cb;
        if has_cb {
            inner.started.set(true);
            if !inner.remote_inbox.is_empty() && !inner.drain_scheduled.get() {
                inner.drain_scheduled.set(true);
                should_drain = true;
            }
        }
    }
    if should_drain && let Some(h) = this.as_handle() {
        schedule_remote_inbox_drain(vm, h)?;
    }
    Ok(js_undef())
}

fn port_start(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let mut should_drain = false;
    if let Some(d) = get_this_data::<MessagePortData>(vm, this)
        && let Ok(inner) = d.inner.try_borrow()
    {
        inner.started.set(true);
        if !inner.remote_inbox.is_empty()
            && !inner.drain_scheduled.get()
            && (inner.onmessage.is_some() || !inner.listeners.is_empty())
        {
            inner.drain_scheduled.set(true);
            should_drain = true;
        }
    }
    if should_drain && let Some(h) = this.as_handle() {
        schedule_remote_inbox_drain(vm, h)?;
    }
    Ok(js_undef())
}

fn port_close(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let port_id = get_this_data::<MessagePortData>(vm, this).and_then(|d| {
        let mut inner = d.inner.try_borrow_mut().ok()?;
        inner.closed.set(true);
        inner.remote_inbox.clear();
        Some(inner.port_id)
    });
    if let Some(pid) = port_id {
        unregister_port_by_id(vm, pid);
    }
    Ok(js_undef())
}

fn port_add_listener(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    if !read_str_arg(vm, args, 0, "event type")?.eq_ignore_ascii_case("message") {
        return Ok(js_undef());
    }
    let cb = arg(args, 1);
    if cb.is_nullish() || !crate::js::events::is_valid_listener(cb) {
        return Ok(js_undef());
    }
    let doc_id = with_bridge(vm, |s| s.active_doc).ok().flatten();
    let mut should_drain = false;
    let full = if let Some(d) = get_this_data_mut::<MessagePortData>(vm, this)
        && let Ok(mut inner) = d.inner.try_borrow_mut()
    {
        if inner.listeners.len() >= MAX_PORT_LISTENERS {
            true
        } else {
            inner.listeners.push(PortListener {
                callback: cb,
                doc_id,
            });
            if inner.started.get() && !inner.remote_inbox.is_empty() && !inner.drain_scheduled.get()
            {
                inner.drain_scheduled.set(true);
                should_drain = true;
            }
            false
        }
    } else {
        false
    };
    if full {
        return Err(range_error("MessagePort listener limit exceeded"));
    }
    if should_drain && let Some(h) = this.as_handle() {
        schedule_remote_inbox_drain(vm, h)?;
    }
    Ok(js_undef())
}

fn port_post_message(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let state = get_this_data::<MessagePortData>(vm, this).and_then(|d| {
        let inner = d.inner.try_borrow().ok()?;
        if inner.closed.get() || inner.detached.get() {
            return None;
        }
        Some((
            inner.port_id,
            inner.peer_id,
            inner.peer,
            inner.entangled_remote.get(),
        ))
    });
    let Some((port_id, peer_id, peer_opt, is_remote)) = state else {
        return Ok(js_undef());
    };
    if is_remote {
        let ser = serialize_for_transfer_with_ports(vm, arg(args, 0), arg(args, 1))?;
        with_bridge(vm, |st| {
            st.outbound_agent_messages
                .push(CrossAgentMessage::PortMessage {
                    port_id,
                    peer_id,
                    payload: ser.payload,
                    transferred_port_ids: ser.port_ids,
                    transferred_port_peers: ser.port_peers,
                });
            for buf in ser.buffered_port_messages {
                st.outbound_agent_messages
                    .push(CrossAgentMessage::PortMessage {
                        port_id: buf.port_id,
                        peer_id: buf.peer_id,
                        payload: buf.payload,
                        transferred_port_ids: buf.transferred_port_ids,
                        transferred_port_peers: buf.transferred_port_peers,
                    });
            }
        })?;
        return Ok(js_undef());
    }
    let Some(peer) = peer_opt else {
        return Ok(js_undef());
    };
    let (cloned, ports) = structured_clone_with_ports(vm, arg(args, 0), arg(args, 1))?;
    let root = ensure_message_port_queue(vm)?;
    let Some(q) = vm.host_data_mut::<MessagePortQueue>(root) else {
        return Ok(js_undef());
    };
    if q.entries.len() >= MAX_PORT_QUEUE {
        return Err(range_error("MessagePort queue limit exceeded"));
    }
    q.entries.push(PortMsgEntry {
        peer,
        data: cloned,
        ports,
    });
    let cb = vm.alloc_host_method(Box::new(deliver_port_msg))?;
    schedule_zero_delay_macrotask(vm, cb)?;
    Ok(js_undef())
}

fn deliver_port_msg(vm: &mut Vm, _this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let next = get_vm_data::<MessagePortQueueRoot>(vm)
        .copied()
        .and_then(|root| vm.host_data_mut::<MessagePortQueue>(root.0))
        .and_then(|q| {
            if q.entries.is_empty() {
                None
            } else {
                Some(q.entries.remove(0))
            }
        });
    let Some(entry) = next else {
        return Ok(js_undef());
    };
    let mark = save_gc_roots(vm);
    let peer_val = JsValue::from_handle(entry.peer);
    push_gc_root(vm, peer_val);
    push_gc_root(vm, entry.data);
    for &p in &entry.ports {
        push_gc_root(vm, JsValue::from_handle(p));
    }
    let res = deliver_port_msg_inner(vm, entry.peer, peer_val, entry.data, &entry.ports);
    restore_gc_roots(vm, mark);
    res
}

fn deliver_port_msg_inner(
    vm: &mut Vm,
    peer: Handle,
    peer_val: JsValue,
    data: JsValue,
    ports: &[Handle],
) -> EcmaResult<JsValue> {
    let Some((closed, cbs)) = vm.host_data::<MessagePortData>(peer).and_then(|d| {
        let inner = d.inner.try_borrow().ok()?;
        let mut cbs = inner.listeners.clone();
        if let Some(om) = inner.onmessage {
            cbs.insert(0, om);
        }
        Some((inner.closed.get(), cbs))
    }) else {
        return Ok(js_undef());
    };
    if closed || cbs.is_empty() {
        return Ok(js_undef());
    }
    let cb_vals: Vec<JsValue> = cbs.iter().map(|l| l.callback).collect();
    push_gc_roots(vm, &cb_vals);
    let ports_arr = alloc_array(
        vm,
        ports.iter().copied().map(JsValue::from_handle).collect(),
    )?;
    let ev = alloc_object(vm)?;
    let ev_val = JsValue::from_handle(ev);
    push_gc_root(vm, ev_val);
    let msg_type = js_str(vm, "message")?;
    define_readonly_prop(vm, ev, "type", msg_type)?;
    define_readonly_prop(vm, ev, "data", data)?;
    define_readonly_prop(vm, ev, "target", peer_val)?;
    define_readonly_prop(vm, ev, "ports", JsValue::from_handle(ports_arr))?;
    for listener in cbs {
        if crate::js::events::is_valid_listener(listener.callback) {
            let _ = with_child_frame_globals(vm, listener.doc_id, |vm| {
                crate::js::events::invoke_event_listener(vm, listener.callback, peer_val, ev_val)
            })?;
        }
    }
    Ok(js_undef())
}

#[cfg(test)]
mod tests {
    use crate::dom::parse_html_chunked;
    use crate::js::{FetchCacheMap, FrameJsRealm, JsLimits};

    #[test]
    fn message_port_delivers_as_macrotask_after_microtasks() {
        let mut dom =
            parse_html_chunked(r#"<!doctype html><html><body><div id="out"></div></body></html>"#);
        let mut realm = FrameJsRealm::new(1);
        let cache = FetchCacheMap::default();
        let limits = JsLimits::default();
        let script = r#"
            var log = [];
            var ch = new MessageChannel();
            var sentSecond = false;
            ch.port1.onmessage = function(e) {
                log.push("port:" + e.data);
                if (!sentSecond) {
                    sentSecond = true;
                    ch.port2.postMessage("second");
                    Promise.resolve().then(function() {
                        log.push("micro2");
                        document.getElementById("out").textContent = log.join(",");
                    });
                }
                document.getElementById("out").textContent = log.join(",");
            };
            ch.port2.postMessage("first");
            Promise.resolve().then(function() {
                log.push("micro");
                document.getElementById("out").textContent = log.join(",");
            });
            log.push("sync");
            document.getElementById("out").textContent = log.join(",");
        "#;
        realm
            .eval_script(
                &mut dom,
                script,
                limits,
                Some("https://app.example/"),
                None,
                &cache,
            )
            .expect("eval script");
        let out_slot = dom
            .iter_slots()
            .find(|s| s.attr("id") == Some("out"))
            .expect("#out")
            .slot_index;
        let before_tick = dom.text_content(out_slot);
        assert!(
            before_tick.starts_with("sync,micro,port:first"),
            "expected microtask before port delivery, got: {before_tick}"
        );
        let (_, tick_err) = realm.tick_frame(
            &mut dom,
            0,
            limits,
            Some("https://app.example/"),
            None,
            &cache,
        );
        assert!(tick_err.is_none(), "tick error: {tick_err:?}");
        assert_eq!(
            dom.text_content(out_slot),
            "sync,micro,port:first,micro2,port:second"
        );
    }
}
