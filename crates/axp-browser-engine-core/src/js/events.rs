//! W3C 3-phase DOM event propagation (capture -> target -> bubble) and `contentEditable`.

use std::any::Any;
use std::borrow::Cow;
use std::collections::HashMap;

use ecmar::{EcmaResult, Handle, HeapKind, HostData, JsValue, Vm};

use crate::dom::NO_NODE;
use crate::js::dom_bridge::{check_string_limit, get_cached_element_wrapper, with_bridge};
use crate::js::ecmar_rt::{
    arg, get_prop, get_vm_data, get_vm_data_mut, js_bool, js_null, js_undef, pin_internal_gc_root,
    range_error, type_error,
};
use crate::js::element::{
    ElementHandle, make_element_object, read_element_handle, require_live_handle,
};
use crate::js::event_ctors::{
    EVENT_PHASE_NONE, build_dispatched_event_object, event_flags, finalize_in_place_event,
    has_event_state, prepare_in_place_event, set_event_cursor, sync_source_event,
};
pub(crate) use crate::js::event_ctors::{document_create_event, install_event_constructors};
use crate::js::events_plain::{
    plain_add_event_listener, plain_dispatch_event, plain_remove_event_listener,
};
use crate::js::gc_roots::{push_gc_root, restore_gc_roots, save_gc_roots};
use crate::js::iframe::{get_or_create_child_document, get_or_create_child_window, with_doc_dom};
use crate::js::iframe_lifecycle::{restore_window_globals, swap_window_globals};
use crate::js::iframe_nav::wrap_frame_window_proxy;
use crate::js::web_apis::arg_str_cow;

const MAX_PARENT_HOPS: usize = 512;
const EVENT_PHASE_CAPTURING: u8 = 1;
pub(super) const EVENT_PHASE_AT_TARGET: u8 = 2;
const EVENT_PHASE_BUBBLING: u8 = 3;

type HandleKey = (Option<u32>, u32, u32);

#[inline]
fn handle_key(h: &ElementHandle) -> HandleKey {
    (h.doc_id, h.slot, h.generation)
}

/// One registered JS event listener tied to a generational DOM slot.
#[derive(Clone)]
pub(crate) struct ListenerEntry {
    pub(crate) id: u64,
    pub(crate) event_type: String,
    pub(crate) capture: bool,
    pub(crate) once: bool,
    pub(crate) callback: JsValue,
}

/// GC-traced backing table keeping registered listener callbacks alive across sweeps.
#[derive(Default)]
struct ListenerGcRoots {
    callbacks: HashMap<u64, JsValue>,
}

impl HostData for ListenerGcRoots {
    fn as_any(&self) -> &dyn Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }

    fn trace(&self, visitor: &mut dyn FnMut(JsValue)) {
        for &cb in self.callbacks.values() {
            visitor(cb);
        }
    }
}

/// Event listener registry stored inside `Vm` host state.
#[derive(Default)]
pub(crate) struct ListenerStore {
    pub(crate) next_id: u64,
    by_handle: HashMap<HandleKey, Vec<ListenerEntry>>,
    id_to_handle: HashMap<u64, HandleKey>,
    total_count: usize,
    capture_count: usize,
    gc_root: Option<Handle>,
}

fn ensure_listener_gc_root(vm: &mut Vm) -> EcmaResult<Handle> {
    if let Some(root) = get_vm_data::<ListenerStore>(vm).and_then(|s| s.gc_root) {
        return Ok(root);
    }
    let holder = vm.heap.alloc_object(None)?;
    vm.set_host_data(holder, Box::new(ListenerGcRoots::default()))?;
    pin_internal_gc_root(vm, holder);
    if let Some(store) = get_vm_data_mut::<ListenerStore>(vm) {
        store.gc_root = Some(holder);
    }
    Ok(holder)
}

fn is_callable(val: JsValue) -> bool {
    val.as_handle().is_some_and(|h| {
        matches!(
            h.kind(),
            HeapKind::Function | HeapKind::NativeFn | HeapKind::Proxy
        )
    })
}

pub(super) fn parse_listener_options(vm: &mut Vm, val: JsValue) -> (bool, bool) {
    if let Some(obj) = val.as_handle() {
        let capture = get_prop(vm, obj, "capture").is_ok_and(|v| vm.is_truthy(v));
        let once = get_prop(vm, obj, "once").is_ok_and(|v| vm.is_truthy(v));
        return (capture, once);
    }
    (vm.is_truthy(val), false)
}

