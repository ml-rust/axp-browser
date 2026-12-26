//! Bounded `MutationObserver`, DOM traversal accessors, `insertBefore`, and `form.submit()`.

use std::any::Any;
use std::collections::HashMap;

use ecmar::{EcmaResult, Handle, HeapKind, HostData, JsValue, Vm};

use crate::dom::NO_NODE;
use crate::error::CoreEngineError;
use crate::js::backend::WatchdogTimer;
use crate::js::dom_bridge::with_bridge;
use crate::js::dom_ranges::build_dom_rect;
pub(crate) use crate::js::dom_ranges::{
    document_create_document_fragment, document_create_range, document_create_tree_walker,
};
use crate::js::ecmar_rt::{
    alloc_array, alloc_object, arg, define_method, define_readonly_prop, get_prop, get_this_data,
    get_vm_data, get_vm_data_mut, install_host_data_object, js_null, js_num, js_str, js_undef,
    pin_internal_gc_root, range_error, set_prop, set_vm_data, type_error,
};
use crate::js::element::{
    ElementHandle, make_element_object, read_handle_from_value, require_live_handle,
};
use crate::js::gc_roots::{push_gc_root, restore_gc_roots, save_gc_roots};
use crate::js::iframe::with_doc_dom;
use crate::js::iframe_lifecycle::{active_doc_id, call_in_doc};
pub(crate) use crate::js::observer_proto::{
    element_get_children, element_get_first_element_child, element_get_id, element_get_parent_node,
    element_get_tag_name, element_set_id, element_submit,
};

const MAX_PARENT_HOPS: usize = 512;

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
    pub(crate) owner_doc_id: Option<u32>,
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
    wrappers: HashMap<u64, Handle>,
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
        for &w in self.wrappers.values() {
            visitor(JsValue::from_handle(w));
        }
    }
}

/// Registry of active `MutationObserver` instances stored on `Vm`.
#[derive(Default)]
pub(crate) struct ObserverStore {
    pub(crate) entries: Vec<ObserverEntry>,
    gc_root: Option<Handle>,
    proto: Option<Handle>,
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
    pin_internal_gc_root(vm, holder);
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
    let (ctor, proto) = vm.create_constructor(Box::new(mutation_observer_ctor))?;
    crate::js::ecmar_rt::define_to_string_tag(vm, proto, "MutationObserver")?;
    define_method(vm, proto, "observe", Box::new(observer_observe))?;
    define_method(vm, proto, "disconnect", Box::new(observer_disconnect))?;
    define_method(vm, proto, "takeRecords", Box::new(observer_take_records))?;
    pin_internal_gc_root(vm, proto);
    set_vm_data(
        vm,
        ObserverStore {
            proto: Some(proto),
            ..ObserverStore::default()
        },
    );
    let val = JsValue::from_handle(ctor);
    set_prop(vm, window, "MutationObserver", val)?;
    vm.set_global("MutationObserver", val);
    Ok(())
}

fn get_or_build_observer_object(vm: &mut Vm, id: u64) -> EcmaResult<Handle> {
    let (root, proto) = get_vm_data::<ObserverStore>(vm)
        .map(|s| (s.gc_root, s.proto))
        .unwrap_or((None, None));
    if let Some(root) = root
        && let Some(roots) = vm.host_data::<ObserverGcRoots>(root)
        && let Some(&cached) = roots.wrappers.get(&id)
    {
        return Ok(cached);
    }
    let obj = install_host_data_object(
        vm,
        proto.or_else(|| vm.object_proto()),
        ObserverHandle { id },
    )?;
    let root = match root {
        Some(r) => r,
        None => ensure_observer_gc_root(vm)?,
    };
    if let Some(roots) = vm.host_data_mut::<ObserverGcRoots>(root) {
        roots.wrappers.insert(id, obj);
    }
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
    let (ctor, proto) = vm.create_constructor(Box::new(resize_observer_ctor))?;
    crate::js::ecmar_rt::define_to_string_tag(vm, proto, "ResizeObserver")?;
    let val = JsValue::from_handle(ctor);
    set_prop(vm, window, "ResizeObserver", val)?;
    vm.set_global("ResizeObserver", val);
    Ok(())
}

