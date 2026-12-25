//! HTML-standard `window.postMessage(message, targetOriginOrOptions)` delivery and origin enforcement.

use std::any::Any;

use ecmar::{EcmaResult, Handle, HostData, JsValue, Vm};
use url::Url;

use crate::js::dom_bridge::{dispatch_window_event_obj, with_bridge};
use crate::js::ecmar_rt::{
    alloc_array, alloc_object, arg, define_method, define_readonly_prop, get_prop, get_this_data,
    get_vm_data, install_host_data_object, js_null, js_str, js_undef, pin_internal_gc_root,
    set_vm_data, throw_dom_exception, type_error,
};
use crate::js::gc_roots::{push_gc_root, restore_gc_roots, save_gc_roots};
use crate::js::iframe::child_window_store;

#[derive(Clone)]
enum PostMessageTargetOrigin {
    Any,
    Exact(String),
}

struct PostMessageEntry {
    data: JsValue,
    ports: Vec<Handle>,
    sender_origin: String,
    sender_doc: Option<(u32, u32)>,
    target_origin: PostMessageTargetOrigin,
    target_win: JsValue,
}

#[derive(Default)]
struct PostMessageQueue {
    entries: Vec<PostMessageEntry>,
}

impl HostData for PostMessageQueue {
    fn as_any(&self) -> &dyn Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }

    fn trace(&self, visitor: &mut dyn FnMut(JsValue)) {
        for entry in &self.entries {
            visitor(entry.data);
            visitor(entry.target_win);
            for &port in &entry.ports {
                visitor(JsValue::from_handle(port));
            }
        }
    }
}

#[derive(Clone, Copy)]
struct PostMessageQueueRoot(Handle);

fn ensure_post_message_queue(vm: &mut Vm) -> EcmaResult<Handle> {
    if let Some(root) = get_vm_data::<PostMessageQueueRoot>(vm).copied() {
        return Ok(root.0);
    }
    let holder = vm.heap.alloc_object(None)?;
    vm.set_host_data(holder, Box::new(PostMessageQueue::default()))?;
    pin_internal_gc_root(vm, holder);
    set_vm_data(vm, PostMessageQueueRoot(holder));
    Ok(holder)
}

/// Install the realm-scoped `window.postMessage` queue.
pub(crate) fn install_post_message_queue(vm: &mut Vm) {
    let _ = ensure_post_message_queue(vm);
}

/// Deliver a cross-agent `MessageEvent` directly into this realm's target frame.
#[allow(clippy::too_many_arguments)]
pub(crate) fn deliver_remote_message(
    vm: &mut Vm,
    target_frame_id: u64,
    source_frame_id: u64,
    source_origin: &str,
    target_origin: &str,
    payload: &crate::js::web_std::SerializedValue,
    port_ids: &[u64],
    port_peers: &[u64],
) -> EcmaResult<()> {
    let (target_doc_id, target_current_origin, source_local_doc) = with_bridge(vm, |st| {
        let doc_opt = st
            .frame_tree
            .doc_id_for_frame(target_frame_id)
            .unwrap_or(None);
        let cur_origin = st.document_origin_for(doc_opt);
        let src_local = st.frame_tree.doc_id_for_frame(source_frame_id);
        (doc_opt, cur_origin, src_local)
    })?;
    if target_origin != "*" && (target_origin == "null" || target_origin != target_current_origin) {
        return Ok(());
    }
    let target_child_gen = match target_doc_id {
        Some(doc_id) => {
            let gen_opt = with_bridge(vm, |st| st.child_frames.get(&doc_id).map(|c| c.generation))?;
            let Some(generation) = gen_opt else {
                return Ok(());
            };
            Some((doc_id, generation))
        }
        None => None,
    };
    let mark = save_gc_roots(vm);
    let res = (|| -> EcmaResult<()> {
        let data = crate::js::web_std::deserialize_value(vm, payload)?;
        push_gc_root(vm, data);
        let source = match source_local_doc {
            Some(None) => vm
                .get_global("window")
                .filter(|v| !v.is_undefined())
                .unwrap_or_else(js_null),
            Some(Some(src_doc_id)) => {
                let src_gen = with_bridge(vm, |st| {
                    st.child_frames.get(&src_doc_id).map(|c| c.generation)
                })?;
                if let Some(g) = src_gen {
                    let win = crate::js::iframe::get_or_create_child_window(vm, src_doc_id, g)?;
                    crate::js::iframe_nav::wrap_frame_window_proxy(vm, win, Some(src_doc_id))?
                } else {
                    crate::js::remote_window::get_or_create_remote_window(vm, source_frame_id)?
                }
            }
            None => crate::js::remote_window::get_or_create_remote_window(vm, source_frame_id)?,
        };
        push_gc_root(vm, source);
        let port_handles = crate::js::web_std::materialize_remote_ports(vm, port_ids, port_peers)?;
        for &p in &port_handles {
            push_gc_root(vm, JsValue::from_handle(p));
        }
        let ports_arr = alloc_array(
            vm,
            port_handles.into_iter().map(JsValue::from_handle).collect(),
        )?;
        let ev = alloc_object(vm)?;
        let ev_val = JsValue::from_handle(ev);
        push_gc_root(vm, ev_val);
        let ev_type = js_str(vm, "message")?;
        let origin_val = js_str(vm, source_origin)?;
        define_readonly_prop(vm, ev, "type", ev_type)?;
        define_readonly_prop(vm, ev, "data", data)?;
        define_readonly_prop(vm, ev, "origin", origin_val)?;
        define_readonly_prop(vm, ev, "source", source)?;
        define_readonly_prop(vm, ev, "ports", JsValue::from_handle(ports_arr))?;
        match target_child_gen {
            Some((doc_id, generation)) => {
                let _ = crate::js::iframe_lifecycle::with_child_frame_globals(
                    vm,
                    Some(doc_id),
                    |vm| dispatch_child_window_message(vm, doc_id, generation, ev_val),
                )?;
            }
            None => {
                let _ = crate::js::iframe_lifecycle::with_child_frame_globals(vm, None, |vm| {
                    dispatch_window_event_obj(vm, "message", ev_val)
                })?;
            }
        }
        Ok(())
    })();
    restore_gc_roots(vm, mark);
    res
}