pub(super) fn parse_dispatch_event_args(
    vm: &mut Vm,
    args: &[JsValue],
) -> EcmaResult<(String, bool, bool, bool, Option<Handle>)> {
    let first = arg(args, 0);
    let source_obj = first.as_handle();
    let (event_type, bubbles, cancelable, composed) = match source_obj {
        Some(obj) => {
            let type_val = get_prop(vm, obj, "type")?;
            let name = vm.format_value(type_val);
            let bubbles = get_prop(vm, obj, "bubbles").is_ok_and(|v| vm.is_truthy(v));
            let cancelable = get_prop(vm, obj, "cancelable").is_ok_and(|v| vm.is_truthy(v));
            let composed = get_prop(vm, obj, "composed").is_ok_and(|v| vm.is_truthy(v));
            (name, bubbles, cancelable, composed)
        }
        None => (vm.format_value(first), false, false, false),
    };
    Ok((event_type, bubbles, cancelable, composed, source_obj))
}

pub(super) fn enter_dispatch(vm: &mut Vm) -> EcmaResult<()> {
    let entered = with_bridge(vm, |state| {
        if state.event_dispatch_depth >= state.limits.max_event_dispatch_depth {
            return false;
        }
        state.event_dispatch_depth = state.event_dispatch_depth.saturating_add(1);
        true
    })?;
    if !entered {
        return Err(range_error("event dispatch re-entrancy depth exceeded"));
    }
    Ok(())
}

pub(super) fn exit_dispatch(vm: &mut Vm) {
    let _ = with_bridge(vm, |state| {
        state.event_dispatch_depth = state.event_dispatch_depth.saturating_sub(1);
    });
}

/// Remove every DOM event listener and GC root belonging to child iframe `doc_id`.
pub(crate) fn remove_doc_listeners(vm: &mut Vm, doc_id: u32) {
    let (removed_ids, root) = {
        let Some(store) = get_vm_data_mut::<ListenerStore>(vm) else {
            return;
        };
        let mut ids = Vec::new();
        let mut removed_capture = 0usize;
        store.by_handle.retain(|key, list| {
            if key.0 == Some(doc_id) {
                removed_capture =
                    removed_capture.saturating_add(list.iter().filter(|e| e.capture).count());
                ids.extend(list.iter().map(|e| e.id));
                false
            } else {
                true
            }
        });
        for &id in &ids {
            store.id_to_handle.remove(&id);
        }
        store.total_count = store.total_count.saturating_sub(ids.len());
        store.capture_count = store.capture_count.saturating_sub(removed_capture);
        (ids, store.gc_root)
    };
    if let Some(root) = root
        && !removed_ids.is_empty()
        && let Some(roots) = vm.host_data_mut::<ListenerGcRoots>(root)
    {
        for id in removed_ids {
            roots.callbacks.remove(&id);
        }
    }
}

/// Register a DOM event listener on a resolved `ElementHandle` (including `Document`).
pub(crate) fn add_handle_listener(
    vm: &mut Vm,
    handle: ElementHandle,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    let (max_string, max_total, max_per_el) = with_bridge(vm, |state| {
        (
            state.limits.max_string_bytes,
            state.limits.max_event_listeners,
            state.limits.max_event_listeners_per_element,
        )
    })?;
    let event_type = arg_str_cow(vm, args, 0);
    check_string_limit(&event_type, max_string, "event type")?;
    let callback = arg(args, 1);
    if callback.is_nullish() {
        return Ok(js_undef());
    }
    if !is_valid_listener(callback) {
        return Err(type_error("addEventListener requires a callable listener"));
    }
    let event_type = event_type.into_owned();
    let (capture, once) = parse_listener_options(vm, arg(args, 2));
    let root = ensure_listener_gc_root(vm)?;
    let store =
        get_vm_data_mut::<ListenerStore>(vm).ok_or_else(|| type_error("listener store missing"))?;
    if store.total_count >= max_total {
        return Err(range_error("maximum total event listeners exceeded"));
    }
    let key = handle_key(&handle);
    let list = store.by_handle.entry(key).or_default();
    if list.len() >= max_per_el {
        return Err(range_error("maximum event listeners per element exceeded"));
    }
    let id = store.next_id.wrapping_add(1);
    store.next_id = id;
    list.push(ListenerEntry {
        id,
        event_type,
        capture,
        once,
        callback,
    });
    store.id_to_handle.insert(id, key);
    store.total_count = store.total_count.saturating_add(1);
    if capture {
        store.capture_count = store.capture_count.saturating_add(1);
    }
    if let Some(roots) = vm.host_data_mut::<ListenerGcRoots>(root) {
        roots.callbacks.insert(id, callback);
    }
    Ok(js_undef())
}

