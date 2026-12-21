//! W3C 3-phase DOM event propagation (capture -> target -> bubble) and `contentEditable`.

use std::any::Any;
use std::collections::HashMap;

use ecmar::{EcmaResult, Handle, HeapKind, HostData, JsValue, Vm};

use crate::dom::NO_NODE;
use crate::js::dom_bridge::{check_string_limit, get_cached_element_wrapper, with_bridge};
use crate::js::ecmar_rt::{
    arg, arg_str, dom_exception, get_prop, get_vm_data, get_vm_data_mut, js_bool, js_null, js_str,
    js_undef, range_error, type_error,
};
use crate::js::element::{
    ElementHandle, make_element_object, read_element_handle, require_live_handle,
};
use crate::js::event_ctors::{
    EVENT_PHASE_NONE, build_event_object, build_event_object_with_proto, copy_custom_event_props,
    event_flags, set_event_cursor, sync_source_event,
};
pub(crate) use crate::js::event_ctors::{document_create_event, install_event_constructors};
use crate::js::iframe::{get_or_create_child_document, get_or_create_child_window, with_doc_dom};
use crate::js::iframe_lifecycle::{restore_window_globals, swap_window_globals};
use crate::js::iframe_nav::wrap_frame_window_proxy;
use crate::js::observer::record_attribute_mutation;

const MAX_PARENT_HOPS: usize = 512;
const EVENT_PHASE_CAPTURING: u8 = 1;
const EVENT_PHASE_AT_TARGET: u8 = 2;
const EVENT_PHASE_BUBBLING: u8 = 3;
const LISTENER_ROOTS_GLOBAL: &str = "__axp_event_listener_roots";

/// One registered JS event listener tied to a generational DOM slot.
#[derive(Clone)]
pub(crate) struct ListenerEntry {
    pub(crate) id: u64,
    pub(crate) handle: ElementHandle,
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
    pub(crate) entries: Vec<ListenerEntry>,
    gc_root: Option<Handle>,
}

fn ensure_listener_gc_root(vm: &mut Vm) -> EcmaResult<Handle> {
    if let Some(root) = get_vm_data::<ListenerStore>(vm).and_then(|s| s.gc_root) {
        return Ok(root);
    }
    let holder = vm.heap.alloc_object(None)?;
    vm.set_host_data(holder, Box::new(ListenerGcRoots::default()))?;
    vm.set_global(LISTENER_ROOTS_GLOBAL, JsValue::from_handle(holder));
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

fn parse_listener_options(vm: &mut Vm, val: JsValue) -> (bool, bool) {
    if let Some(obj) = val.as_handle() {
        let capture = get_prop(vm, obj, "capture").is_ok_and(|v| vm.is_truthy(v));
        let once = get_prop(vm, obj, "once").is_ok_and(|v| vm.is_truthy(v));
        return (capture, once);
    }
    (vm.is_truthy(val), false)
}

/// Event listeners attached directly to a plain `EventTarget` JS object.
#[derive(Default)]
struct PlainEventTargetListeners {
    entries: Vec<(String, bool, bool, JsValue)>,
}

impl HostData for PlainEventTargetListeners {
    fn as_any(&self) -> &dyn Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }

    fn trace(&self, visitor: &mut dyn FnMut(JsValue)) {
        for &(_, _, _, cb) in &self.entries {
            visitor(cb);
        }
    }
}

fn plain_target_handle(this: JsValue) -> Option<Handle> {
    this.as_handle().filter(|h| h.kind() == HeapKind::Object)
}