fn unwrap_window_proxy(vm: &Vm, mut val: JsValue) -> JsValue {
    for _ in 0..8 {
        let Some(h) = val.as_handle() else {
            break;
        };
        if let Some(p) = vm.heap.proxy(h)
            && !p.revoked
        {
            val = p.target;
        } else {
            break;
        }
    }
    val
}

fn parse_post_message_target_origin(
    vm: &mut Vm,
    arg_val: JsValue,
    sender_origin: &str,
) -> EcmaResult<PostMessageTargetOrigin> {
    let raw_str = if arg_val.is_undefined() {
        "/".to_owned()
    } else if let Some(h) = arg_val.as_handle()
        && matches!(h.kind(), ecmar::HeapKind::Object | ecmar::HeapKind::Proxy)
    {
        let opt = vm.get_property(arg_val, "targetOrigin")?;
        if opt.is_undefined() {
            "/".to_owned()
        } else {
            vm.format_value(opt)
        }
    } else {
        vm.format_value(arg_val)
    };
    if raw_str == "*" {
        return Ok(PostMessageTargetOrigin::Any);
    }
    if raw_str == "/" {
        return Ok(PostMessageTargetOrigin::Exact(sender_origin.to_owned()));
    }
    let Ok(parsed) = Url::parse(&raw_str) else {
        return Err(throw_dom_exception(
            vm,
            "SyntaxError",
            &format!("Failed to execute 'postMessage': Invalid target origin '{raw_str}'."),
        ));
    };
    let origin = parsed.origin();
    if !origin.is_tuple() {
        return Err(throw_dom_exception(
            vm,
            "SyntaxError",
            &format!("Failed to execute 'postMessage': Invalid target origin '{raw_str}'."),
        ));
    }
    Ok(PostMessageTargetOrigin::Exact(origin.ascii_serialization()))
}

fn resolve_post_message_source(
    vm: &mut Vm,
    sender_doc: Option<(u32, u32)>,
    sender_origin: &str,
    deliver_to_child: bool,
) -> EcmaResult<JsValue> {
    match sender_doc {
        Some((s_doc, s_gen)) => {
            let alive_same_origin = with_bridge(vm, |st| {
                st.child_frames
                    .get(&s_doc)
                    .filter(|c| c.generation == s_gen)
                    .is_some_and(|_| st.document_origin_for(Some(s_doc)) == sender_origin)
            })?;
            if !alive_same_origin {
                return Ok(js_null());
            }
            let child_win = crate::js::iframe::get_or_create_child_window(vm, s_doc, s_gen)?;
            crate::js::iframe_nav::wrap_frame_window_proxy(vm, child_win, Some(s_doc))
        }
        None => {
            let root_origin = with_bridge(vm, |st| st.document_origin_for(None))?;
            if root_origin != sender_origin {
                return Ok(js_null());
            }
            let Some(root_win) = vm.get_global("window").and_then(|v| v.as_handle()) else {
                return Ok(js_null());
            };
            if deliver_to_child {
                crate::js::iframe_nav::wrap_frame_window_proxy(vm, root_win, None)
            } else {
                Ok(JsValue::from_handle(root_win))
            }
        }
    }
}