/// Remove a DOM event listener registered on a resolved `ElementHandle` (including `Document`).
pub(crate) fn remove_handle_listener(
    vm: &mut Vm,
    handle: ElementHandle,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    let callback = arg(args, 1);
    if callback.as_handle().is_none() {
        return Ok(js_undef());
    }
    let (capture, _) = parse_listener_options(vm, arg(args, 2));
    let key = handle_key(&handle);
    let removal = {
        let event_type = arg_str_cow(vm, args, 0);
        get_vm_data::<ListenerStore>(vm).and_then(|store| {
            let list = store.by_handle.get(&key)?;
            list.iter().position(|e| {
                e.event_type == event_type.as_ref()
                    && e.capture == capture
                    && e.callback == callback
            })
        })
    };
    let Some(pos) = removal else {
        return Ok(js_undef());
    };
    let (removed_id, root) = {
        let Some(store) = get_vm_data_mut::<ListenerStore>(vm) else {
            return Ok(js_undef());
        };
        let mut removed = None;
        let mut remove_bucket = false;
        if let Some(list) = store.by_handle.get_mut(&key)
            && pos < list.len()
        {
            let entry = list.remove(pos);
            removed = Some((entry.id, entry.capture));
            remove_bucket = list.is_empty();
        }
        if remove_bucket {
            store.by_handle.remove(&key);
        }
        if let Some((id, was_capture)) = removed {
            store.id_to_handle.remove(&id);
            store.total_count = store.total_count.saturating_sub(1);
            if was_capture {
                store.capture_count = store.capture_count.saturating_sub(1);
            }
        }
        (removed.map(|(id, _)| id), store.gc_root)
    };
    if let (Some(id), Some(root)) = (removed_id, root)
        && let Some(roots) = vm.host_data_mut::<ListenerGcRoots>(root)
    {
        roots.callbacks.remove(&id);
    }
    Ok(js_undef())
}

/// Register a DOM event listener on `this` with optional boolean or `{ capture, once }`.
pub(crate) fn element_add_event_listener(
    vm: &mut Vm,
    this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    if read_element_handle(vm, this).is_none() {
        return plain_add_event_listener(vm, this, args);
    }
    let handle = require_live_handle(vm, this)?;
    add_handle_listener(vm, handle, args)
}

/// Remove a previously registered event listener matching `(type, callback, capture)`.
pub(crate) fn element_remove_event_listener(
    vm: &mut Vm,
    this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    if read_element_handle(vm, this).is_none() {
        return plain_remove_event_listener(vm, this, args);
    }
    let handle = require_live_handle(vm, this)?;
    remove_handle_listener(vm, handle, args)
}

fn collect_ancestors_root_to_parent(
    handle: ElementHandle,
    bubbles: bool,
    composed: bool,
    vm: &Vm,
) -> EcmaResult<Vec<ElementHandle>> {
    if get_vm_data::<ListenerStore>(vm)
        .is_none_or(|store| store.total_count == 0 || (!bubbles && store.capture_count == 0))
    {
        return Ok(Vec::new());
    }
    let next_parent = |parent: u32, shadow_host: Option<u32>| {
        if parent != NO_NODE {
            parent
        } else if composed {
            shadow_host.unwrap_or(NO_NODE)
        } else {
            NO_NODE
        }
    };
    with_doc_dom(vm, handle.doc_id, |state| {
        let mut ancestors = Vec::new();
        let mut cur = state
            .dom
            .get_checked(handle.slot, handle.generation)
            .map_or(NO_NODE, |node| next_parent(node.parent, node.shadow_host));
        let mut hops = 0usize;
        while cur != NO_NODE && hops < MAX_PARENT_HOPS {
            let Some(node) = state.dom.get(cur) else {
                break;
            };
            ancestors.push(ElementHandle {
                slot: node.slot_index,
                generation: node.generation,
                doc_id: handle.doc_id,
            });
            cur = next_parent(node.parent, node.shadow_host);
            hops = hops.saturating_add(1);
        }
        ancestors.reverse();
        ancestors
    })
}

enum ListenerSnapshot {
    Empty,
    One((u64, bool, JsValue)),
    Many(Vec<(u64, bool, JsValue)>),
}

impl ListenerSnapshot {
    fn is_empty(&self) -> bool {
        matches!(self, Self::Empty)
    }
}

fn event_on_prop(event_type: &str) -> Cow<'static, str> {
    match event_type {
        "click" => Cow::Borrowed("onclick"),
        "input" => Cow::Borrowed("oninput"),
        "change" => Cow::Borrowed("onchange"),
        "keydown" => Cow::Borrowed("onkeydown"),
        "keyup" => Cow::Borrowed("onkeyup"),
        "keypress" => Cow::Borrowed("onkeypress"),
        "mousedown" => Cow::Borrowed("onmousedown"),
        "mouseup" => Cow::Borrowed("onmouseup"),
        "mousemove" => Cow::Borrowed("onmousemove"),
        "focus" => Cow::Borrowed("onfocus"),
        "blur" => Cow::Borrowed("onblur"),
        "submit" => Cow::Borrowed("onsubmit"),
        "dblclick" => Cow::Borrowed("ondblclick"),
        "load" => Cow::Borrowed("onload"),
        "error" => Cow::Borrowed("onerror"),
        _ => Cow::Owned(format!("on{event_type}")),
    }
}

