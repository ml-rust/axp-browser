//! Bounded `MutationObserver`, DOM traversal accessors, `insertBefore`, and `form.submit()`.

use std::any::Any;
use std::collections::HashMap;

use ecmar::{EcmaResult, Handle, HeapKind, HostData, JsValue, Vm};

use crate::dom::{NO_NODE, NodeKind};
use crate::error::CoreEngineError;
use crate::js::backend::WatchdogTimer;
use crate::js::dom_bridge::{check_string_limit, with_bridge};
use crate::js::dom_ranges::build_dom_rect;
pub(crate) use crate::js::dom_ranges::{
    document_create_document_fragment, document_create_range, document_create_tree_walker,
    document_element_from_point,
};
use crate::js::ecmar_rt::{
    alloc_array, alloc_object, arg, arg_str, define_method, define_readonly_prop, get_prop,
    get_this_data, get_vm_data, get_vm_data_mut, install_host_data_object, js_null, js_num, js_str,
    js_undef, range_error, set_prop, set_vm_data, type_error,
};
use crate::js::element::{
    ElementHandle, make_element_object, read_handle_from_value, require_live_handle,
};
use crate::js::events::dispatch_event_on_handle;
use crate::js::iframe::with_doc_dom;

const MAX_CHILDREN_RESULTS: usize = 4_096;
const MAX_SUBMITTED_FORMS: usize = 64;
const MAX_PARENT_HOPS: usize = 512;
const OBSERVER_ROOTS_GLOBAL: &str = "__axp_observer_roots";
const RESIZE_QUEUE_GLOBAL: &str = "__axp_resize_observer_queue";

/// Recorded DOM mutation delivered to matching [`ObserverEntry`] instances.
#[derive(Clone, Debug)]
pub(crate) struct MutationRecordData {
    pub(crate) record_type: &'static str,
    pub(crate) target: ElementHandle,
    pub(crate) attribute_name: Option<String>,
    pub(crate) added_nodes: Vec<ElementHandle>,
    pub(crate) removed_nodes: Vec<ElementHandle>,
}

/// One registered `MutationObserver` instance.
#[derive(Clone)]
pub(crate) struct ObserverEntry {
    pub(crate) id: u64,
    pub(crate) callback: JsValue,
    pub(crate) active: bool,
    pub(crate) target: Option<ElementHandle>,
    pub(crate) child_list: bool,
    pub(crate) attributes: bool,
    pub(crate) subtree: bool,
    pub(crate) records: Vec<MutationRecordData>,
}

#[derive(Default)]
struct ObserverGcRoots {
    callbacks: HashMap<u64, JsValue>,
}