fn dispatch_child_window_message(
    vm: &mut Vm,
    doc_id: u32,
    generation: u32,
    ev_val: JsValue,
) -> EcmaResult<()> {
    let win_handle = crate::js::iframe::get_or_create_child_window(vm, doc_id, generation)?;
    let win_val = JsValue::from_handle(win_handle);
    if let Ok(handler) = get_prop(vm, win_handle, "onmessage")
        && handler.as_handle().is_some_and(|ch| {
            matches!(
                vm.heap.cell(ch),
                Some(ecmar::heap::CellRef::Function(_) | ecmar::heap::CellRef::NativeFn(_))
            )
        })
    {
        let _ = vm.call_value(handler, win_val, &[ev_val])?;
    }
    let listeners: Vec<JsValue> = child_window_store(vm)
        .and_then(|s| s.listeners.get(&(doc_id, generation)))
        .map(|list| {
            list.iter()
                .filter(|l| !l.is_document && l.event_type == "message")
                .map(|l| l.callback)
                .collect()
        })
        .unwrap_or_default();
    for cb in listeners {
        let _ = vm.call_value(cb, win_val, &[ev_val])?;
    }
    Ok(())
}

fn deliver_next_post_message(
    vm: &mut Vm,
    _this: JsValue,
    _args: &[JsValue],
) -> EcmaResult<JsValue> {
    let next = get_vm_data::<PostMessageQueueRoot>(vm)
        .copied()
        .and_then(|root| vm.host_data_mut::<PostMessageQueue>(root.0))
        .and_then(|store| {
            if store.entries.is_empty() {
                None
            } else {
                Some(store.entries.remove(0))
            }
        });
    let Some(entry) = next else {
        return Ok(js_undef());
    };
    let mark = save_gc_roots(vm);
    push_gc_root(vm, entry.data);
    push_gc_root(vm, entry.target_win);
    for &port in &entry.ports {
        push_gc_root(vm, JsValue::from_handle(port));
    }
    let res = (|| -> EcmaResult<JsValue> {
        let raw_target = unwrap_window_proxy(vm, entry.target_win);
        let target_child = raw_target
            .as_handle()
            .and_then(|h| vm.host_data::<crate::js::iframe::ChildWindowHandle>(h))
            .map(|cw| (cw.doc_id, cw.generation));
        let target_current_origin = match target_child {
            Some((doc_id, generation)) => {
                let Some(origin) = with_bridge(vm, |st| {
                    st.child_frames
                        .get(&doc_id)
                        .filter(|c| c.generation == generation)
                        .map(|_| st.document_origin_for(Some(doc_id)))
                })?
                else {
                    return Ok(js_undef());
                };
                origin
            }
            None => with_bridge(vm, |st| st.document_origin_for(None))?,
        };
        if let PostMessageTargetOrigin::Exact(ref expected) = entry.target_origin
            && (expected == "null" || expected != &target_current_origin)
        {
            return Ok(js_undef());
        }
        let source = resolve_post_message_source(
            vm,
            entry.sender_doc,
            &entry.sender_origin,
            target_child.is_some(),
        )?;
        push_gc_root(vm, source);
        let ports_arr = alloc_array(
            vm,
            entry
                .ports
                .iter()
                .copied()
                .map(JsValue::from_handle)
                .collect(),
        )?;
        let ev = alloc_object(vm)?;
        let ev_val = JsValue::from_handle(ev);
        push_gc_root(vm, ev_val);
        let ev_type = js_str(vm, "message")?;
        let origin_val = js_str(vm, &entry.sender_origin)?;
        define_readonly_prop(vm, ev, "type", ev_type)?;
        define_readonly_prop(vm, ev, "data", entry.data)?;
        define_readonly_prop(vm, ev, "origin", origin_val)?;
        define_readonly_prop(vm, ev, "source", source)?;
        define_readonly_prop(vm, ev, "ports", JsValue::from_handle(ports_arr))?;
        match target_child {
            Some((doc_id, generation)) => {
                let _ = crate::js::iframe_lifecycle::with_child_frame_globals(
                    vm,
                    Some(doc_id),
                    |vm| dispatch_child_window_message(vm, doc_id, generation, ev_val),
                )?;
            }
            None => {
                let _ = crate::js::iframe_lifecycle::with_child_frame_globals(vm, None, |vm| {
                    dispatch_window_event_obj(vm, "message", ev_val)
                })?;
            }
        }
        Ok(js_undef())
    })();
    restore_gc_roots(vm, mark);
    res
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum StreamKind {
    Readable,
    Writable,
    Transform,
}

struct TransferredStreamHandle(JsValue);

impl HostData for TransferredStreamHandle {
    fn as_any(&self) -> &dyn Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }

    fn trace(&self, visitor: &mut dyn FnMut(JsValue)) {
        visitor(self.0);
    }
}