fn snapshot_listeners(
    handle: &ElementHandle,
    event_type: &str,
    capture_filter: Option<bool>,
    vm: &Vm,
) -> ListenerSnapshot {
    let Some(store) = get_vm_data::<ListenerStore>(vm) else {
        return ListenerSnapshot::Empty;
    };
    let Some(list) = store.by_handle.get(&handle_key(handle)) else {
        return ListenerSnapshot::Empty;
    };
    let mut out = ListenerSnapshot::Empty;
    for entry in list {
        if entry.event_type != event_type || capture_filter.is_some_and(|c| entry.capture != c) {
            continue;
        }
        let item = (entry.id, entry.once, entry.callback);
        out = match out {
            ListenerSnapshot::Empty => ListenerSnapshot::One(item),
            ListenerSnapshot::One(first) => ListenerSnapshot::Many(vec![first, item]),
            ListenerSnapshot::Many(mut vec) => {
                vec.push(item);
                ListenerSnapshot::Many(vec)
            }
        };
    }
    out
}

pub(crate) fn is_valid_listener(v: JsValue) -> bool {
    is_callable(v) || v.as_handle().is_some_and(|h| h.kind() == HeapKind::Object)
}

pub(crate) fn invoke_event_listener(
    vm: &mut Vm,
    listener: JsValue,
    target: JsValue,
    event_val: JsValue,
) -> EcmaResult<()> {
    if is_callable(listener) {
        let _ = vm.call_value(listener, target, &[event_val])?;
    } else if let Some(h) = listener.as_handle() {
        let he = get_prop(vm, h, "handleEvent")?;
        if is_callable(he) {
            let _ = vm.call_value(he, listener, &[event_val])?;
        }
    }
    Ok(())
}

pub(crate) fn invoke_event_listener_in_doc(
    vm: &mut Vm,
    doc_id: Option<u32>,
    listener: JsValue,
    target: JsValue,
    event_val: JsValue,
) -> EcmaResult<()> {
    if is_callable(listener) {
        let _ =
            crate::js::iframe_lifecycle::call_in_doc(vm, doc_id, listener, target, &[event_val])?;
    } else if let Some(h) = listener.as_handle() {
        let he = get_prop(vm, h, "handleEvent")?;
        if is_callable(he) {
            let _ =
                crate::js::iframe_lifecycle::call_in_doc(vm, doc_id, he, listener, &[event_val])?;
        }
    }
    Ok(())
}

fn remove_listener_by_id(id: u64, vm: &mut Vm) {
    let root = if let Some(store) = get_vm_data_mut::<ListenerStore>(vm) {
        if let Some(key) = store.id_to_handle.remove(&id) {
            let mut remove_bucket = false;
            if let Some(list) = store.by_handle.get_mut(&key)
                && let Some(pos) = list.iter().position(|e| e.id == id)
            {
                let entry = list.remove(pos);
                store.total_count = store.total_count.saturating_sub(1);
                if entry.capture {
                    store.capture_count = store.capture_count.saturating_sub(1);
                }
                remove_bucket = list.is_empty();
            }
            if remove_bucket {
                store.by_handle.remove(&key);
            }
        }
        store.gc_root
    } else {
        None
    };
    if let Some(root) = root
        && let Some(roots) = vm.host_data_mut::<ListenerGcRoots>(root)
    {
        roots.callbacks.remove(&id);
    }
}

fn invoke_snapshot_entry(
    entry: (u64, bool, JsValue),
    current_target: JsValue,
    event_obj: Handle,
    event_val: JsValue,
    vm: &mut Vm,
) -> EcmaResult<bool> {
    let (id, once, callback) = entry;
    let (_, stop_immediate, _) = event_flags(vm, event_obj);
    if stop_immediate {
        return Ok(false);
    }
    if once {
        remove_listener_by_id(id, vm);
    }
    invoke_event_listener(vm, callback, current_target, event_val)?;
    Ok(true)
}