fn plain_add_event_listener(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let target =
        plain_target_handle(this).ok_or_else(|| type_error("invalid EventTarget object"))?;
    let event_type = arg_str(vm, args, 0);
    let (max_string, max_per_el) = with_bridge(vm, |state| {
        (
            state.limits.max_string_bytes,
            state.limits.max_event_listeners_per_element,
        )
    })?;
    check_string_limit(&event_type, max_string, "event type")?;
    let callback = arg(args, 1);
    if !is_callable(callback) {
        return Err(type_error("addEventListener requires a callable listener"));
    }
    let (capture, once) = parse_listener_options(vm, arg(args, 2));
    if vm
        .host_data_mut::<PlainEventTargetListeners>(target)
        .is_none()
    {
        vm.set_host_data(target, Box::new(PlainEventTargetListeners::default()))?;
    }
    let Some(data) = vm.host_data_mut::<PlainEventTargetListeners>(target) else {
        return Err(type_error("invalid EventTarget listener store"));
    };
    if data.entries.len() >= max_per_el {
        return Err(range_error("maximum event listeners per element exceeded"));
    }
    data.entries.push((event_type, capture, once, callback));
    Ok(js_undef())
}

fn plain_remove_event_listener(
    vm: &mut Vm,
    this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    let target =
        plain_target_handle(this).ok_or_else(|| type_error("invalid EventTarget object"))?;
    let event_type = arg_str(vm, args, 0);
    let callback = arg(args, 1);
    if callback.as_handle().is_none() {
        return Ok(js_undef());
    }
    let (capture, _) = parse_listener_options(vm, arg(args, 2));
    if let Some(data) = vm.host_data_mut::<PlainEventTargetListeners>(target)
        && let Some(pos) = data
            .entries
            .iter()
            .position(|(t, c, _, cb)| *t == event_type && *c == capture && *cb == callback)
    {
        data.entries.remove(pos);
    }
    Ok(js_undef())
}

fn parse_dispatch_event_args(
    vm: &mut Vm,
    args: &[JsValue],
) -> EcmaResult<(String, bool, bool, Option<Handle>)> {
    let first = arg(args, 0);
    let source_obj = first.as_handle();
    let (event_type, bubbles, cancelable) = match source_obj {
        Some(obj) => {
            let type_val = get_prop(vm, obj, "type")?;
            let name = vm.format_value(type_val);
            let bubbles = get_prop(vm, obj, "bubbles").is_ok_and(|v| vm.is_truthy(v));
            let cancelable = get_prop(vm, obj, "cancelable").is_ok_and(|v| vm.is_truthy(v));
            (name, bubbles, cancelable)
        }
        None => (vm.format_value(first), false, false),
    };
    Ok((event_type, bubbles, cancelable, source_obj))
}

fn build_dispatched_event_object(
    vm: &mut Vm,
    event_type: &str,
    bubbles: bool,
    cancelable: bool,
    key: Option<&str>,
    target_obj: JsValue,
    source_obj: Option<Handle>,
) -> EcmaResult<Handle> {
    let custom_proto = source_obj
        .and_then(|s| match vm.heap.get(s) {
            Some(ecmar::HeapObject::Object(o)) => o.proto,
            _ => None,
        })
        .filter(|&p| Some(p) != vm.object_proto());
    let event_obj = if let Some(p) = custom_proto {
        build_event_object_with_proto(
            vm,
            Some(p),
            event_type,
            bubbles,
            cancelable,
            key,
            target_obj,
        )
    } else {
        build_event_object(vm, event_type, bubbles, cancelable, key, target_obj)
    }?;
    if let Some(src) = source_obj {
        copy_custom_event_props(vm, src, event_obj)?;
    }
    Ok(event_obj)
}