fn stream_kind(vm: &mut Vm, h: Handle) -> Option<StreamKind> {
    let val = JsValue::from_handle(h);
    let has_locked = vm
        .get_property(val, "locked")
        .is_ok_and(|v| !v.is_undefined());
    if has_locked {
        if vm
            .get_property(val, "getReader")
            .is_ok_and(|v| !v.is_undefined())
        {
            return Some(StreamKind::Readable);
        }
        if vm
            .get_property(val, "getWriter")
            .is_ok_and(|v| !v.is_undefined())
        {
            return Some(StreamKind::Writable);
        }
        return None;
    }
    let readable = vm
        .get_property(val, "readable")
        .ok()
        .and_then(|v| v.as_handle());
    let writable = vm
        .get_property(val, "writable")
        .ok()
        .and_then(|v| v.as_handle());
    if let (Some(r), Some(w)) = (readable, writable)
        && stream_kind(vm, r) == Some(StreamKind::Readable)
        && stream_kind(vm, w) == Some(StreamKind::Writable)
    {
        return Some(StreamKind::Transform);
    }
    None
}

fn bind_to_obj(vm: &mut Vm, func: JsValue, target: Handle) -> EcmaResult<JsValue> {
    let bind_fn = vm.get_property(func, "bind")?;
    vm.call_value(bind_fn, func, &[JsValue::from_handle(target)])
}

fn ensure_stream_unlocked(vm: &mut Vm, stream: Handle, label: &str) -> EcmaResult<()> {
    let locked = vm.get_property(JsValue::from_handle(stream), "locked")?;
    if vm.is_truthy(locked) {
        return Err(throw_dom_exception(
            vm,
            "DataCloneError",
            &format!("Failed to execute 'postMessage': Cannot transfer a locked {label}."),
        ));
    }
    Ok(())
}

fn transfer_read_fulfilled(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let ctrl = get_this_data::<TransferredStreamHandle>(vm, this)
        .ok_or_else(|| type_error("invalid transferred controller"))?
        .0;
    let res = arg(args, 0);
    let done = vm.get_property(res, "done")?;
    if vm.is_truthy(done) {
        let close_fn = vm.get_property(ctrl, "close")?;
        let _ = vm.call_value(close_fn, ctrl, &[])?;
    } else {
        let val = vm.get_property(res, "value")?;
        let enqueue_fn = vm.get_property(ctrl, "enqueue")?;
        let _ = vm.call_value(enqueue_fn, ctrl, &[val])?;
    }
    Ok(js_undef())
}

fn transfer_read_rejected(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let ctrl = get_this_data::<TransferredStreamHandle>(vm, this)
        .ok_or_else(|| type_error("invalid transferred controller"))?
        .0;
    let err_fn = vm.get_property(ctrl, "error")?;
    let _ = vm.call_value(err_fn, ctrl, &[arg(args, 0)])?;
    Ok(js_undef())
}

fn transfer_readable_pull(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let reader = get_this_data::<TransferredStreamHandle>(vm, this)
        .ok_or_else(|| type_error("invalid transferred ReadableStream source"))?
        .0;
    let ctrl = arg(args, 0);
    let read_fn = vm.get_property(reader, "read")?;
    let promise = vm.call_value(read_fn, reader, &[])?;
    let ctx = install_host_data_object(vm, vm.object_proto(), TransferredStreamHandle(ctrl))?;
    let fulfill_raw = vm.alloc_host_method(Box::new(transfer_read_fulfilled))?;
    let reject_raw = vm.alloc_host_method(Box::new(transfer_read_rejected))?;
    let on_fulfilled = bind_to_obj(vm, fulfill_raw, ctx)?;
    let on_rejected = bind_to_obj(vm, reject_raw, ctx)?;
    let then_fn = vm.get_property(promise, "then")?;
    vm.call_value(then_fn, promise, &[on_fulfilled, on_rejected])
}