fn invoke_node_listeners(
    node_handle: &ElementHandle,
    event_type: &str,
    on_prop: &str,
    phase: u8,
    capture_filter: Option<bool>,
    event_obj: Handle,
    vm: &mut Vm,
) -> EcmaResult<()> {
    let listeners = snapshot_listeners(node_handle, event_type, capture_filter, vm);
    let mut inline_handler = if capture_filter != Some(true)
        && let Some(cached) = get_cached_element_wrapper(
            vm,
            node_handle.doc_id,
            node_handle.slot,
            node_handle.generation,
        ) {
        get_prop(vm, cached, on_prop)
            .ok()
            .filter(|v| is_callable(*v))
    } else {
        None
    };
    if inline_handler.is_some()
        && matches!(event_type, "load" | "error")
        && with_doc_dom(vm, node_handle.doc_id, |state| {
            state
                .dom
                .get_checked(node_handle.slot, node_handle.generation)
                .is_some_and(|node| node.tag().is_some_and(|t| t.eq_ignore_ascii_case("iframe")))
        })
        .unwrap_or(false)
    {
        inline_handler = None;
    }
    if listeners.is_empty() && inline_handler.is_none() {
        return Ok(());
    }
    let mark = save_gc_roots(vm);
    let event_val = JsValue::from_handle(event_obj);
    push_gc_root(vm, event_val);
    match &listeners {
        ListenerSnapshot::Empty => {}
        ListenerSnapshot::One((_, _, cb)) => push_gc_root(vm, *cb),
        ListenerSnapshot::Many(list) => {
            for &(_, _, cb) in list {
                push_gc_root(vm, cb);
            }
        }
    }
    if let Some(handler) = inline_handler {
        push_gc_root(vm, handler);
    }
    let res = (|| -> EcmaResult<()> {
        let current_target = JsValue::from_handle(make_element_object(node_handle.clone(), vm)?);
        push_gc_root(vm, current_target);
        set_event_cursor(vm, event_obj, phase, current_target);
        match listeners {
            ListenerSnapshot::Empty => {}
            ListenerSnapshot::One(entry) => {
                let _ = invoke_snapshot_entry(entry, current_target, event_obj, event_val, vm)?;
            }
            ListenerSnapshot::Many(list) => {
                for entry in list {
                    if !invoke_snapshot_entry(entry, current_target, event_obj, event_val, vm)? {
                        break;
                    }
                }
            }
        }
        if let Some(handler) = inline_handler {
            let (_, stop_immediate, _) = event_flags(vm, event_obj);
            if !stop_immediate {
                let ret = vm.call_value(handler, current_target, &[event_val])?;
                if ret.as_bool() == Some(false)
                    && let Ok(pd) = get_prop(vm, event_obj, "preventDefault")
                    && is_callable(pd)
                {
                    let _ = vm.call_value(pd, event_val, &[]);
                }
            }
        }
        Ok(())
    })();
    restore_gc_roots(vm, mark);
    res
}

/// Dispatch an event on `handle` with full W3C 3-phase propagation and optional `event.key`.
///
/// Returns `Ok(true)` if any listener called `preventDefault()` on a cancelable event.
pub(crate) fn dispatch_event_with_key(
    handle: ElementHandle,
    event_type: &str,
    bubbles: bool,
    cancelable: bool,
    key: Option<&str>,
    vm: &mut Vm,
) -> EcmaResult<bool> {
    enter_dispatch(vm)?;
    let result = dispatch_three_phase(handle, event_type, bubbles, cancelable, true, key, None, vm);
    exit_dispatch(vm);
    result
}

/// Dispatch an event on `handle` with full W3C 3-phase propagation (capture -> target -> bubble).
pub(crate) fn dispatch_event_with_options(
    handle: ElementHandle,
    event_type: &str,
    bubbles: bool,
    cancelable: bool,
    vm: &mut Vm,
) -> EcmaResult<JsValue> {
    let default_prevented =
        dispatch_event_with_key(handle, event_type, bubbles, cancelable, None, vm)?;
    Ok(js_bool(!default_prevented))
}

