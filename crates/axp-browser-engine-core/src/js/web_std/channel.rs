//! `MessageChannel` and `MessagePort` for `ecmar`.

use std::any::Any;
use std::cell::{Cell, RefCell};
use std::rc::Rc;

use ecmar::{EcmaResult, Handle, HostData, JsValue, Vm};

use crate::js::ecmar_rt::{
    alloc_object, arg, define_accessor, define_method, define_readonly_prop, get_this_data,
    get_this_data_mut, get_vm_data, install_host_data_object, js_null, js_str, js_undef,
    range_error, set_vm_data,
};
use crate::js::gc_roots::{push_gc_root, push_gc_roots, restore_gc_roots, save_gc_roots};

use super::abort_sched::enqueue_microtask;
use super::helpers::{is_callable, read_str_arg, register_ctor};
pub(super) use super::structured_clone::global_structured_clone;
pub(super) use super::structured_clone_de::structured_clone_with_transfer;

const MAX_PORT_QUEUE: usize = 4096;
const MAX_PORT_LISTENERS: usize = 256;
const MESSAGE_PORT_QUEUE_GLOBAL: &str = "__axp_message_port_queue";

#[derive(Default)]
struct MessagePortQueue {
    entries: Vec<(Handle, JsValue)>,
}

impl HostData for MessagePortQueue {
    fn as_any(&self) -> &dyn Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }

    fn trace(&self, visitor: &mut dyn FnMut(JsValue)) {
        for &(port, val) in &self.entries {
            visitor(JsValue::from_handle(port));
            visitor(val);
        }
    }
}

#[derive(Clone, Copy)]
struct MessagePortQueueRoot(Handle);

fn ensure_message_port_queue(vm: &mut Vm) -> EcmaResult<Handle> {
    if let Some(root) = get_vm_data::<MessagePortQueueRoot>(vm).copied() {
        return Ok(root.0);
    }
    let holder = vm.heap.alloc_object(None)?;
    vm.set_host_data(holder, Box::new(MessagePortQueue::default()))?;
    vm.set_global(MESSAGE_PORT_QUEUE_GLOBAL, JsValue::from_handle(holder));
    set_vm_data(vm, MessagePortQueueRoot(holder));
    Ok(holder)
}

#[derive(Default)]
struct MessagePortInner {
    peer: Option<Handle>,
    closed: Cell<bool>,
    onmessage: Option<JsValue>,
    listeners: Vec<JsValue>,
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
                visitor(onmessage);
            }
            for &listener in &inner.listeners {
                visitor(listener);
            }
        }
    }
}

/// Register the global `MessageChannel` constructor and delivery queue.
pub(crate) fn install_message_channel(vm: &mut Vm, window: Handle) -> EcmaResult<()> {
    let _ = ensure_message_port_queue(vm)?;
    let _ = register_ctor(vm, window, "MessageChannel", Box::new(message_channel_ctor))?;
    Ok(())
}

fn build_message_port(vm: &mut Vm) -> EcmaResult<Handle> {
    let obj = install_host_data_object(vm, vm.object_proto(), MessagePortData::default())?;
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
    let port1 = build_message_port(vm)?;
    let port2 = build_message_port(vm)?;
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
    let ch = alloc_object(vm)?;
    define_readonly_prop(vm, ch, "port1", JsValue::from_handle(port1))?;
    define_readonly_prop(vm, ch, "port2", JsValue::from_handle(port2))?;
    Ok(JsValue::from_handle(ch))
}

fn port_get_onmessage(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let cb = get_this_data::<MessagePortData>(vm, this)
        .and_then(|d| d.inner.try_borrow().ok()?.onmessage)
        .unwrap_or_else(js_null);
    Ok(cb)
}

fn port_set_onmessage(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let raw = arg(args, 0);
    let cb = is_callable(vm, raw).then_some(raw);
    if let Some(d) = get_this_data_mut::<MessagePortData>(vm, this)
        && let Ok(mut inner) = d.inner.try_borrow_mut()
    {
        inner.onmessage = cb;
    }
    Ok(js_undef())
}

fn port_start(_vm: &mut Vm, _this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    Ok(js_undef())
}

fn port_close(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    if let Some(d) = get_this_data::<MessagePortData>(vm, this)
        && let Ok(inner) = d.inner.try_borrow()
    {
        inner.closed.set(true);
    }
    Ok(js_undef())
}

fn port_add_listener(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    if !read_str_arg(vm, args, 0, "event type")?.eq_ignore_ascii_case("message") {
        return Ok(js_undef());
    }
    let cb = arg(args, 1);
    if !is_callable(vm, cb) {
        return Ok(js_undef());
    }
    let full = if let Some(d) = get_this_data_mut::<MessagePortData>(vm, this)
        && let Ok(mut inner) = d.inner.try_borrow_mut()
    {
        if inner.listeners.len() >= MAX_PORT_LISTENERS {
            true
        } else {
            inner.listeners.push(cb);
            false
        }
    } else {
        false
    };
    if full {
        return Err(range_error("MessagePort listener limit exceeded"));
    }
    Ok(js_undef())
}

fn port_post_message(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let peer = get_this_data::<MessagePortData>(vm, this).and_then(|d| {
        let inner = d.inner.try_borrow().ok()?;
        if inner.closed.get() { None } else { inner.peer }
    });
    let Some(peer) = peer else {
        return Ok(js_undef());
    };
    let cloned = structured_clone_with_transfer(vm, arg(args, 0), arg(args, 1))?;
    let root = ensure_message_port_queue(vm)?;
    let Some(q) = vm.host_data_mut::<MessagePortQueue>(root) else {
        return Ok(js_undef());
    };
    if q.entries.len() >= MAX_PORT_QUEUE {
        return Err(range_error("MessagePort queue limit exceeded"));
    }
    q.entries.push((peer, cloned));
    let cb = vm.alloc_host_method(Box::new(deliver_port_msg))?;
    enqueue_microtask(vm, cb)?;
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
    let Some((peer, data)) = next else {
        return Ok(js_undef());
    };
    let mark = save_gc_roots(vm);
    let peer_val = JsValue::from_handle(peer);
    push_gc_root(vm, peer_val);
    push_gc_root(vm, data);
    let res = deliver_port_msg_inner(vm, peer, peer_val, data);
    restore_gc_roots(vm, mark);
    res
}

fn deliver_port_msg_inner(
    vm: &mut Vm,
    peer: Handle,
    peer_val: JsValue,
    data: JsValue,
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
    push_gc_roots(vm, &cbs);
    let ev = alloc_object(vm)?;
    let ev_val = JsValue::from_handle(ev);
    push_gc_root(vm, ev_val);
    let msg_type = js_str(vm, "message")?;
    define_readonly_prop(vm, ev, "type", msg_type)?;
    define_readonly_prop(vm, ev, "data", data)?;
    define_readonly_prop(vm, ev, "target", peer_val)?;
    for cb in cbs {
        if is_callable(vm, cb) {
            let _ = vm.call_value(cb, peer_val, &[ev_val])?;
        }
    }
    Ok(js_undef())
}