fn transfer_readable_cancel(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let reader = get_this_data::<TransferredStreamHandle>(vm, this)
        .ok_or_else(|| type_error("invalid transferred ReadableStream source"))?
        .0;
    let cancel_fn = vm.get_property(reader, "cancel")?;
    vm.call_value(cancel_fn, reader, &[arg(args, 0)])
}

fn transfer_readable_stream(vm: &mut Vm, orig: Handle) -> EcmaResult<JsValue> {
    ensure_stream_unlocked(vm, orig, "ReadableStream")?;
    let get_reader = vm.get_property(JsValue::from_handle(orig), "getReader")?;
    let reader = vm.call_value(get_reader, JsValue::from_handle(orig), &[])?;
    let source = install_host_data_object(vm, vm.object_proto(), TransferredStreamHandle(reader))?;
    let pull_raw = vm.alloc_host_method(Box::new(transfer_readable_pull))?;
    let cancel_raw = vm.alloc_host_method(Box::new(transfer_readable_cancel))?;
    let pull_bound = bind_to_obj(vm, pull_raw, source)?;
    let cancel_bound = bind_to_obj(vm, cancel_raw, source)?;
    let _ = vm.set_property(JsValue::from_handle(source), "pull", pull_bound);
    let _ = vm.set_property(JsValue::from_handle(source), "cancel", cancel_bound);
    let ctor = vm
        .get_global("ReadableStream")
        .ok_or_else(|| type_error("ReadableStream constructor missing"))?;
    vm.call_value(ctor, js_undef(), &[JsValue::from_handle(source)])
}

fn transfer_writable_stream(vm: &mut Vm, orig: Handle) -> EcmaResult<JsValue> {
    ensure_stream_unlocked(vm, orig, "WritableStream")?;
    let get_writer = vm.get_property(JsValue::from_handle(orig), "getWriter")?;
    let writer = vm.call_value(get_writer, JsValue::from_handle(orig), &[])?;
    let sink = install_host_data_object(vm, vm.object_proto(), TransferredStreamHandle(writer))?;
    define_method(
        vm,
        sink,
        "write",
        Box::new(|vm, this, args| {
            let w = get_this_data::<TransferredStreamHandle>(vm, this)
                .ok_or_else(|| type_error("invalid transferred WritableStream sink"))?
                .0;
            let write_fn = vm.get_property(w, "write")?;
            vm.call_value(write_fn, w, &[arg(args, 0)])
        }),
    )?;
    define_method(
        vm,
        sink,
        "close",
        Box::new(|vm, this, _| {
            let w = get_this_data::<TransferredStreamHandle>(vm, this)
                .ok_or_else(|| type_error("invalid transferred WritableStream sink"))?
                .0;
            let close_fn = vm.get_property(w, "close")?;
            vm.call_value(close_fn, w, &[])
        }),
    )?;
    define_method(
        vm,
        sink,
        "abort",
        Box::new(|vm, this, args| {
            let w = get_this_data::<TransferredStreamHandle>(vm, this)
                .ok_or_else(|| type_error("invalid transferred WritableStream sink"))?
                .0;
            let abort_fn = vm.get_property(w, "abort")?;
            vm.call_value(abort_fn, w, &[arg(args, 0)])
        }),
    )?;
    let ctor = vm
        .get_global("WritableStream")
        .ok_or_else(|| type_error("WritableStream constructor missing"))?;
    vm.call_value(ctor, js_undef(), &[JsValue::from_handle(sink)])
}