#[allow(clippy::too_many_arguments)]
fn dispatch_three_phase(
    handle: ElementHandle,
    event_type: &str,
    bubbles: bool,
    cancelable: bool,
    composed: bool,
    key: Option<&str>,
    source_obj: Option<Handle>,
    vm: &mut Vm,
) -> EcmaResult<bool> {
    let ancestors = collect_ancestors_root_to_parent(handle.clone(), bubbles, composed, vm)?;
    let target_obj = JsValue::from_handle(make_element_object(handle.clone(), vm)?);
    let (event_obj, in_place) = match source_obj.filter(|&s| has_event_state(vm, s)) {
        Some(src) => {
            prepare_in_place_event(vm, src, target_obj, cancelable);
            (src, true)
        }
        None => (
            build_dispatched_event_object(
                vm, event_type, bubbles, cancelable, key, target_obj, source_obj,
            )?,
            false,
        ),
    };

    let mark = save_gc_roots(vm);
    push_gc_root(vm, target_obj);
    push_gc_root(vm, JsValue::from_handle(event_obj));
    if let Some(src) = source_obj {
        push_gc_root(vm, JsValue::from_handle(src));
    }
    let result = (|| -> EcmaResult<bool> {
        let current_active_doc = with_bridge(vm, |s| s.active_doc)?;
        let saved = if current_active_doc == handle.doc_id {
            None
        } else if let Some(doc_id) = handle.doc_id {
            let frame_gen = with_bridge(vm, |s| s.child_frames.get(&doc_id).map(|c| c.generation))?
                .unwrap_or(0);
            let child_win = get_or_create_child_window(vm, doc_id, frame_gen)?;
            let child_doc = get_or_create_child_document(vm, doc_id, frame_gen)?;
            let child_loc = vm
                .host_data::<crate::js::iframe::ChildWindowHandle>(child_win)
                .and_then(|h| h.location)
                .map_or_else(JsValue::undefined, JsValue::from_handle);
            let child_win_proxy = wrap_frame_window_proxy(vm, child_win, Some(doc_id))?;
            Some(swap_window_globals(
                vm,
                Some(doc_id),
                child_win_proxy,
                JsValue::from_handle(child_doc),
                child_loc,
            )?)
        } else if let Some((p_win, p_doc, p_loc)) =
            crate::js::iframe_globals::parent_window_handles(vm)
        {
            Some(swap_window_globals(vm, None, p_win, p_doc, p_loc)?)
        } else {
            None
        };

        let result = run_three_phases(vm, &ancestors, &handle, event_type, bubbles, event_obj);
        if let Some(prev) = saved {
            restore_window_globals(vm, prev);
        }
        if in_place {
            finalize_in_place_event(vm, event_obj);
        } else {
            set_event_cursor(vm, event_obj, EVENT_PHASE_NONE, js_null());
            sync_source_event(vm, source_obj, event_obj, target_obj);
        }
        result
    })();
    restore_gc_roots(vm, mark);
    result
}

fn run_three_phases(
    vm: &mut Vm,
    ancestors: &[ElementHandle],
    handle: &ElementHandle,
    event_type: &str,
    bubbles: bool,
    event_obj: Handle,
) -> EcmaResult<bool> {
    let on_prop = event_on_prop(event_type);
    for anc in ancestors {
        invoke_node_listeners(
            anc,
            event_type,
            &on_prop,
            EVENT_PHASE_CAPTURING,
            Some(true),
            event_obj,
            vm,
        )?;
        let (stopped, _, prevented) = event_flags(vm, event_obj);
        if stopped {
            return Ok(prevented);
        }
    }
    invoke_node_listeners(
        handle,
        event_type,
        &on_prop,
        EVENT_PHASE_AT_TARGET,
        None,
        event_obj,
        vm,
    )?;
    if bubbles && !event_flags(vm, event_obj).0 {
        for anc in ancestors.iter().rev() {
            invoke_node_listeners(
                anc,
                event_type,
                &on_prop,
                EVENT_PHASE_BUBBLING,
                Some(false),
                event_obj,
                vm,
            )?;
            if event_flags(vm, event_obj).0 {
                break;
            }
        }
    }
    Ok(event_flags(vm, event_obj).2)
}

/// Dispatch a bubbling, cancelable event on `handle` (used by `click()` / `submit()`).
pub(crate) fn dispatch_event_on_handle(
    handle: ElementHandle,
    event_type: &str,
    vm: &mut Vm,
) -> EcmaResult<JsValue> {
    dispatch_event_with_options(handle, event_type, true, true, vm)
}

/// Native `element.dispatchEvent(eventOrType)` implementation.
pub(crate) fn element_dispatch_event(
    vm: &mut Vm,
    this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    if read_element_handle(vm, this).is_none() {
        return plain_dispatch_event(vm, this, args);
    }
    let handle = require_live_handle(vm, this)?;
    let (event_type, bubbles, cancelable, composed, source_obj) =
        parse_dispatch_event_args(vm, args)?;
    enter_dispatch(vm)?;
    let result = dispatch_three_phase(
        handle,
        &event_type,
        bubbles,
        cancelable,
        composed,
        None,
        source_obj,
        vm,
    );
    exit_dispatch(vm);
    Ok(js_bool(!result?))
}

pub(crate) use crate::js::dom_extras::{
    element_get_content_editable, element_is_content_editable, element_set_content_editable,
};

#[cfg(test)]
mod tests {

    use crate::dom::{SlabDom, parse_html_chunked};
    use crate::js::backend::JsLimits;
    use crate::js::realm::FrameJsRealm;

    fn text_by_id(dom: &SlabDom, id: &str) -> String {
        let slot = dom
            .iter_slots()
            .find(|s| s.attr("id") == Some(id))
            .expect("element with id");
        dom.text_content(slot.slot_index)
    }