impl HostData for ObserverGcRoots {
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

/// Registry of active `MutationObserver` instances stored on `Vm`.
#[derive(Default)]
pub(crate) struct ObserverStore {
    pub(crate) entries: Vec<ObserverEntry>,
    gc_root: Option<Handle>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct ObserverHandle {
    id: u64,
}

impl HostData for ObserverHandle {
    fn as_any(&self) -> &dyn Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }
}

fn ensure_observer_gc_root(vm: &mut Vm) -> EcmaResult<Handle> {
    if let Some(root) = get_vm_data::<ObserverStore>(vm).and_then(|s| s.gc_root) {
        return Ok(root);
    }
    let holder = vm.heap.alloc_object(None)?;
    vm.set_host_data(holder, Box::new(ObserverGcRoots::default()))?;
    vm.set_global(OBSERVER_ROOTS_GLOBAL, JsValue::from_handle(holder));
    if let Some(store) = get_vm_data_mut::<ObserverStore>(vm) {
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

/// Register the `MutationObserver` constructor on globals and `window`.
pub(crate) fn install_mutation_observer(vm: &mut Vm, window: Handle) -> EcmaResult<()> {
    set_vm_data(vm, ObserverStore::default());
    let (ctor, _proto) = vm.create_constructor(Box::new(mutation_observer_ctor))?;
    let val = JsValue::from_handle(ctor);
    set_prop(vm, window, "MutationObserver", val)?;
    vm.set_global("MutationObserver", val);
    Ok(())
}

fn build_observer_object(vm: &mut Vm, id: u64) -> EcmaResult<Handle> {
    let obj = install_host_data_object(vm, vm.object_proto(), ObserverHandle { id })?;
    define_method(vm, obj, "observe", Box::new(observer_observe))?;
    define_method(vm, obj, "disconnect", Box::new(observer_disconnect))?;
    define_method(vm, obj, "takeRecords", Box::new(observer_take_records))?;
    Ok(obj)
}

fn observer_take_records(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let id =
        read_observer_id(vm, this).ok_or_else(|| type_error("invalid MutationObserver handle"))?;
    let records = match get_vm_data_mut::<ObserverStore>(vm) {
        Some(store) => store
            .entries
            .iter_mut()
            .find(|e| e.id == id)
            .map(|e| std::mem::take(&mut e.records))
            .unwrap_or_default(),
        None => {
            let empty = alloc_array(vm, Vec::new())?;
            return Ok(JsValue::from_handle(empty));
        }
    };
    build_record_array(vm, records)
}

/// Register the `ResizeObserver` constructor on globals and `window`.
pub(crate) fn install_resize_observer(vm: &mut Vm, window: Handle) -> EcmaResult<()> {
    let (ctor, _proto) = vm.create_constructor(Box::new(resize_observer_ctor))?;
    let val = JsValue::from_handle(ctor);
    set_prop(vm, window, "ResizeObserver", val)?;
    vm.set_global("ResizeObserver", val);
    Ok(())
}

/// Measure an element's width/height from attributes (falling back to viewport for `html`/`body`).
pub(crate) fn measure_element_box(vm: &Vm, handle: &ElementHandle) -> (f64, f64) {
    with_doc_dom(vm, handle.doc_id, |state| {
        let Some(node) = state.dom.get_checked(handle.slot, handle.generation) else {
            return (0.0, 0.0);
        };
        let is_vp = node
            .tag()
            .is_some_and(|t| t.eq_ignore_ascii_case("body") || t.eq_ignore_ascii_case("html"));
        let default_w = if is_vp { 1280.0 } else { 0.0 };
        let default_h = if is_vp { 720.0 } else { 0.0 };
        let w = node
            .attr("width")
            .and_then(|v| v.trim().trim_end_matches("px").parse::<f64>().ok())
            .unwrap_or(default_w);
        let h = node
            .attr("height")
            .and_then(|v| v.trim().trim_end_matches("px").parse::<f64>().ok())
            .unwrap_or(default_h);
        (w, h)
    })
    .unwrap_or((0.0, 0.0))
}

struct ResizeObsState {
    callback: JsValue,
    targets: std::cell::RefCell<Vec<ElementHandle>>,
}

impl HostData for ResizeObsState {
    fn as_any(&self) -> &dyn Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }

    fn trace(&self, visitor: &mut dyn FnMut(JsValue)) {
        visitor(self.callback);
    }
}

#[derive(Default)]
struct ResizeObserverQueue {
    entries: Vec<(JsValue, ElementHandle)>,
}

impl HostData for ResizeObserverQueue {
    fn as_any(&self) -> &dyn Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }

    fn trace(&self, visitor: &mut dyn FnMut(JsValue)) {
        for (obs, _) in &self.entries {
            visitor(*obs);
        }
    }
}

#[derive(Clone, Copy)]
struct ResizeQueueRoot(Handle);

fn ensure_resize_queue(vm: &mut Vm) -> EcmaResult<Handle> {
    if let Some(root) = get_vm_data::<ResizeQueueRoot>(vm).map(|r| r.0) {
        return Ok(root);
    }
    let holder = vm.heap.alloc_object(None)?;
    vm.set_host_data(holder, Box::new(ResizeObserverQueue::default()))?;
    vm.set_global(RESIZE_QUEUE_GLOBAL, JsValue::from_handle(holder));
    set_vm_data(vm, ResizeQueueRoot(holder));
    Ok(holder)
}

fn deliver_next_resize_observer(
    vm: &mut Vm,
    _this: JsValue,
    _args: &[JsValue],
) -> EcmaResult<JsValue> {
    let Some(root) = get_vm_data::<ResizeQueueRoot>(vm).map(|r| r.0) else {
        return Ok(js_undef());
    };
    let next = vm
        .host_data_mut::<ResizeObserverQueue>(root)
        .and_then(|queue| {
            if queue.entries.is_empty() {
                None
            } else {
                Some(queue.entries.remove(0))
            }
        });
    let Some((observer, target)) = next else {
        return Ok(js_undef());
    };
    let cb = {
        let Some(st) = get_this_data::<ResizeObsState>(vm, observer) else {
            return Ok(js_undef());
        };
        if !st.targets.borrow().contains(&target) {
            return Ok(js_undef());
        }
        st.callback
    };
    let entry = build_resize_entry(vm, target)?;
    let arr = alloc_array(vm, vec![entry])?;
    let _ = vm.call_value(cb, observer, &[JsValue::from_handle(arr), observer])?;
    Ok(js_undef())
}

fn resize_observer_ctor(vm: &mut Vm, _this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let cb = arg(args, 0);
    if !is_callable(cb) {
        return Err(type_error("ResizeObserver requires a callable callback"));
    }
    let st = ResizeObsState {
        callback: cb,
        targets: std::cell::RefCell::new(Vec::new()),
    };
    let obj = install_host_data_object(vm, vm.object_proto(), st)?;
    define_method(vm, obj, "observe", Box::new(ro_observe))?;
    define_method(vm, obj, "unobserve", Box::new(ro_unobserve))?;
    define_method(vm, obj, "disconnect", Box::new(ro_disconnect))?;
    Ok(JsValue::from_handle(obj))
}

fn build_resize_entry(vm: &mut Vm, target: ElementHandle) -> EcmaResult<JsValue> {
    let (w, h) = measure_element_box(vm, &target);
    let content_rect = build_dom_rect(vm, 0.0, 0.0, w, h)?;
    let border_box = alloc_object(vm)?;
    define_readonly_prop(vm, border_box, "inlineSize", js_num(w))?;
    define_readonly_prop(vm, border_box, "blockSize", js_num(h))?;
    let content_box = alloc_object(vm)?;
    define_readonly_prop(vm, content_box, "inlineSize", js_num(w))?;
    define_readonly_prop(vm, content_box, "blockSize", js_num(h))?;
    let b_arr = alloc_array(vm, vec![JsValue::from_handle(border_box)])?;
    let c_arr = alloc_array(vm, vec![JsValue::from_handle(content_box)])?;
    let entry = alloc_object(vm)?;
    let t_val = JsValue::from_handle(make_element_object(target, vm)?);
    define_readonly_prop(vm, entry, "target", t_val)?;
    define_readonly_prop(vm, entry, "contentRect", JsValue::from_handle(content_rect))?;
    define_readonly_prop(vm, entry, "borderBoxSize", JsValue::from_handle(b_arr))?;
    define_readonly_prop(vm, entry, "contentBoxSize", JsValue::from_handle(c_arr))?;
    Ok(JsValue::from_handle(entry))
}

fn ro_observe(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let target = require_live_handle(vm, arg(args, 0))?;
    let added = {
        let Some(st) = get_this_data::<ResizeObsState>(vm, this) else {
            return Ok(js_undef());
        };
        let mut t = st.targets.borrow_mut();
        if t.contains(&target) {
            false
        } else {
            t.push(target.clone());
            true
        }
    };
    if added {
        let root = ensure_resize_queue(vm)?;
        if let Some(queue) = vm.host_data_mut::<ResizeObserverQueue>(root) {
            queue.entries.push((this, target));
        }
        let cb = vm.alloc_host_method(Box::new(deliver_next_resize_observer))?;
        vm.enqueue_microtask(cb);
    }
    Ok(js_undef())
}

fn ro_unobserve(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    if let Some(target) = read_handle_from_value(vm, arg(args, 0))
        && let Some(st) = get_this_data::<ResizeObsState>(vm, this)
    {
        st.targets.borrow_mut().retain(|t| t != &target);
    }
    Ok(js_undef())
}

fn ro_disconnect(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    if let Some(st) = get_this_data::<ResizeObsState>(vm, this) {
        st.targets.borrow_mut().clear();
    }
    Ok(js_undef())
}

fn mutation_observer_ctor(vm: &mut Vm, _this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let callback = arg(args, 0);
    if !is_callable(callback) {
        return Err(type_error("MutationObserver requires a callable callback"));
    }
    let (id, max_observers) = with_bridge(vm, |state| {
        let next = state.next_observer_id;
        state.next_observer_id = state.next_observer_id.saturating_add(1);
        (next, state.limits.max_observers)
    })?;
    let root = ensure_observer_gc_root(vm)?;
    let store = get_vm_data_mut::<ObserverStore>(vm)
        .ok_or_else(|| type_error("MutationObserver store not initialized"))?;
    if store.entries.len() >= max_observers {
        return Err(range_error("maximum MutationObserver instances exceeded"));
    }
    store.entries.push(ObserverEntry {
        id,
        callback,
        active: false,
        target: None,
        child_list: false,
        attributes: false,
        subtree: false,
        records: Vec::new(),
    });
    if let Some(roots) = vm.host_data_mut::<ObserverGcRoots>(root) {
        roots.callbacks.insert(id, callback);
    }
    Ok(JsValue::from_handle(build_observer_object(vm, id)?))
}

fn read_observer_id(vm: &Vm, this: JsValue) -> Option<u64> {
    get_this_data::<ObserverHandle>(vm, this).map(|h| h.id)
}

fn observer_observe(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let id =
        read_observer_id(vm, this).ok_or_else(|| type_error("invalid MutationObserver handle"))?;
    let target = require_live_handle(vm, arg(args, 0))?;
    let options = arg(args, 1)
        .as_handle()
        .ok_or_else(|| type_error("observe requires an options object"))?;
    let child_list = get_prop(vm, options, "childList").is_ok_and(|v| vm.is_truthy(v));
    let attributes = get_prop(vm, options, "attributes").is_ok_and(|v| vm.is_truthy(v));
    let subtree = get_prop(vm, options, "subtree").is_ok_and(|v| vm.is_truthy(v));

    let store = get_vm_data_mut::<ObserverStore>(vm)
        .ok_or_else(|| type_error("MutationObserver store not initialized"))?;
    if let Some(entry) = store.entries.iter_mut().find(|e| e.id == id) {
        entry.target = Some(target);
        entry.child_list = child_list;
        entry.attributes = attributes;
        entry.subtree = subtree;
        entry.active = child_list || attributes;
    }
    Ok(js_undef())
}

fn observer_disconnect(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let id =
        read_observer_id(vm, this).ok_or_else(|| type_error("invalid MutationObserver handle"))?;
    let root = if let Some(store) = get_vm_data_mut::<ObserverStore>(vm) {
        store.entries.retain(|e| e.id != id);
        store.gc_root
    } else {
        None
    };
    if let Some(root) = root
        && let Some(roots) = vm.host_data_mut::<ObserverGcRoots>(root)
    {
        roots.callbacks.remove(&id);
    }
    Ok(js_undef())
}

/// Queue a mutation record into all matching active observers.
pub(crate) fn record_mutation(vm: &mut Vm, record: MutationRecordData) {
    let has_matching_observer = get_vm_data::<ObserverStore>(vm).is_some_and(|store| {
        store.entries.iter().any(|entry| {
            entry.active
                && entry.target.is_some()
                && match record.record_type {
                    "childList" => entry.child_list,
                    "attributes" => entry.attributes,
                    _ => false,
                }
        })
    });
    if !has_matching_observer {
        return;
    }

    let Ok((max_records, ancestors)) = with_doc_dom(vm, record.target.doc_id, |state| {
        let mut chain = Vec::new();
        let mut current = state
            .dom
            .get(record.target.slot)
            .map_or(NO_NODE, |s| s.parent);
        let mut hops = 0usize;
        while current != NO_NODE && hops < MAX_PARENT_HOPS {
            if let Some(slot) = state.dom.get(current) {
                chain.push((current, slot.generation));
                current = slot.parent;
            } else {
                break;
            }
            hops = hops.saturating_add(1);
        }
        (state.limits.max_mutation_records, chain)
    }) else {
        return;
    };

    let Some(store) = get_vm_data_mut::<ObserverStore>(vm) else {
        return;
    };
    for entry in &mut store.entries {
        if !entry.active || entry.records.len() >= max_records {
            continue;
        }
        let kind_matches = match record.record_type {
            "childList" => entry.child_list,
            "attributes" => entry.attributes,
            _ => false,
        };
        if !kind_matches {
            continue;
        }
        let Some(ref target) = entry.target else {
            continue;
        };
        let target_matches = *target == record.target
            || (entry.subtree && ancestors.contains(&(target.slot, target.generation)));
        if target_matches {
            entry.records.push(record.clone());
        }
    }
}

/// Return whether any active `MutationObserver` is watching `"childList"` records.
pub(crate) fn has_active_child_list_observer(vm: &Vm) -> bool {
    get_vm_data::<ObserverStore>(vm).is_some_and(|store| {
        store
            .entries
            .iter()
            .any(|entry| entry.active && entry.child_list && entry.target.is_some())
    })
}

/// Record an `"attributes"` mutation for `attr_name` on `target`.
pub(crate) fn record_attribute_mutation(vm: &mut Vm, target: ElementHandle, attr_name: &str) {
    let has_attr_observer = get_vm_data::<ObserverStore>(vm).is_some_and(|store| {
        store
            .entries
            .iter()
            .any(|entry| entry.active && entry.attributes && entry.target.is_some())
    });
    if !has_attr_observer {
        return;
    }
    record_mutation(
        vm,
        MutationRecordData {
            record_type: "attributes",
            target,
            attribute_name: Some(attr_name.to_ascii_lowercase()),
            added_nodes: Vec::new(),
            removed_nodes: Vec::new(),
        },
    );
}

/// Record a `"childList"` mutation on `parent`.
pub(crate) fn record_child_list_mutation(
    vm: &mut Vm,
    parent: ElementHandle,
    added_nodes: Vec<ElementHandle>,
    removed_nodes: Vec<ElementHandle>,
) {
    record_mutation(
        vm,
        MutationRecordData {
            record_type: "childList",
            target: parent,
            attribute_name: None,
            added_nodes,
            removed_nodes,
        },
    );
}

fn build_record_array(vm: &mut Vm, records: Vec<MutationRecordData>) -> EcmaResult<JsValue> {
    let mut items = Vec::with_capacity(records.len());
    for rec in records {
        let mut added_vals = Vec::with_capacity(rec.added_nodes.len());
        for handle in rec.added_nodes {
            added_vals.push(JsValue::from_handle(make_element_object(handle, vm)?));
        }
        let mut removed_vals = Vec::with_capacity(rec.removed_nodes.len());
        for handle in rec.removed_nodes {
            removed_vals.push(JsValue::from_handle(make_element_object(handle, vm)?));
        }
        let added = alloc_array(vm, added_vals)?;
        let removed = alloc_array(vm, removed_vals)?;
        let attr_val = match rec.attribute_name {
            Some(n) => js_str(vm, &n)?,
            None => js_null(),
        };
        let target_val = JsValue::from_handle(make_element_object(rec.target, vm)?);
        let type_val = js_str(vm, rec.record_type)?;
        let obj = alloc_object(vm)?;
        define_readonly_prop(vm, obj, "type", type_val)?;
        define_readonly_prop(vm, obj, "target", target_val)?;
        define_readonly_prop(vm, obj, "attributeName", attr_val)?;
        define_readonly_prop(vm, obj, "addedNodes", JsValue::from_handle(added))?;
        define_readonly_prop(vm, obj, "removedNodes", JsValue::from_handle(removed))?;
        items.push(JsValue::from_handle(obj));
    }
    Ok(JsValue::from_handle(alloc_array(vm, items)?))
}

/// Drain pending `MutationObserver` records into registered callbacks up to `max_observer_drains`.
pub(crate) fn drain_mutation_observers(
    vm: &mut Vm,
    watchdog: Option<&WatchdogTimer>,
) -> Result<(), CoreEngineError> {
    let max_drains = with_bridge(vm, |state| state.limits.max_observer_drains)
        .map_err(|e| CoreEngineError::Script(e.to_string()))?;
    for _ in 0..max_drains {
        if let Some(wd) = watchdog {
            wd.check()?;
        }
        let pending = {
            let Some(store) = get_vm_data_mut::<ObserverStore>(vm) else {
                return Ok(());
            };
            let Some(entry) = store
                .entries
                .iter_mut()
                .find(|e| e.active && !e.records.is_empty())
            else {
                return Ok(());
            };
            let records = std::mem::take(&mut entry.records);
            (entry.id, entry.callback, records)
        };
        let (observer_id, callback, records) = pending;
        let records_val =
            build_record_array(vm, records).map_err(|e| CoreEngineError::Script(e.to_string()))?;
        let observer_val = JsValue::from_handle(
            build_observer_object(vm, observer_id)
                .map_err(|e| CoreEngineError::Script(e.to_string()))?,
        );
        vm.call_value(callback, js_undef(), &[records_val, observer_val])
            .map_err(|e| CoreEngineError::Script(e.to_string()))?;
    }
    Ok(())
}

/// Getter for `el.parentNode`.
pub(crate) fn element_get_parent_node(
    vm: &mut Vm,
    this: JsValue,
    _args: &[JsValue],
) -> EcmaResult<JsValue> {
    let handle = require_live_handle(vm, this)?;
    let mut is_doc_parent = false;
    let parent = with_doc_dom(vm, handle.doc_id, |state| {
        let node = state.dom.get_checked(handle.slot, handle.generation)?;
        if node.parent == NO_NODE {
            return None;
        }
        let parent_slot = state.dom.get(node.parent)?;
        if matches!(parent_slot.kind, NodeKind::Document) {
            is_doc_parent = true;
            return None;
        }
        Some(ElementHandle {
            slot: parent_slot.slot_index,
            generation: parent_slot.generation,
            doc_id: handle.doc_id,
        })
    })?;
    if is_doc_parent {
        if let Some(doc_id) = handle.doc_id {
            let frame_gen =
                with_bridge(vm, |st| st.child_frames.get(&doc_id).map(|c| c.generation))?
                    .unwrap_or(0);
            let doc = crate::js::iframe::get_or_create_child_document(vm, doc_id, frame_gen)?;
            return Ok(JsValue::from_handle(doc));
        }
        return Ok(vm.get_global("document").unwrap_or_else(js_null));
    }
    match parent {
        Some(h) => Ok(JsValue::from_handle(make_element_object(h, vm)?)),
        None => Ok(js_null()),
    }
}

/// Getter for `el.children` returning direct element children capped at `4_096`.
pub(crate) fn element_get_children(
    vm: &mut Vm,
    this: JsValue,
    _args: &[JsValue],
) -> EcmaResult<JsValue> {
    let handle = require_live_handle(vm, this)?;
    let handles = with_doc_dom(vm, handle.doc_id, |state| {
        let Some(node) = state.dom.get_checked(handle.slot, handle.generation) else {
            return Vec::new();
        };
        node.children
            .iter()
            .filter_map(|&idx| {
                let child = state.dom.get(idx)?;
                matches!(child.kind, NodeKind::Element { .. }).then_some(ElementHandle {
                    slot: child.slot_index,
                    generation: child.generation,
                    doc_id: handle.doc_id,
                })
            })
            .take(MAX_CHILDREN_RESULTS)
            .collect::<Vec<_>>()
    })?;
    let mut vals = Vec::with_capacity(handles.len());
    for child in handles {
        vals.push(JsValue::from_handle(make_element_object(child, vm)?));
    }
    Ok(JsValue::from_handle(alloc_array(vm, vals)?))
}

/// Getter for `el.firstElementChild`.
pub(crate) fn element_get_first_element_child(
    vm: &mut Vm,
    this: JsValue,
    _args: &[JsValue],
) -> EcmaResult<JsValue> {
    let handle = require_live_handle(vm, this)?;
    let first = with_doc_dom(vm, handle.doc_id, |state| {
        let node = state.dom.get_checked(handle.slot, handle.generation)?;
        node.children.iter().find_map(|&idx| {
            let child = state.dom.get(idx)?;
            matches!(child.kind, NodeKind::Element { .. }).then_some(ElementHandle {
                slot: child.slot_index,
                generation: child.generation,
                doc_id: handle.doc_id,
            })
        })
    })?;
    match first {
        Some(h) => Ok(JsValue::from_handle(make_element_object(h, vm)?)),
        None => Ok(js_null()),
    }
}

/// Getter for `el.tagName` returning uppercase ASCII tag for elements, `""` otherwise.
pub(crate) fn element_get_tag_name(
    vm: &mut Vm,
    this: JsValue,
    _args: &[JsValue],
) -> EcmaResult<JsValue> {
    let handle = require_live_handle(vm, this)?;
    let tag_name = with_doc_dom(vm, handle.doc_id, |state| {
        state
            .dom
            .get_checked(handle.slot, handle.generation)
            .and_then(|node| node.tag())
            .map(str::to_ascii_uppercase)
            .unwrap_or_default()
    })?;
    js_str(vm, &tag_name)
}

/// Getter for `el.id`.
pub(crate) fn element_get_id(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let handle = require_live_handle(vm, this)?;
    let id = with_doc_dom(vm, handle.doc_id, |state| {
        state
            .dom
            .get_checked(handle.slot, handle.generation)
            .and_then(|node| node.attr("id"))
            .unwrap_or_default()
            .to_owned()
    })?;
    js_str(vm, &id)
}

/// Setter for `el.id`.
pub(crate) fn element_set_id(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let handle = require_live_handle(vm, this)?;
    let value = arg_str(vm, args, 0);
    let max_bytes = with_bridge(vm, |state| state.limits.max_string_bytes)?;
    check_string_limit(&value, max_bytes, "id")?;
    let outcome = with_doc_dom(vm, handle.doc_id, |state| {
        if handle.slot == state.dom.document_slot() {
            return Err("HierarchyRequestError: cannot set id on document node");
        }
        if let Some(node) = state.dom.get_mut(handle.slot)
            && node.generation == handle.generation
        {
            node.set_attr("id", value);
            state.dom_mutated = true;
            return Ok(true);
        }
        Ok(false)
    })?;
    if outcome.map_err(|msg| ecmar::EcmaError::Thrown(msg.to_owned()))? {
        record_attribute_mutation(vm, handle, "id");
    }
    Ok(js_undef())
}

/// Implementation of `form.submit()`.
pub(crate) fn element_submit(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let handle = require_live_handle(vm, this)?;
    let form_key = with_doc_dom(vm, handle.doc_id, |state| {
        let slot = state.dom.get_checked(handle.slot, handle.generation)?;
        let id = slot
            .attr("id")
            .filter(|v| !v.is_empty())
            .map(str::to_owned)
            .unwrap_or_else(|| format!("slot:{}", handle.slot));
        Some(id)
    })?;
    let _ = dispatch_event_on_handle(handle, "submit", vm)?;
    if let Some(key) = form_key {
        with_bridge(vm, |state| {
            if state.submitted_forms.len() < MAX_SUBMITTED_FORMS {
                state.submitted_forms.push(key);
            }
        })?;
    }
    Ok(js_undef())
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use crate::dom::parse_html_chunked;
    use crate::js::backend::JsLimits;
    use crate::js::realm::FrameJsRealm;

    #[test]
    fn resize_observer_fires_asynchronously_after_observe() {
        let mut dom = parse_html_chunked(
            r#"<!doctype html><html><body><div id="box" width="320" height="180"></div><div id="out"></div></body></html>"#,
        );
        let mut realm = FrameJsRealm::new(1);
        let cache = HashMap::new();
        realm
            .eval_script(
                &mut dom,
                r#"
                var log = [];
                var box = document.getElementById("box");
                var ro = new ResizeObserver(function (entries) {
                    var r = entries[0].contentRect;
                    log.push("cb:" + r.width + "x" + r.height);
                    document.getElementById("out").textContent = log.join("|");
                });
                ro.observe(box);
                log.push("after-observe");
                document.getElementById("out").textContent = log.join("|");
                "#,
                JsLimits::default(),
                Some("http://127.0.0.1:8080/index.html"),
                None,
                &cache,
            )
            .expect("eval ResizeObserver");
        let out_slot = dom
            .iter_slots()
            .find(|s| s.attr("id") == Some("out"))
            .expect("out div");
        assert_eq!(
            dom.text_content(out_slot.slot_index),
            "after-observe|cb:320x180"
        );
    }

    #[test]
    fn resize_observer_unobserve_cancels_pending_notification() {
        let mut dom = parse_html_chunked(
            r#"<!doctype html><html><body><div id="box" width="100" height="50"></div><div id="out"></div></body></html>"#,
        );
        let mut realm = FrameJsRealm::new(1);
        let cache = HashMap::new();
        realm
            .eval_script(
                &mut dom,
                r#"
                var called = 0;
                var box = document.getElementById("box");
                var ro = new ResizeObserver(function () { called += 1; });
                ro.observe(box);
                ro.unobserve(box);
                document.getElementById("out").textContent = String(called);
                "#,
                JsLimits::default(),
                Some("http://127.0.0.1:8080/index.html"),
                None,
                &cache,
            )
            .expect("eval ResizeObserver unobserve");
        let out_slot = dom
            .iter_slots()
            .find(|s| s.attr("id") == Some("out"))
            .expect("out div");
        assert_eq!(dom.text_content(out_slot.slot_index), "0");
    }
}