fn transfer_transform_stream(vm: &mut Vm, orig: Handle) -> EcmaResult<JsValue> {
    let orig_val = JsValue::from_handle(orig);
    let r = vm
        .get_property(orig_val, "readable")?
        .as_handle()
        .ok_or_else(|| type_error("TransformStream readable missing"))?;
    let w = vm
        .get_property(orig_val, "writable")?
        .as_handle()
        .ok_or_else(|| type_error("TransformStream writable missing"))?;
    ensure_stream_unlocked(vm, r, "ReadableStream")?;
    ensure_stream_unlocked(vm, w, "WritableStream")?;
    let new_r = transfer_readable_stream(vm, r)?;
    let new_w = transfer_writable_stream(vm, w)?;
    let proto = vm
        .get_global("TransformStream")
        .and_then(|ctor| vm.get_property(ctor, "prototype").ok())
        .and_then(|p| p.as_handle())
        .or_else(|| vm.object_proto());
    let obj = vm.heap.alloc_object(proto)?;
    define_readonly_prop(vm, obj, "readable", new_r)?;
    define_readonly_prop(vm, obj, "writable", new_w)?;
    Ok(JsValue::from_handle(obj))
}

fn transfer_stream(vm: &mut Vm, orig: Handle, kind: StreamKind) -> EcmaResult<JsValue> {
    match kind {
        StreamKind::Readable => transfer_readable_stream(vm, orig),
        StreamKind::Writable => transfer_writable_stream(vm, orig),
        StreamKind::Transform => transfer_transform_stream(vm, orig),
    }
}

fn transfer_list_contains(vm: &mut Vm, transfer_val: JsValue, target: Handle) -> bool {
    let Some(list_h) = transfer_val.as_handle() else {
        return false;
    };
    let len = vm
        .get_property(JsValue::from_handle(list_h), "length")
        .map(|v| vm.to_number(v))
        .unwrap_or(0.0);
    if !len.is_finite() || len <= 0.0 {
        return false;
    }
    let count = (len as usize).min(1024);
    for idx in 0..count {
        if let Ok(item) = get_prop(vm, list_h, &idx.to_string())
            && item.as_handle() == Some(target)
        {
            return true;
        }
    }
    false
}

fn remove_one_from_transfer_list(
    vm: &mut Vm,
    transfer_val: JsValue,
    target: Handle,
) -> EcmaResult<JsValue> {
    let Some(list_h) = transfer_val.as_handle() else {
        return Ok(js_undef());
    };
    let len = vm
        .get_property(JsValue::from_handle(list_h), "length")
        .map(|v| vm.to_number(v))
        .unwrap_or(0.0);
    if !len.is_finite() || len <= 0.0 {
        return Ok(js_undef());
    }
    let count = (len as usize).min(1024);
    let mut kept = Vec::with_capacity(count.saturating_sub(1));
    let mut removed = false;
    for idx in 0..count {
        let item = get_prop(vm, list_h, &idx.to_string())?;
        if !removed && item.as_handle() == Some(target) {
            removed = true;
            continue;
        }
        kept.push(item);
    }
    if kept.is_empty() {
        Ok(js_undef())
    } else {
        Ok(JsValue::from_handle(alloc_array(vm, kept)?))
    }
}

/// Native `window.postMessage(data, targetOriginOrOptions, transfer?)` scheduling async message delivery.
pub(crate) fn window_post_message(
    vm: &mut Vm,
    this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    let (sender_doc, sender_origin) = with_bridge(vm, |state| {
        let sender_doc = state.active_doc.and_then(|doc_id| {
            state
                .child_frames
                .get(&doc_id)
                .map(|c| (doc_id, c.generation))
        });
        let origin = state.active_document_origin();
        (sender_doc, origin)
    })?;
    let second = arg(args, 1);
    let target_origin = parse_post_message_target_origin(vm, second, &sender_origin)?;
    let transfer_val = if let Some(h) = second.as_handle()
        && matches!(h.kind(), ecmar::HeapKind::Object | ecmar::HeapKind::Proxy)
    {
        vm.get_property(second, "transfer")?
    } else {
        arg(args, 2)
    };
    let raw_msg = arg(args, 0);
    let stream_transfer = raw_msg.as_handle().and_then(|h| {
        transfer_list_contains(vm, transfer_val, h)
            .then(|| stream_kind(vm, h).map(|kind| (h, kind)))
            .flatten()
    });
    let (data, ports) = if let Some((sh, kind)) = stream_transfer {
        // Bridge and lock the stream before structured_clone_with_ports parses the transfer list,
        // otherwise parse_transfer_list locks it first and transfer_stream throws locked-stream.
        let transferred = transfer_stream(vm, sh, kind)?;
        let mark = save_gc_roots(vm);
        push_gc_root(vm, transferred);
        let remaining_res = remove_one_from_transfer_list(vm, transfer_val, sh)
            .and_then(|rem| crate::js::web_std::structured_clone_with_ports(vm, js_undef(), rem));
        restore_gc_roots(vm, mark);
        let (_, ports) = remaining_res?;
        (transferred, ports)
    } else {
        crate::js::web_std::structured_clone_with_ports(vm, raw_msg, transfer_val)?
    };
    let target_win = if this.as_handle().is_some() {
        this
    } else {
        vm.get_global("window").unwrap_or_else(js_undef)
    };
    let root = ensure_post_message_queue(vm)?;
    if let Some(store) = vm.host_data_mut::<PostMessageQueue>(root) {
        store.entries.push(PostMessageEntry {
            data,
            ports,
            sender_origin,
            sender_doc,
            target_origin,
            target_win,
        });
    }
    let cb = vm.alloc_host_method(Box::new(deliver_next_post_message))?;
    let (id, max_timers) = with_bridge(vm, |state| {
        state.next_timer_id = state.next_timer_id.saturating_add(1);
        (state.next_timer_id, state.limits.max_timers)
    })?;
    let _ = crate::js::web_apis::push_host_timer(
        vm,
        crate::js::web_apis::TimerEntry {
            id,
            delay_ms: 0,
            interval_ms: None,
            nesting_level: 0,
            callback: cb,
            doc_id: None,
        },
        max_timers,
    );
    Ok(js_undef())
}