    fn run_script(dom: &mut SlabDom, script: &str) {
        let mut realm = FrameJsRealm::new(1);
        let cache = crate::js::FetchCacheMap::default();
        realm
            .eval_script(dom, script, JsLimits::default(), None, None, &cache)
            .expect("eval script");
    }

    #[test]
    fn three_phase_propagation_capture_target_bubble_order() {
        let mut dom = parse_html_chunked(
            r#"<html><body><div id="outer"><div id="inner"><button id="btn">go</button></div></div><div id="log"></div></body></html>"#,
        );
        run_script(
            &mut dom,
            r#"
            const log = [];
            const outer = document.getElementById('outer');
            const inner = document.getElementById('inner');
            const btn = document.getElementById('btn');
            outer.addEventListener('ping', e => log.push('outer-cap:' + e.eventPhase), true);
            inner.addEventListener('ping', e => log.push('inner-cap:' + e.eventPhase), { capture: true });
            btn.addEventListener('ping', e => log.push('btn:' + e.eventPhase + ':' + (e.currentTarget.id === e.target.id)));
            inner.addEventListener('ping', e => log.push('inner-bub:' + e.eventPhase));
            outer.addEventListener('ping', e => log.push('outer-bub:' + e.eventPhase));
            btn.dispatchEvent({ type: 'ping', bubbles: true, cancelable: true });
            document.getElementById('log').textContent = log.join('|');
        "#,
        );
        assert_eq!(
            text_by_id(&dom, "log"),
            "outer-cap:1|inner-cap:1|btn:2:true|inner-bub:3|outer-bub:3"
        );
    }

    #[test]
    fn stop_propagation_immediate_prevent_default_and_once() {
        let mut dom = parse_html_chunked(
            r#"<html><body><div id="outer"><button id="btn">go</button></div><div id="out"></div></body></html>"#,
        );
        run_script(
            &mut dom,
            r#"
            const log = [];
            const outer = document.getElementById('outer');
            const btn = document.getElementById('btn');
            outer.addEventListener('ev', () => log.push('outer'));
            btn.addEventListener('ev', e => { log.push('first'); e.stopPropagation(); e.preventDefault(); });
            btn.addEventListener('ev', () => log.push('second'));
            const r1 = btn.dispatchEvent({ type: 'ev', bubbles: true, cancelable: true });

            btn.addEventListener('imm', e => { log.push('i1'); e.stopImmediatePropagation(); });
            btn.addEventListener('imm', () => log.push('i2'));
            btn.dispatchEvent({ type: 'imm', bubbles: true, cancelable: false });

            btn.addEventListener('one', () => log.push('once'), { once: true });
            btn.dispatchEvent({ type: 'one' });
            btn.dispatchEvent({ type: 'one' });

            document.getElementById('out').textContent = String(r1) + ':' + log.join(',');
        "#,
        );
        assert_eq!(text_by_id(&dom, "out"), "false:first,second,i1,once");
    }

    #[test]
    fn content_editable_and_is_content_editable_inheritance() {
        let mut dom = parse_html_chunked(
            r#"<html><body><div id="host" contenteditable="true"><span id="child"><b id="off" contenteditable="false"><i id="sub">x</i></b></span></div><div id="res"></div></body></html>"#,
        );
        run_script(
            &mut dom,
            r#"
            const host = document.getElementById('host');
            const child = document.getElementById('child');
            const off = document.getElementById('off');
            const sub = document.getElementById('sub');
            const before = [host.contentEditable, host.isContentEditable, child.contentEditable, child.isContentEditable, off.isContentEditable, sub.isContentEditable].join(',');
            child.contentEditable = 'plaintext-only';
            const after = child.contentEditable + ':' + child.isContentEditable;
            document.getElementById('res').textContent = before + '|' + after;
        "#,
        );
        assert_eq!(
            text_by_id(&dom, "res"),
            "true,true,inherit,true,false,false|plaintext-only:true"
        );
    }

    #[test]
    fn element_wrapper_identity_cache_and_expandos() {
        let mut dom = parse_html_chunked(
            r#"<html><body><div id="a"><span id="child">ok</span></div><div id="res"></div></body></html>"#,
        );
        run_script(
            &mut dom,
            r#"
            const a1 = document.getElementById('a');
            const a2 = document.getElementById('a');
            const sameById = (a1 === a2);
            const sameFirstChild = (a1.firstChild === a1.childNodes[0]);
            const sameActiveBody = (document.activeElement === document.body);
            a1.__reactFiber = 42;
            const expandoSurvived = (document.getElementById('a').__reactFiber === 42);
            document.getElementById('res').textContent = [
                sameById,
                sameFirstChild,
                sameActiveBody,
                expandoSurvived,
            ].join(',');
        "#,
        );
        assert_eq!(text_by_id(&dom, "res"), "true,true,true,true");
    }