/// Measure an element's laid-out width/height, falling back to attributes or viewport.
pub(crate) fn measure_element_box(vm: &mut Vm, handle: &ElementHandle) -> (f64, f64) {
    let env = super::dom_extras::current_media_env(vm);
    crate::js::doc_layout_cache::compute_doc_layout(vm, handle.doc_id, |dom, tree| {
        let Some(node) = dom.get_checked(handle.slot, handle.generation) else {
            return (0.0, 0.0);
        };
        let is_vp = node
            .tag()
            .is_some_and(|t| t.eq_ignore_ascii_case("body") || t.eq_ignore_ascii_case("html"));
        let layout_rect = tree.bounding_client_rect(handle.slot, 0.0, 0.0);
        let (lw, lh) =
            layout_rect.map_or((0.0, 0.0), |r| (f64::from(r.width), f64::from(r.height)));
        let attr_w = node
            .attr("width")
            .and_then(|v| v.trim().trim_end_matches("px").parse::<f64>().ok())
            .filter(|v| v.is_finite() && *v >= 0.0);
        let attr_h = node
            .attr("height")
            .and_then(|v| v.trim().trim_end_matches("px").parse::<f64>().ok())
            .filter(|v| v.is_finite() && *v >= 0.0);
        let w = if lw > 0.0 {
            lw
        } else {
            attr_w.unwrap_or(if is_vp {
                f64::from(env.viewport_width)
            } else {
                0.0
            })
        };
        let h = if lh > 0.0 {
            lh
        } else {
            attr_h.unwrap_or(if is_vp {
                f64::from(env.viewport_height)
            } else {
                0.0
            })
        };
        (w, h)
    })
    .unwrap_or((0.0, 0.0))
}

struct ResizeObsState {
    doc_id: Option<u32>,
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
    pin_internal_gc_root(vm, holder);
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
    let mark = save_gc_roots(vm);
    push_gc_root(vm, observer);
    let res = (|| -> EcmaResult<()> {
        let (doc_id, cb) = {
            let Some(st) = get_this_data::<ResizeObsState>(vm, observer) else {
                return Ok(());
            };
            if !st.targets.borrow().contains(&target) {
                return Ok(());
            }
            (st.doc_id, st.callback)
        };
        push_gc_root(vm, cb);
        let entry = build_resize_entry(vm, target)?;
        let arr = alloc_array(vm, vec![entry])?;
        let _ = call_in_doc(
            vm,
            doc_id,
            cb,
            observer,
            &[JsValue::from_handle(arr), observer],
        )?;
        Ok(())
    })();
    restore_gc_roots(vm, mark);
    res?;
    Ok(js_undef())
}

fn resize_observer_ctor(vm: &mut Vm, _this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let cb = arg(args, 0);
    if !is_callable(cb) {
        return Err(type_error("ResizeObserver requires a callable callback"));
    }
    let st = ResizeObsState {
        doc_id: active_doc_id(vm),
        callback: cb,
        targets: std::cell::RefCell::new(Vec::new()),
    };
    let obj = install_host_data_object(vm, vm.object_proto(), st)?;
    define_method(vm, obj, "observe", Box::new(ro_observe))?;
    define_method(vm, obj, "unobserve", Box::new(ro_unobserve))?;
    define_method(vm, obj, "disconnect", Box::new(ro_disconnect))?;
    Ok(JsValue::from_handle(obj))
}

fn build_size_box(vm: &mut Vm, w: f64, h: f64) -> EcmaResult<Handle> {
    let b = alloc_object(vm)?;
    define_readonly_prop(vm, b, "inlineSize", js_num(w))?;
    define_readonly_prop(vm, b, "blockSize", js_num(h))?;
    alloc_array(vm, vec![JsValue::from_handle(b)])
}

