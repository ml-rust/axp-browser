//! `MessageChannel`, `MessagePort`, and bounded `structuredClone` for `ecmar`.

use std::any::Any;
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use ecmar::heap::CellRef;
use ecmar::{EcmaResult, Handle, HeapKind, HostData, JsValue, Vm};

use crate::js::ecmar_rt::{
    alloc_array, alloc_object, arg, define_accessor, define_method, define_readonly_prop, get_prop,
    get_this_data, get_this_data_mut, get_vm_data, install_host_data_object, js_null, js_str,
    js_undef, range_error, set_prop, set_vm_data, throw_dom_exception, type_error,
};
use crate::js::gc_roots::{push_gc_root, push_gc_roots, restore_gc_roots, save_gc_roots};

use super::abort_sched::enqueue_microtask;
use super::helpers::{
    alloc_array_buffer, alloc_typed_array, is_array, is_callable, object_own_keys, read_str_arg,
    register_ctor,
};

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

fn data_clone_error(vm: &mut Vm, msg: &str) -> ecmar::EcmaError {
    throw_dom_exception(vm, "DataCloneError", msg)
}

fn parse_transfer_list(vm: &mut Vm, transfer_val: JsValue) -> EcmaResult<Vec<Handle>> {
    if transfer_val.is_nullish() {
        return Ok(Vec::new());
    }
    let Some(h) = transfer_val.as_handle() else {
        return Err(type_error(
            "Transfer list must be an array of transferables.",
        ));
    };
    let items: Vec<JsValue> = if let Some(arr) = vm.heap.array(h) {
        arr.to_vec()
    } else {
        return Err(type_error(
            "Transfer list must be an array of transferables.",
        ));
    };
    let mut seen = HashSet::with_capacity(items.len());
    let mut out = Vec::with_capacity(items.len());
    for item in items {
        let Some(th) = item.as_handle() else {
            return Err(data_clone_error(vm, "Value could not be transferred."));
        };
        let Some(ab) = vm.heap.array_buffer(th) else {
            return Err(data_clone_error(
                vm,
                "Object in transfer list is not transferable.",
            ));
        };
        if ab.detached {
            return Err(data_clone_error(
                vm,
                "ArrayBuffer in transfer list is already detached.",
            ));
        }
        if !seen.insert(th) {
            return Err(data_clone_error(
                vm,
                "Duplicate transferable in transfer list.",
            ));
        }
        out.push(th);
    }
    Ok(out)
}

fn clone_array_buffer(
    vm: &mut Vm,
    handle: Handle,
    transfer_set: &HashSet<Handle>,
    memo: &mut HashMap<Handle, JsValue>,
) -> EcmaResult<JsValue> {
    if let Some(&existing) = memo.get(&handle) {
        return Ok(existing);
    }
    let detached = vm.heap.array_buffer(handle).is_some_and(|ab| ab.detached);
    if detached {
        return Err(data_clone_error(vm, "Cannot clone a detached ArrayBuffer."));
    }
    let bytes = vm
        .heap
        .array_buffer(handle)
        .map(|ab| ab.data.clone())
        .unwrap_or_default();
    if transfer_set.contains(&handle) {
        vm.detach_array_buffer(JsValue::from_handle(handle))?;
    }
    let cloned = JsValue::from_handle(alloc_array_buffer(vm, bytes)?);
    memo.insert(handle, cloned);
    Ok(cloned)
}

