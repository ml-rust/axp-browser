//! `document` and `window` lifecycle event listener storage and dispatch.

use std::any::Any;
use std::collections::HashMap;

use ecmar::{EcmaResult, Handle, HostData, JsValue, Vm};

use crate::js::dom_bridge::{check_string_limit, with_bridge};
use crate::js::ecmar_rt::{
    arg, arg_str, get_prop, get_vm_data, get_vm_data_mut, js_bool, js_undef, pin_internal_gc_root,
    range_error, type_error,
};
use crate::js::element::ElementHandle;
use crate::js::events::{add_handle_listener, remove_handle_listener};
use crate::js::iframe::{read_doc_id, record_child_listener, with_doc_dom};
use crate::js::iframe_lifecycle::{active_doc_id, call_in_doc};

#[derive(Clone, Copy, PartialEq, Eq)]
enum LifecycleTarget {
    Document,
    Window,
}

#[derive(Clone)]
struct LifecycleListenerEntry {
    id: u64,
    doc_id: Option<u32>,
    target: LifecycleTarget,
    event_type: String,
    passive: bool,
    callback: JsValue,
}

#[derive(Default)]
struct LifecycleGcRoots {
    callbacks: HashMap<u64, JsValue>,
}

impl HostData for LifecycleGcRoots {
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

/// Registry of `document` and `window` lifecycle event listeners stored on `Vm`.
#[derive(Default)]
pub(crate) struct LifecycleListenerStore {
    next_id: u64,
    entries: Vec<LifecycleListenerEntry>,
    gc_root: Option<Handle>,
}

fn ensure_lifecycle_gc_root(vm: &mut Vm) -> EcmaResult<Handle> {
    if let Some(root) = get_vm_data::<LifecycleListenerStore>(vm).and_then(|s| s.gc_root) {
        return Ok(root);
    }
    let holder = vm.heap.alloc_object(None)?;
    vm.set_host_data(holder, Box::new(LifecycleGcRoots::default()))?;
    pin_internal_gc_root(vm, holder);
    if let Some(store) = get_vm_data_mut::<LifecycleListenerStore>(vm) {
        store.gc_root = Some(holder);
    }
    Ok(holder)
}

fn is_document_lifecycle_event(event_type: &str) -> bool {
    matches!(
        event_type.to_ascii_lowercase().as_str(),
        "domcontentloaded" | "load" | "readystatechange"
    )
}

fn document_element_handle(vm: &Vm, this: JsValue) -> EcmaResult<Option<ElementHandle>> {
    let doc_id = read_doc_id(vm, this);
    with_doc_dom(vm, doc_id, |state| {
        let slot = state.dom.document_slot();
        state.dom.get(slot).map(|node| ElementHandle {
            slot,
            generation: node.generation,
            doc_id,
        })
    })
}

/// Native `document.addEventListener(type, listener, options)`.
pub(crate) fn document_add_event_listener(
    vm: &mut Vm,
    this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    let event_type = arg_str(vm, args, 0);
    if is_document_lifecycle_event(&event_type) {
        if let Some(iframe_slot) = read_doc_id(vm, this) {
            let callback = arg(args, 1);
            if callback.is_nullish() {
                return Ok(js_undef());
            }
            if !crate::js::events::is_valid_listener(callback) {
                return Err(type_error("addEventListener requires a callable listener"));
            }
            record_child_listener(
                vm,
                iframe_slot,
                true,
                event_type.to_ascii_lowercase(),
                callback,
            );
            return Ok(js_undef());
        }
        return add_lifecycle_listener(vm, LifecycleTarget::Document, args);
    }
    if let Some(handle) = document_element_handle(vm, this)? {
        return add_handle_listener(vm, handle, args);
    }
    if let Some(iframe_slot) = read_doc_id(vm, this) {
        let callback = arg(args, 1);
        if callback.is_nullish() {
            return Ok(js_undef());
        }
        if !crate::js::events::is_valid_listener(callback) {
            return Err(type_error("addEventListener requires a callable listener"));
        }
        record_child_listener(
            vm,
            iframe_slot,
            true,
            event_type.to_ascii_lowercase(),
            callback,
        );
        return Ok(js_undef());
    }
    add_lifecycle_listener(vm, LifecycleTarget::Document, args)
}

/// Native `window.addEventListener(type, listener)`.
pub(crate) fn window_add_event_listener(
    vm: &mut Vm,
    _this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    if let Some(doc_id) = crate::js::dom_bridge::with_bridge(vm, |s| s.active_doc)
        .ok()
        .flatten()
    {
        let event_type = arg_str(vm, args, 0).to_ascii_lowercase();
        let callback = arg(args, 1);
        if callback.is_nullish() {
            return Ok(js_undef());
        }
        if !crate::js::events::is_valid_listener(callback) {
            return Err(type_error("addEventListener requires a callable listener"));
        }
        record_child_listener(vm, doc_id, false, event_type, callback);
        return Ok(js_undef());
    }
    add_lifecycle_listener(vm, LifecycleTarget::Window, args)
}

/// Native `document.removeEventListener(type, listener, options)`.
pub(crate) fn document_remove_event_listener(
    vm: &mut Vm,
    this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    let event_type = arg_str(vm, args, 0);
    if is_document_lifecycle_event(&event_type) {
        return remove_lifecycle_listener(vm, LifecycleTarget::Document, args);
    }
    if let Some(handle) = document_element_handle(vm, this)? {
        return remove_handle_listener(vm, handle, args);
    }
    remove_lifecycle_listener(vm, LifecycleTarget::Document, args)
}

/// Native `window.removeEventListener(type, listener)`.
pub(crate) fn window_remove_event_listener(
    vm: &mut Vm,
    _this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    if let Some(doc_id) = crate::js::dom_bridge::with_bridge(vm, |s| s.active_doc)
        .ok()
        .flatten()
    {
        let event_type = arg_str(vm, args, 0).to_ascii_lowercase();
        let callback = arg(args, 1);
        if let Some(store) = crate::js::iframe::child_window_store_mut(vm) {
            for ((d, _), list) in &mut store.listeners {
                if *d == doc_id {
                    list.retain(|e| {
                        e.is_document || e.event_type != event_type || e.callback != callback
                    });
                }
            }
        }
        return Ok(js_undef());
    }
    remove_lifecycle_listener(vm, LifecycleTarget::Window, args)
}

fn remove_lifecycle_listener(
    vm: &mut Vm,
    target: LifecycleTarget,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    let event_type = arg_str(vm, args, 0).to_ascii_lowercase();
    let callback = arg(args, 1);
    if callback.as_handle().is_none() {
        return Ok(js_undef());
    }
    let (removed_ids, root) = {
        let Some(store) = get_vm_data_mut::<LifecycleListenerStore>(vm) else {
            return Ok(js_undef());
        };
        let mut removed = Vec::new();
        store.entries.retain(|e| {
            let drop = e.target == target && e.event_type == event_type && e.callback == callback;
            if drop {
                removed.push(e.id);
            }
            !drop
        });
        (removed, store.gc_root)
    };
    if let Some(root) = root
        && let Some(roots) = vm.host_data_mut::<LifecycleGcRoots>(root)
    {
        for id in removed_ids {
            roots.callbacks.remove(&id);
        }
    }
    Ok(js_undef())
}

/// Native `window.dispatchEvent(eventOrType)`.
pub(crate) fn window_dispatch_event(
    vm: &mut Vm,
    _this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    dispatch_lifecycle_target_event(vm, LifecycleTarget::Window, args)
}

/// Native `document.dispatchEvent(eventOrType)`.
pub(crate) fn document_dispatch_event(
    vm: &mut Vm,
    this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    let first = arg(args, 0);
    let event_name = match first.as_handle() {
        Some(obj) => {
            let type_val = get_prop(vm, obj, "type")?;
            vm.format_value(type_val)
        }
        None => vm.format_value(first),
    };
    if is_document_lifecycle_event(&event_name) {
        return dispatch_lifecycle_target_event(vm, LifecycleTarget::Document, args);
    }
    if let Some(handle) = document_element_handle(vm, this)? {
        let target_obj = crate::js::element::make_element_object(handle, vm)?;
        return crate::js::events::element_dispatch_event(
            vm,
            JsValue::from_handle(target_obj),
            args,
        );
    }
    dispatch_lifecycle_target_event(vm, LifecycleTarget::Document, args)
}

fn dispatch_lifecycle_target_event(
    vm: &mut Vm,
    target: LifecycleTarget,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    let first = arg(args, 0);
    let (event_type, custom) = match first.as_handle() {
        Some(obj) => {
            let type_val = get_prop(vm, obj, "type")?;
            let name = vm.format_value(type_val);
            (name, Some(first))
        }
        None => (vm.format_value(first), None),
    };
    let prevented = dispatch_to_target(vm, target, &event_type, custom)?;
    Ok(js_bool(!prevented))
}

fn add_lifecycle_listener(
    vm: &mut Vm,
    target: LifecycleTarget,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    let event_type = arg_str(vm, args, 0).to_ascii_lowercase();
    let (max_string, max_total) = with_bridge(vm, |state| {
        (
            state.limits.max_string_bytes,
            state.limits.max_event_listeners,
        )
    })?;
    check_string_limit(&event_type, max_string, "event type")?;
    let callback = arg(args, 1);
    if callback.is_nullish() {
        return Ok(js_undef());
    }
    if !crate::js::events::is_valid_listener(callback) {
        return Err(type_error("addEventListener requires a callable listener"));
    }
    let (_, _, passive_opt) = crate::js::events::parse_listener_options_full(vm, arg(args, 2));
    let passive =
        passive_opt.unwrap_or_else(|| crate::js::events::is_default_passive_event(&event_type));
    let doc_id = active_doc_id(vm);
    let root = ensure_lifecycle_gc_root(vm)?;
    let store = get_vm_data_mut::<LifecycleListenerStore>(vm)
        .ok_or_else(|| type_error("lifecycle listener store not initialized"))?;
    if store.entries.len() >= max_total {
        return Err(range_error("maximum total event listeners exceeded"));
    }
    let id = store.next_id.wrapping_add(1);
    store.next_id = id;
    store.entries.push(LifecycleListenerEntry {
        id,
        doc_id,
        target,
        event_type,
        passive,
        callback,
    });
    if let Some(roots) = vm.host_data_mut::<LifecycleGcRoots>(root) {
        roots.callbacks.insert(id, callback);
    }
    Ok(js_undef())
}

/// Dispatch a lifecycle event (such as `DOMContentLoaded`) to `document` then `window` listeners.
pub(crate) fn dispatch_lifecycle_event(vm: &mut Vm, event_type: &str) -> EcmaResult<()> {
    let _ = dispatch_to_target(vm, LifecycleTarget::Document, event_type, None)?;
    let _ = dispatch_to_target(vm, LifecycleTarget::Window, event_type, None)?;
    Ok(())
}

/// Dispatch an explicit event object to registered `window` listeners for `event_type`.
pub(crate) fn dispatch_window_event_obj(
    vm: &mut Vm,
    event_type: &str,
    event_val: JsValue,
) -> EcmaResult<()> {
    let _ = dispatch_to_target(vm, LifecycleTarget::Window, event_type, Some(event_val))?;
    Ok(())
}

fn invoke_lifecycle_list(
    vm: &mut Vm,
    listeners: &[(Option<u32>, bool, JsValue)],
    target_obj: JsValue,
    event_obj: JsValue,
) -> EcmaResult<()> {
    for &(doc_id, passive, listener) in listeners {
        let prev_passive = if passive && let Some(ev_h) = event_obj.as_handle() {
            crate::js::event_ctors::set_event_in_passive_listener(vm, ev_h, true)
        } else {
            false
        };
        let res = crate::js::events::invoke_event_listener_in_doc(
            vm, doc_id, listener, target_obj, event_obj,
        );
        if passive && let Some(ev_h) = event_obj.as_handle() {
            let _ = crate::js::event_ctors::set_event_in_passive_listener(vm, ev_h, prev_passive);
        }
        res?;
    }
    Ok(())
}

fn dispatch_to_target(
    vm: &mut Vm,
    target: LifecycleTarget,
    event_name: &str,
    custom_event: Option<JsValue>,
) -> EcmaResult<bool> {
    let normalized = event_name.to_ascii_lowercase();
    let listeners: Vec<(Option<u32>, bool, JsValue)> = {
        let Some(store) = get_vm_data::<LifecycleListenerStore>(vm) else {
            return Ok(false);
        };
        store
            .entries
            .iter()
            .filter(|entry| entry.target == target && entry.event_type == normalized)
            .map(|entry| (entry.doc_id, entry.passive, entry.callback))
            .collect()
    };
    let prop_name = match target {
        LifecycleTarget::Document => "document",
        LifecycleTarget::Window => "window",
    };
    let target_obj = vm.get_global(prop_name).unwrap_or_else(js_undef);
    let on_handler = if normalized != "load" {
        target_obj.as_handle().and_then(|h| {
            let on_prop = format!("on{normalized}");
            let val = vm.get_property(JsValue::from_handle(h), &on_prop).ok()?;
            let callable = val.as_handle().is_some_and(|ch| {
                matches!(
                    vm.heap.cell(ch),
                    Some(ecmar::heap::CellRef::Function(_) | ecmar::heap::CellRef::NativeFn(_))
                )
            });
            callable.then_some(val)
        })
    } else {
        None
    };
    if listeners.is_empty() && on_handler.is_none() {
        return Ok(false);
    }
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

    let event_obj = match custom_event {
        Some(ev) => ev,
        None => {
            let ev = crate::js::event_ctors::build_event_object(
                vm, event_name, false, false, None, target_obj,
            )?;
            JsValue::from_handle(ev)
        }
    };
    if let Some(ev_h) = event_obj.as_handle() {
        crate::js::event_ctors::set_event_dispatching(vm, ev_h, true);
        crate::js::event_ctors::set_event_composed_path(
            vm,
            ev_h,
            vec![crate::js::event_ctors::EventPathEntry {
                target: target_obj,
                closed_depth: 0,
            }],
        );
        crate::js::event_ctors::set_event_cursor(vm, ev_h, 2, target_obj);
    }

    let mut call_result = Ok(());
    if let Some(handler) = on_handler {
        let active_doc = active_doc_id(vm);
        if let Err(err) = call_in_doc(vm, active_doc, handler, target_obj, &[event_obj]) {
            call_result = Err(err);
        }
    }
    if call_result.is_ok() {
        call_result = invoke_lifecycle_list(vm, &listeners, target_obj, event_obj);
    }
    let prevented = event_obj
        .as_handle()
        .is_some_and(|ev_h| crate::js::event_ctors::event_flags(vm, ev_h).2);
    if let Some(ev_h) = event_obj.as_handle() {
        crate::js::event_ctors::clear_event_composed_path(vm, ev_h);
        crate::js::event_ctors::set_event_cursor(
            vm,
            ev_h,
            crate::js::event_ctors::EVENT_PHASE_NONE,
            JsValue::null(),
        );
        crate::js::event_ctors::set_event_dispatching(vm, ev_h, false);
    }
    let _ = with_bridge(vm, |state| {
        state.event_dispatch_depth = state.event_dispatch_depth.saturating_sub(1);
    });
    call_result?;
    Ok(prevented)
}