fn build_resize_entry(vm: &mut Vm, target: ElementHandle) -> EcmaResult<JsValue> {
    let (w, h) = measure_element_box(vm, &target);
    let content_rect = build_dom_rect(vm, 0.0, 0.0, w, h)?;
    let b_arr = build_size_box(vm, w, h)?;
    let c_arr = build_size_box(vm, w, h)?;
    let entry = alloc_object(vm)?;
    crate::js::idl_core_ctors::set_instance_proto(vm, entry, "ResizeObserverEntry");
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
        crate::js::web_apis::push_zero_delay_task(vm, cb, None)?;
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
    let (id, max_observers, owner_doc_id) = with_bridge(vm, |state| {
        let next = state.next_observer_id;
        state.next_observer_id = state.next_observer_id.saturating_add(1);
        (next, state.limits.max_observers, state.active_doc)
    })?;
    let root = ensure_observer_gc_root(vm)?;
    let store = get_vm_data_mut::<ObserverStore>(vm)
        .ok_or_else(|| type_error("MutationObserver store not initialized"))?;
    if store.entries.len() >= max_observers {
        return Err(range_error("maximum MutationObserver instances exceeded"));
    }
    store.entries.push(ObserverEntry {
        id,
        owner_doc_id,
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
    Ok(JsValue::from_handle(get_or_build_observer_object(vm, id)?))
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
        roots.wrappers.remove(&id);
    }
    Ok(js_undef())
}

/// Remove `MutationObserver` entries targeting child iframe `doc_id` and evict their GC roots.
pub(crate) fn remove_doc_observers(vm: &mut Vm, doc_id: u32) {
    let (removed_ids, gc_root) = {
        let Some(store) = get_vm_data_mut::<ObserverStore>(vm) else {
            return;
        };
        let mut removed = Vec::new();
        store.entries.retain(|entry| {
            let drop = entry.owner_doc_id == Some(doc_id)
                || entry
                    .target
                    .as_ref()
                    .is_some_and(|t| t.doc_id == Some(doc_id));
            if drop {
                removed.push(entry.id);
            }
            !drop
        });
        (removed, store.gc_root)
    };
    if !removed_ids.is_empty()
        && let Some(root) = gc_root
        && let Some(roots) = vm.host_data_mut::<ObserverGcRoots>(root)
    {
        for id in removed_ids {
            roots.callbacks.remove(&id);
            roots.wrappers.remove(&id);
        }
    }
    if let Some(root) = get_vm_data::<ResizeQueueRoot>(vm).map(|r| r.0)
        && let Some(queue) = vm.host_data_mut::<ResizeObserverQueue>(root)
    {
        queue
            .entries
            .retain(|(_, target)| target.doc_id != Some(doc_id));
    }
}

fn record_kind_matches(entry: &ObserverEntry, record_type: &str) -> bool {
    match record_type {
        "childList" => entry.child_list,
        "attributes" => entry.attributes,
        _ => false,
    }
}

/// Queue a mutation record into all matching active observers.
pub(crate) fn record_mutation(vm: &mut Vm, record: MutationRecordData) {
    let (has_match, needs_ancestors) =
        get_vm_data::<ObserverStore>(vm).map_or((false, false), |store| {
            let (mut any, mut subtree) = (false, false);
            for entry in &store.entries {
                if entry.active
                    && entry.target.is_some()
                    && record_kind_matches(entry, record.record_type)
                {
                    any = true;
                    if entry.subtree {
                        subtree = true;
                        break;
                    }
                }
            }
            (any, subtree)
        });
    if !has_match {
        return;
    }

    let Ok((max_records, ancestors)) = with_doc_dom(vm, record.target.doc_id, |state| {
        let mut chain = Vec::new();
        if needs_ancestors {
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
        }
        (state.limits.max_mutation_records, chain)
    }) else {
        return;
    };

    let Some(store) = get_vm_data_mut::<ObserverStore>(vm) else {
        return;
    };
    for entry in &mut store.entries {
        if !entry.active
            || entry.records.len() >= max_records
            || !record_kind_matches(entry, record.record_type)
        {
            continue;
        }
        let Some(ref target) = entry.target else {
            continue;
        };
        if *target == record.target
            || (entry.subtree && ancestors.contains(&(target.slot, target.generation)))
        {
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

/// Return whether any active `MutationObserver` is watching `"attributes"` records.
pub(crate) fn has_active_attribute_observer(vm: &Vm) -> bool {
    get_vm_data::<ObserverStore>(vm).is_some_and(|store| {
        store
            .entries
            .iter()
            .any(|entry| entry.active && entry.attributes && entry.target.is_some())
    })
}

/// Record an `"attributes"` mutation for `attr_name` on `target`.
pub(crate) fn record_attribute_mutation(vm: &mut Vm, target: ElementHandle, attr_name: &str) {
    if !has_active_attribute_observer(vm) {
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
        crate::js::idl_core_ctors::set_instance_proto(vm, obj, "MutationRecord");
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
            (entry.id, entry.owner_doc_id, entry.callback, records)
        };
        let (observer_id, owner_doc_id, callback, records) = pending;
        let mark = save_gc_roots(vm);
        push_gc_root(vm, callback);
        let res = (|| -> Result<(), CoreEngineError> {
            let records_val = build_record_array(vm, records)
                .map_err(|e| CoreEngineError::Script(e.to_string()))?;
            push_gc_root(vm, records_val);
            let observer_val = JsValue::from_handle(
                get_or_build_observer_object(vm, observer_id)
                    .map_err(|e| CoreEngineError::Script(e.to_string()))?,
            );
            push_gc_root(vm, observer_val);
            let _ = call_in_doc(
                vm,
                owner_doc_id,
                callback,
                js_undef(),
                &[records_val, observer_val],
            )
            .map_err(|e| CoreEngineError::Script(e.to_string()))?;
            Ok(())
        })();
        restore_gc_roots(vm, mark);
        res?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {

    use crate::dom::parse_html_chunked;
    use crate::js::backend::JsLimits;
    use crate::js::realm::FrameJsRealm;

    #[test]
    fn resize_observer_fires_asynchronously_after_observe() {
        let mut dom = parse_html_chunked(
            r#"<!doctype html><html><body><div id="box" style="width: 320px; height: 180px;"></div><div id="out"></div></body></html>"#,
        );
        let mut realm = FrameJsRealm::new(1);
        let cache = crate::js::FetchCacheMap::default();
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
        let cache = crate::js::FetchCacheMap::default();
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