fn structured_clone_inner(
    vm: &mut Vm,
    val: JsValue,
    depth: usize,
    transfer_set: &HashSet<Handle>,
    memo: &mut HashMap<Handle, JsValue>,
) -> EcmaResult<JsValue> {
    if depth > 64 {
        return Err(data_clone_error(
            vm,
            "Maximum structured clone depth exceeded.",
        ));
    }
    let Some(handle) = val.as_handle() else {
        return Ok(val);
    };
    if let Some(&existing) = memo.get(&handle) {
        return Ok(existing);
    }
    match handle.kind() {
        HeapKind::String | HeapKind::BigInt => return Ok(val),
        HeapKind::Symbol => return Err(data_clone_error(vm, "Symbol could not be cloned.")),
        HeapKind::Function
        | HeapKind::NativeFn
        | HeapKind::Generator
        | HeapKind::Promise
        | HeapKind::Proxy
        | HeapKind::WeakMap
        | HeapKind::WeakSet
        | HeapKind::WeakRef => {
            return Err(data_clone_error(vm, "Value could not be cloned."));
        }
        _ => {}
    }
    if vm.heap.array_buffer(handle).is_some() {
        return clone_array_buffer(vm, handle, transfer_set, memo);
    }
    if let Some((kind, buf_handle, byte_offset, length)) = vm
        .heap
        .typed_array(handle)
        .map(|ta| (ta.kind, ta.buffer, ta.byte_offset, ta.length))
    {
        let cloned_buf_val = clone_array_buffer(vm, buf_handle, transfer_set, memo)?;
        let byte_len = length.saturating_mul(kind.byte_width());
        let slice = cloned_buf_val
            .as_handle()
            .and_then(|bh| vm.heap.buffer_bytes(bh))
            .and_then(|d| d.get(byte_offset..byte_offset.saturating_add(byte_len)))
            .map(<[u8]>::to_vec)
            .unwrap_or_default();
        let out = JsValue::from_handle(alloc_typed_array(vm, kind, slice)?);
        memo.insert(handle, out);
        return Ok(out);
    }
    if let Some(CellRef::Object(_)) = vm.heap.cell(handle)
        && vm
            .host_data::<crate::js::element::ElementHandle>(handle)
            .is_some()
    {
        return Err(data_clone_error(vm, "DOM Node could not be cloned."));
    }
    if is_array(vm, handle) {
        let items: Vec<JsValue> = vm
            .heap
            .array(handle)
            .map(|arr| arr.to_vec())
            .unwrap_or_default();
        let out_arr = alloc_array(vm, Vec::new())?;
        let out_val = JsValue::from_handle(out_arr);
        memo.insert(handle, out_val);
        let mark = save_gc_roots(vm);
        push_gc_root(vm, out_val);
        push_gc_roots(vm, &items);
        let res = (|| -> EcmaResult<()> {
            for (idx, item) in items.into_iter().enumerate() {
                let cloned = structured_clone_inner(vm, item, depth + 1, transfer_set, memo)?;
                set_prop(vm, out_arr, &idx.to_string(), cloned)?;
            }
            Ok(())
        })();
        restore_gc_roots(vm, mark);
        res?;
        return Ok(out_val);
    }
    if vm.heap.obj(handle).is_some() {
        let keys = object_own_keys(vm, handle);
        let out = alloc_object(vm)?;
        let out_val = JsValue::from_handle(out);
        memo.insert(handle, out_val);
        let mark = save_gc_roots(vm);
        push_gc_root(vm, out_val);
        let res = (|| -> EcmaResult<()> {
            for key in keys {
                let v = get_prop(vm, handle, &key)?;
                let cloned = structured_clone_inner(vm, v, depth + 1, transfer_set, memo)?;
                set_prop(vm, out, &key, cloned)?;
            }
            Ok(())
        })();
        restore_gc_roots(vm, mark);
        res?;
        return Ok(out_val);
    }
    Err(data_clone_error(vm, "Object could not be cloned."))
}

/// Perform HTML structured clone of `val`, applying `transfer_val` (if provided).
pub(crate) fn structured_clone_with_transfer(
    vm: &mut Vm,
    val: JsValue,
    transfer_val: JsValue,
) -> EcmaResult<JsValue> {
    let transfers = parse_transfer_list(vm, transfer_val)?;
    let transfer_set: HashSet<Handle> = transfers.iter().copied().collect();
    let mut memo = HashMap::new();
    let cloned = structured_clone_inner(vm, val, 0, &transfer_set, &mut memo)?;
    for th in transfers {
        if !memo.contains_key(&th) {
            let _ = vm.detach_array_buffer(JsValue::from_handle(th));
        }
    }
    Ok(cloned)
}

pub(super) fn global_structured_clone(
    vm: &mut Vm,
    _this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    let transfer = if let Some(opt_h) = arg(args, 1).as_handle()
        && matches!(opt_h.kind(), HeapKind::Object | HeapKind::Proxy)
    {
        get_prop(vm, opt_h, "transfer")?
    } else {
        js_undef()
    };
    structured_clone_with_transfer(vm, arg(args, 0), transfer)
}