    #[test]
    fn iframe_dom_apis_operate_on_child_document() {
        let mut dom = parse_html_chunked(
            r#"<html><body><div id="same" data-main="1">main</div><iframe id="f"></iframe><div id="res"></div></body></html>"#,
        );
        run_script(
            &mut dom,
            r#"
            const mainSame = document.getElementById('same');
            const cdoc = document.getElementById('f').contentDocument;
            const outer = cdoc.createElement('div');
            outer.id = 'same';
            outer.setAttribute('data-child', '1');
            const btn = cdoc.createElement('button');
            btn.id = 'btn';
            outer.appendChild(btn);
            const cv = cdoc.createElement('canvas');
            cv.setAttribute('width', '20');
            cv.setAttribute('height', '10');
            outer.appendChild(cv);
            cdoc.body.appendChild(outer);

            outer.classList.add('child-only');
            const classOk = outer.classList.contains('child-only') && !mainSame.classList.contains('child-only');

            outer.removeAttribute('data-child');
            const removeAttrOk = (outer.getAttribute('data-child') === null) && (mainSame.getAttribute('data-main') === '1');

            const sr = outer.attachShadow({ mode: 'open' });
            const shChild = cdoc.createElement('span');
            shChild.className = 'in-shadow';
            shChild.textContent = 's';
            sr.appendChild(shChild);
            const q = sr.querySelector('.in-shadow');
            const shadowOk = (q !== null) && (q === shChild);

            const evLog = [];
            outer.addEventListener('ping', e => evLog.push('cap:' + e.eventPhase), true);
            btn.addEventListener('ping', e => evLog.push('tgt:' + e.eventPhase));
            outer.addEventListener('ping', e => evLog.push('bub:' + e.eventPhase));
            btn.dispatchEvent({ type: 'ping', bubbles: true, cancelable: true });
            const eventsOk = (evLog.join('|') === 'cap:1|tgt:2|bub:3');

            const ctx2d = cv.getContext('2d');
            const canvasOk = (ctx2d !== null);

            const mo = new MutationObserver(() => {});
            mo.observe(outer, { attributes: true, childList: true });
            outer.setAttribute('data-mut', 'yes');
            const recs = mo.takeRecords();
            const observerOk = (recs.length === 1 && recs[0].attributeName === 'data-mut');

            document.getElementById('res').textContent = [
                classOk,
                removeAttrOk,
                shadowOk,
                eventsOk,
                canvasOk,
                observerOk,
            ].join(',');
        "#,
        );
        assert_eq!(text_by_id(&dom, "res"), "true,true,true,true,true,true");
    }

    #[test]
    fn document_event_listeners_and_event_prototype_preservation() {
        let mut dom = parse_html_chunked(
            r#"<html><body><button id="btn">go</button><iframe id="f"></iframe><div id="res"></div></body></html>"#,
        );
        run_script(
            &mut dom,
            r#"
            const log = [];
            const btn = document.getElementById('btn');
            const cap = e => log.push('doc-cap:' + e.eventPhase + ':' + (e instanceof KeyboardEvent));
            const bub = e => log.push('doc-bub:' + e.eventPhase + ':' + (e instanceof KeyboardEvent));
            document.addEventListener('keydown', cap, { capture: true, passive: true });
            document.addEventListener('keydown', bub);
            btn.dispatchEvent(new KeyboardEvent('keydown', { key: 'a', bubbles: true, cancelable: true }));
            document.removeEventListener('keydown', bub);
            btn.dispatchEvent(new KeyboardEvent('keydown', { key: 'b', bubbles: true, cancelable: true }));

            const cdoc = document.getElementById('f').contentDocument;
            const cbtn = cdoc.createElement('button');
            cdoc.body.appendChild(cbtn);
            const clog = [];
            const onChildMouse = e => clog.push('child:' + (e instanceof MouseEvent) + ':' + e.eventPhase);
            cdoc.addEventListener('mousedown', onChildMouse);
            cbtn.dispatchEvent(new MouseEvent('mousedown', { bubbles: true, cancelable: true }));
            cdoc.removeEventListener('mousedown', onChildMouse);
            cbtn.dispatchEvent(new MouseEvent('mousedown', { bubbles: true, cancelable: true }));

            document.getElementById('res').textContent = log.join('|') + '||' + clog.join('|');
        "#,
        );
        assert_eq!(
            text_by_id(&dom, "res"),
            "doc-cap:1:true|doc-bub:3:true|doc-cap:1:true||child:true:3"
        );
    }
}