#[cfg(test)]
mod tests {
    use crate::dom::parse_html_chunked;
    use crate::js::{FetchCacheMap, FrameJsRealm, JsLimits};

    fn eval_and_tick(script: &str, base_url: &str, ticks: usize) -> String {
        let mut dom =
            parse_html_chunked(r#"<!doctype html><html><body><div id="out"></div></body></html>"#);
        let mut realm = FrameJsRealm::new(1);
        let cache = FetchCacheMap::default();
        let limits = JsLimits::default();
        realm
            .eval_script(&mut dom, script, limits, Some(base_url), None, &cache)
            .expect("initial script");
        for _ in 0..ticks {
            let (_, tick_err) =
                realm.tick_frame(&mut dom, 50, limits, Some(base_url), None, &cache);
            assert!(tick_err.is_none(), "tick error: {tick_err:?}");
        }
        let out_slot = dom
            .iter_slots()
            .find(|s| s.attr("id") == Some("out"))
            .expect("#out");
        dom.text_content(out_slot.slot_index)
    }

    #[test]
    fn post_message_target_origin_rules_and_options_object() {
        let script = r#"
            var log = [];
            window.addEventListener("message", function(e) {
                log.push(e.data + "@" + e.origin + ":" + (e.source === window));
                document.getElementById("out").textContent = log.join("|");
            });
            try {
                window.postMessage("bad", "not a url");
                log.push("NO_THROW");
            } catch (err) {
                log.push("ERR:" + (err instanceof DOMException) + ":" + err.name);
            }
            try {
                window.postMessage("bad_opt", { targetOrigin: "://bad" });
                log.push("NO_THROW_OPT");
            } catch (err) {
                log.push("ERR_OPT:" + (err instanceof DOMException) + ":" + err.name);
            }
            window.postMessage("star", "*");
            window.postMessage("slash", "/");
            window.postMessage("default");
            window.postMessage("opt_default", {});
            window.postMessage("opt_exact", { targetOrigin: "https://app.example" });
            window.postMessage("wrong", "https://other.example");
            window.postMessage("opt_wrong", { targetOrigin: "https://other.example" });
            document.getElementById("out").textContent = log.join("|");
        "#;
        let out = eval_and_tick(script, "https://app.example/page", 5);
        assert_eq!(
            out,
            "ERR:true:SyntaxError|ERR_OPT:true:SyntaxError|\
             star@https://app.example:true|\
             slash@https://app.example:true|\
             default@https://app.example:true|\
             opt_default@https://app.example:true|\
             opt_exact@https://app.example:true"
        );
    }

    #[test]
    fn post_message_removed_and_navigated_sender_yields_null_source() {
        let mut dom = parse_html_chunked(
            r#"<!doctype html><html><body><div id="out"></div><iframe id="f1"></iframe><iframe id="f2"></iframe></body></html>"#,
        );
        let f1 = dom
            .iter_slots()
            .find(|s| s.attr("id") == Some("f1"))
            .expect("#f1");
        let (f1_slot, f1_gen) = (f1.slot_index, f1.generation);
        let f2 = dom
            .iter_slots()
            .find(|s| s.attr("id") == Some("f2"))
            .expect("#f2");
        let (f2_slot, f2_gen) = (f2.slot_index, f2.generation);

        let mut realm = FrameJsRealm::new(1);
        let cache = FetchCacheMap::default();
        let limits = JsLimits::default();
        let base = Some("https://app.example/page");
        realm
            .eval_script(
                &mut dom,
                r#"
                    var log = [];
                    window.addEventListener("message", function(e) {
                        log.push(e.data + "@" + e.origin + ":" + (e.source === null ? "null" : "win"));
                        document.getElementById("out").textContent = log.join("|");
                    });
                "#,
                limits,
                base,
                None,
                &cache,
            )
            .expect("setup listener");

        let mut c1 = crate::js::iframe::ChildFrameDoc::about_blank(f1_gen);
        c1.url = "https://child1.example/a".to_owned();
        let mut c2 = crate::js::iframe::ChildFrameDoc::about_blank(f2_gen);
        c2.url = "https://child2.example/a".to_owned();
        let mut children = std::collections::HashMap::new();
        children.insert(f1_slot, c1);
        children.insert(f2_slot, c2);
        realm.pending_child_frames = Some(children);

        let (_, err1) = realm.run_child_iframe(
            &mut dom,
            f1_slot,
            f1_gen,
            &[r#"parent.postMessage("from-removed", "*");"#.to_owned()],
            &[],
            limits,
            base,
            None,
            &cache,
        );
        assert!(err1.is_none(), "f1 script error: {err1:?}");
        let (_, err2) = realm.run_child_iframe(
            &mut dom,
            f2_slot,
            f2_gen,
            &[r#"parent.postMessage("from-navigated", "*");"#.to_owned()],
            &[],
            limits,
            base,
            None,
            &cache,
        );
        assert!(err2.is_none(), "f2 script error: {err2:?}");

        // Remove f1 and navigate f2 to a different origin before message delivery.
        let mut updated = realm.pending_child_frames.take().unwrap_or_default();
        updated.remove(&f1_slot);
        if let Some(c2) = updated.get_mut(&f2_slot) {
            c2.url = "https://child2-other.example/b".to_owned();
        }
        realm.pending_child_frames = Some(updated);

        for _ in 0..4 {
            let (_, tick_err) = realm.tick_frame(&mut dom, 50, limits, base, None, &cache);
            assert!(tick_err.is_none(), "tick error: {tick_err:?}");
        }
        let out_slot = dom
            .iter_slots()
            .find(|s| s.attr("id") == Some("out"))
            .expect("#out");
        let out = dom.text_content(out_slot.slot_index);
        assert!(
            out.contains("from-removed@https://child1.example:null"),
            "removed iframe sender must have null source: {out}"
        );
        assert!(
            out.contains("from-navigated@https://child2.example:null"),
            "navigated iframe sender must have null source: {out}"
        );
    }

    #[test]
    fn post_message_preserves_transferred_readable_stream() {
        let script = r#"
            var rs = new ReadableStream({
                start: function(c) { c.enqueue("x"); c.enqueue("y"); c.close(); }
            });
            window.addEventListener("message", function(e) {
                var ok = (e.data !== rs)
                    && (e.data instanceof ReadableStream)
                    && rs.locked === true
                    && e.data.locked === false;
                var reader = e.data.getReader();
                var chunks = [];
                reader.read().then(function(r1) {
                    chunks.push(r1.value);
                    return reader.read();
                }).then(function(r2) {
                    chunks.push(r2.value);
                    return reader.read();
                }).then(function(r3) {
                    document.getElementById("out").textContent =
                        ok + ":" + chunks.join(",") + ":" + r3.done;
                });
            });
            window.postMessage(rs, "*", [rs]);
        "#;
        let out = eval_and_tick(script, "https://app.example/page", 8);
        assert_eq!(out, "true:x,y:true");
    }

    #[test]
    fn post_message_locked_stream_throws_data_clone_error() {
        let script = r#"
            var rs = new ReadableStream();
            rs.getReader();
            try {
                window.postMessage(rs, "*", [rs]);
                document.getElementById("out").textContent = "NO_THROW";
            } catch (err) {
                document.getElementById("out").textContent = err.name;
            }
        "#;
        let out = eval_and_tick(script, "https://app.example/page", 2);
        assert_eq!(out, "DataCloneError");
    }
}