fn enter_dispatch(vm: &mut Vm) -> EcmaResult<()> {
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

fn exit_dispatch(vm: &mut Vm) {
    let _ = with_bridge(vm, |state| {
        state.event_dispatch_depth = state.event_dispatch_depth.saturating_sub(1);
    });
}

fn plain_dispatch_event(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let target =
        plain_target_handle(this).ok_or_else(|| type_error("invalid EventTarget object"))?;
    let (event_type, bubbles, cancelable, source_obj) = parse_dispatch_event_args(vm, args)?;
    let listeners: Vec<(bool, bool, JsValue)> = vm
        .host_data_mut::<PlainEventTargetListeners>(target)
        .map(|data| {
            data.entries
                .iter()
                .filter(|(t, _, _, _)| *t == event_type)
                .map(|(_, capture, once, cb)| (*capture, *once, *cb))
                .collect()
        })
        .unwrap_or_default();
    let event_obj = build_dispatched_event_object(
        vm,
        &event_type,
        bubbles,
        cancelable,
        None,
        this,
        source_obj,
    )?;
    enter_dispatch(vm)?;
    let event_val = JsValue::from_handle(event_obj);
    set_event_cursor(vm, event_obj, EVENT_PHASE_AT_TARGET, this);
    let mut call_result = Ok(());
    for (capture, once, callback) in listeners {
        if event_flags(vm, event_obj).1 {
            break;
        }
        if once
            && let Some(data) = vm.host_data_mut::<PlainEventTargetListeners>(target)
            && let Some(pos) = data.entries.iter().position(|(t, c, o, cb)| {
                *t == event_type && *c == capture && *o && *cb == callback
            })
        {
            data.entries.remove(pos);
        }
        if let Err(err) = vm.call_value(callback, this, &[event_val]) {
            call_result = Err(err);
            break;
        }
    }
    let prevented = event_flags(vm, event_obj).2;
    set_event_cursor(vm, event_obj, EVENT_PHASE_NONE, js_null());
    sync_source_event(vm, source_obj, event_obj, this);
    exit_dispatch(vm);
    call_result?;
    Ok(js_bool(!prevented))
}

/// Register a DOM event listener on a resolved `ElementHandle` (including `Document`).
pub(crate) fn add_handle_listener(
    vm: &mut Vm,
    handle: ElementHandle,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    let event_type = arg_str(vm, args, 0);
    let (max_string, max_total, max_per_el) = with_bridge(vm, |state| {
        (
            state.limits.max_string_bytes,
            state.limits.max_event_listeners,
            state.limits.max_event_listeners_per_element,
        )
    })?;
    check_string_limit(&event_type, max_string, "event type")?;
    let callback = arg(args, 1);
    if !is_callable(callback) {
        return Err(type_error("addEventListener requires a callable listener"));
    }
    let (capture, once) = parse_listener_options(vm, arg(args, 2));
    let root = ensure_listener_gc_root(vm)?;
    let store =
        get_vm_data_mut::<ListenerStore>(vm).ok_or_else(|| type_error("listener store missing"))?;
    if store.entries.len() >= max_total {
        return Err(range_error("maximum total event listeners exceeded"));
    }
    let per_element = store.entries.iter().filter(|e| e.handle == handle).count();
    if per_element >= max_per_el {
        return Err(range_error("maximum event listeners per element exceeded"));
    }
    let id = store.next_id.wrapping_add(1);
    store.next_id = id;
    store.entries.push(ListenerEntry {
        id,
        handle,
        event_type,
        capture,
        once,
        callback,
    });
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
    let event_type = arg_str(vm, args, 0);
    let callback = arg(args, 1);
    if callback.as_handle().is_none() {
        return Ok(js_undef());
    }
    let (capture, _) = parse_listener_options(vm, arg(args, 2));
    let (removed_id, root) = {
        let Some(store) = get_vm_data_mut::<ListenerStore>(vm) else {
            return Ok(js_undef());
        };
        let removed = store
            .entries
            .iter()
            .position(|e| {
                e.handle == handle
                    && e.event_type == event_type
                    && e.capture == capture
                    && e.callback == callback
            })
            .map(|pos| store.entries.remove(pos).id);
        (removed, store.gc_root)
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
    vm: &Vm,
) -> EcmaResult<Vec<ElementHandle>> {
    with_doc_dom(vm, handle.doc_id, |state| {
        let mut ancestors = Vec::new();
        let mut cur = state
            .dom
            .get_checked(handle.slot, handle.generation)
            .map_or(NO_NODE, |node| node.parent);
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
            cur = node.parent;
            hops = hops.saturating_add(1);
        }
        ancestors.reverse();
        ancestors
    })
}

fn snapshot_listeners(
    handle: &ElementHandle,
    event_type: &str,
    capture_filter: Option<bool>,
    vm: &Vm,
) -> Vec<(u64, bool, JsValue)> {
    let Some(store) = get_vm_data::<ListenerStore>(vm) else {
        return Vec::new();
    };
    store
        .entries
        .iter()
        .filter(|entry| {
            entry.handle == *handle
                && entry.event_type == event_type
                && capture_filter.is_none_or(|c| entry.capture == c)
        })
        .map(|entry| (entry.id, entry.once, entry.callback))
        .collect()
}

fn remove_listener_by_id(id: u64, vm: &mut Vm) {
    let root = if let Some(store) = get_vm_data_mut::<ListenerStore>(vm) {
        if let Some(pos) = store.entries.iter().position(|e| e.id == id) {
            store.entries.remove(pos);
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

fn invoke_node_listeners(
    node_handle: &ElementHandle,
    event_type: &str,
    phase: u8,
    capture_filter: Option<bool>,
    event_obj: Handle,
    vm: &mut Vm,
) -> EcmaResult<()> {
    let listeners = snapshot_listeners(node_handle, event_type, capture_filter, vm);
    let is_iframe_managed = matches!(event_type, "load" | "error")
        && with_doc_dom(vm, node_handle.doc_id, |state| {
            state
                .dom
                .get_checked(node_handle.slot, node_handle.generation)
                .is_some_and(|node| node.tag().is_some_and(|t| t.eq_ignore_ascii_case("iframe")))
        })
        .unwrap_or(false);
    let inline_handler = if capture_filter != Some(true)
        && !is_iframe_managed
        && let Some(cached) = get_cached_element_wrapper(
            vm,
            node_handle.doc_id,
            node_handle.slot,
            node_handle.generation,
        ) {
        let prop_name = format!("on{event_type}");
        get_prop(vm, cached, &prop_name)
            .ok()
            .filter(|v| is_callable(*v))
    } else {
        None
    };
    if listeners.is_empty() && inline_handler.is_none() {
        return Ok(());
    }
    let current_target = JsValue::from_handle(make_element_object(node_handle.clone(), vm)?);
    let event_val = JsValue::from_handle(event_obj);
    set_event_cursor(vm, event_obj, phase, current_target);
    for (id, once, callback) in listeners {
        let (_, stop_immediate, _) = event_flags(vm, event_obj);
        if stop_immediate {
            break;
        }
        if once {
            remove_listener_by_id(id, vm);
        }
        let _ = vm.call_value(callback, current_target, &[event_val])?;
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
    let result = dispatch_three_phase(handle, event_type, bubbles, cancelable, key, None, vm);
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

fn dispatch_three_phase(
    handle: ElementHandle,
    event_type: &str,
    bubbles: bool,
    cancelable: bool,
    key: Option<&str>,
    source_obj: Option<Handle>,
    vm: &mut Vm,
) -> EcmaResult<bool> {
    let ancestors = collect_ancestors_root_to_parent(handle.clone(), vm)?;
    let target_obj = JsValue::from_handle(make_element_object(handle.clone(), vm)?);
    let event_obj = build_dispatched_event_object(
        vm, event_type, bubbles, cancelable, key, target_obj, source_obj,
    )?;

    let current_active_doc = with_bridge(vm, |s| s.active_doc)?;
    let saved = if let Some(doc_id) = handle.doc_id
        && current_active_doc != Some(doc_id)
    {
        let frame_gen =
            with_bridge(vm, |s| s.child_frames.get(&doc_id).map(|c| c.generation))?.unwrap_or(0);
        let child_win = get_or_create_child_window(vm, doc_id, frame_gen)?;
        let child_doc = get_or_create_child_document(vm, doc_id, frame_gen)?;
        let child_loc = get_prop(vm, child_win, "location")?;
        let child_win_proxy = wrap_frame_window_proxy(vm, child_win, Some(doc_id))?;
        Some(swap_window_globals(
            vm,
            Some(doc_id),
            child_win_proxy,
            JsValue::from_handle(child_doc),
            child_loc,
        )?)
    } else {
        None
    };

    let result = run_three_phases(vm, &ancestors, &handle, event_type, bubbles, event_obj);
    if let Some(prev) = saved {
        restore_window_globals(vm, prev);
    }
    set_event_cursor(vm, event_obj, EVENT_PHASE_NONE, js_null());
    sync_source_event(vm, source_obj, event_obj, target_obj);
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
    for anc in ancestors {
        invoke_node_listeners(
            anc,
            event_type,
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
    let (event_type, bubbles, cancelable, source_obj) = parse_dispatch_event_args(vm, args)?;
    enter_dispatch(vm)?;
    let result = dispatch_three_phase(
        handle,
        &event_type,
        bubbles,
        cancelable,
        None,
        source_obj,
        vm,
    );
    exit_dispatch(vm);
    Ok(js_bool(!result?))
}

/// Native getter for `element.contentEditable`.
pub(crate) fn element_get_content_editable(
    vm: &mut Vm,
    this: JsValue,
    _args: &[JsValue],
) -> EcmaResult<JsValue> {
    let handle = require_live_handle(vm, this)?;
    let val = with_doc_dom(vm, handle.doc_id, |state| {
        let raw = state
            .dom
            .get_checked(handle.slot, handle.generation)
            .and_then(|node| node.attr("contenteditable"));
        match raw.map(str::to_ascii_lowercase).as_deref() {
            Some("") | Some("true") => "true",
            Some("plaintext-only") => "plaintext-only",
            Some("false") => "false",
            _ => "inherit",
        }
    })?;
    js_str(vm, val)
}

/// Native setter for `element.contentEditable`.
pub(crate) fn element_set_content_editable(
    vm: &mut Vm,
    this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    let handle = require_live_handle(vm, this)?;
    let raw = arg_str(vm, args, 0).to_ascii_lowercase();
    let normalized = match raw.as_str() {
        "true" | "false" | "plaintext-only" | "inherit" => raw,
        _ => {
            return Err(dom_exception(
                "SyntaxError",
                &format!("invalid contentEditable value `{raw}`"),
            ));
        }
    };
    let changed = with_doc_dom(vm, handle.doc_id, |state| {
        if let Some(node) = state.dom.get_mut(handle.slot)
            && node.generation == handle.generation
        {
            if normalized == "inherit" {
                node.remove_attr("contenteditable");
            } else {
                node.set_attr("contenteditable", normalized);
            }
            state.dom_mutated = true;
            return true;
        }
        false
    })?;
    if changed {
        record_attribute_mutation(vm, handle, "contenteditable");
    }
    Ok(js_undef())
}

/// Native getter for `element.isContentEditable` with ancestor inheritance.
pub(crate) fn element_is_content_editable(
    vm: &mut Vm,
    this: JsValue,
    _args: &[JsValue],
) -> EcmaResult<JsValue> {
    let handle = require_live_handle(vm, this)?;
    let editable = with_doc_dom(vm, handle.doc_id, |state| {
        let mut cur = handle.slot;
        let mut hops = 0usize;
        while cur != NO_NODE && hops < MAX_PARENT_HOPS {
            let Some(node) = state.dom.get(cur) else {
                break;
            };
            if let Some(raw) = node.attr("contenteditable") {
                let lower = raw.to_ascii_lowercase();
                if lower.is_empty() || lower == "true" || lower == "plaintext-only" {
                    return true;
                }
                if lower == "false" {
                    return false;
                }
            }
            cur = node.parent;
            hops = hops.saturating_add(1);
        }
        false
    })?;
    Ok(js_bool(editable))
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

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
        let cache = HashMap::new();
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
