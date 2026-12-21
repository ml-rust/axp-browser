//! Bounded `MutationObserver`, DOM traversal accessors, `insertBefore`, and `form.submit()`.

use boa_engine::object::ObjectInitializer;
use boa_engine::object::builtins::JsArray;
use boa_engine::property::Attribute;
use boa_engine::{
    Context, Finalize, JsArgs, JsData, JsNativeError, JsObject, JsResult, JsString, JsValue,
    NativeFunction, Trace, js_string,
};
use boa_gc::GcRefCell;

use crate::dom::{NO_NODE, NodeKind};
use crate::error::CoreEngineError;
use crate::js::backend::WatchdogTimer;
use crate::js::dom_bridge::{check_string_limit, with_bridge};
pub(crate) use crate::js::dom_ranges::{
    document_create_document_fragment, document_create_range, document_create_tree_walker,
    document_element_from_point,
};
use crate::js::element::{
    ElementHandle, is_ancestor_or_too_deep, make_element_object, read_handle_from_value,
    require_live_handle,
};
use crate::js::events::dispatch_event_on_handle;
use crate::js::iframe::with_doc_dom;

const MAX_CHILDREN_RESULTS: usize = 4_096;
const MAX_SUBMITTED_FORMS: usize = 64;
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
#[derive(Clone, Trace, Finalize)]
pub(crate) struct ObserverEntry {
    #[unsafe_ignore_trace]
    pub(crate) id: u64,
    pub(crate) callback: JsObject,
    #[unsafe_ignore_trace]
    pub(crate) active: bool,
    #[unsafe_ignore_trace]
    pub(crate) target: Option<ElementHandle>,
    #[unsafe_ignore_trace]
    pub(crate) child_list: bool,
    #[unsafe_ignore_trace]
    pub(crate) attributes: bool,
    #[unsafe_ignore_trace]
    pub(crate) subtree: bool,
    #[unsafe_ignore_trace]
    pub(crate) records: Vec<MutationRecordData>,
}

/// GC-traced registry of active `MutationObserver` instances.
#[derive(Default, Trace, Finalize, JsData)]
pub(crate) struct ObserverStore {
    pub(crate) entries: GcRefCell<Vec<ObserverEntry>>,
}

#[derive(Clone, Debug, PartialEq, Eq, Trace, Finalize, JsData)]
struct ObserverHandle {
    #[unsafe_ignore_trace]
    id: u64,
}

/// Register the `MutationObserver` constructor on globals and `window`.
pub(crate) fn install_mutation_observer(
    context: &mut Context,
    window_obj: &JsObject,
) -> JsResult<()> {
    context.insert_data(ObserverStore::default());
    let ctor = boa_engine::object::FunctionObjectBuilder::new(
        context.realm(),
        NativeFunction::from_fn_ptr(mutation_observer_ctor),
    )
    .name(js_string!("MutationObserver"))
    .length(1)
    .constructor(true)
    .build();
    window_obj.set(js_string!("MutationObserver"), ctor.clone(), false, context)?;
    context.register_global_property(js_string!("MutationObserver"), ctor, Attribute::all())?;
    Ok(())
}

fn build_observer_object(id: u64, context: &mut Context) -> JsObject {
    ObjectInitializer::with_native_data(ObserverHandle { id }, context)
        .function(
            NativeFunction::from_fn_ptr(observer_observe),
            js_string!("observe"),
            2,
        )
        .function(
            NativeFunction::from_fn_ptr(observer_disconnect),
            js_string!("disconnect"),
            0,
        )
        .function(
            NativeFunction::from_fn_ptr(observer_take_records),
            js_string!("takeRecords"),
            0,
        )
        .build()
}

fn observer_take_records(
    this: &JsValue,
    _args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let id = read_observer_id(this)
        .ok_or_else(|| JsNativeError::typ().with_message("invalid MutationObserver handle"))?;
    let records = {
        let Some(store) = context.get_data::<ObserverStore>() else {
            return Ok(JsArray::new(context).into());
        };
        let mut entries = store.entries.try_borrow_mut().map_err(|_| {
            JsNativeError::error().with_message("MutationObserver store re-entrancy error")
        })?;
        entries
            .iter_mut()
            .find(|e| e.id == id)
            .map(|e| std::mem::take(&mut e.records))
            .unwrap_or_default()
    };
    build_record_array(records, context)
}

/// Register the `ResizeObserver` constructor on globals and `window`.
pub(crate) fn install_resize_observer(
    context: &mut Context,
    window_obj: &JsObject,
) -> JsResult<()> {
    let ctor = boa_engine::object::FunctionObjectBuilder::new(
        context.realm(),
        NativeFunction::from_fn_ptr(resize_observer_ctor),
    )
    .name(js_string!("ResizeObserver"))
    .length(1)
    .constructor(true)
    .build();
    window_obj.set(js_string!("ResizeObserver"), ctor.clone(), false, context)?;
    context.register_global_property(js_string!("ResizeObserver"), ctor, Attribute::all())?;
    Ok(())
}

fn ro_noop(_this: &JsValue, _args: &[JsValue], _context: &mut Context) -> JsResult<JsValue> {
    Ok(JsValue::undefined())
}

fn resize_observer_ctor(
    _this: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let _ = args
        .get_or_undefined(0)
        .as_object()
        .filter(|obj| obj.is_callable())
        .ok_or_else(|| {
            JsNativeError::typ().with_message("ResizeObserver requires a callable callback")
        })?;
    let obj = ObjectInitializer::new(context)
        .function(
            NativeFunction::from_fn_ptr(ro_noop),
            js_string!("observe"),
            1,
        )
        .function(
            NativeFunction::from_fn_ptr(ro_noop),
            js_string!("unobserve"),
            1,
        )
        .function(
            NativeFunction::from_fn_ptr(ro_noop),
            js_string!("disconnect"),
            0,
        )
        .build();
    Ok(obj.into())
}

fn mutation_observer_ctor(
    _this: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let callback = args
        .get_or_undefined(0)
        .as_object()
        .filter(|obj| obj.is_callable())
        .ok_or_else(|| {
            JsNativeError::typ().with_message("MutationObserver requires a callable callback")
        })?;
    let (id, max_observers) = with_bridge(context, |state| {
        let next = state.next_observer_id;
        state.next_observer_id = state.next_observer_id.saturating_add(1);
        (next, state.limits.max_observers)
    })?;
    {
        let store = context.get_data::<ObserverStore>().ok_or_else(|| {
            JsNativeError::error().with_message("MutationObserver store not initialized")
        })?;
        let mut entries = store.entries.try_borrow_mut().map_err(|_| {
            JsNativeError::error().with_message("MutationObserver store re-entrancy error")
        })?;
        if entries.len() >= max_observers {
            return Err(JsNativeError::range()
                .with_message("maximum MutationObserver instances exceeded")
                .into());
        }
        entries.push(ObserverEntry {
            id,
            callback,
            active: false,
            target: None,
            child_list: false,
            attributes: false,
            subtree: false,
            records: Vec::new(),
        });
    }
    Ok(build_observer_object(id, context).into())
}

fn read_observer_id(this: &JsValue) -> Option<u64> {
    let obj = this.as_object()?;
    let handle = obj.downcast_ref::<ObserverHandle>()?;
    Some(handle.id)
}

fn observer_observe(this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let id = read_observer_id(this)
        .ok_or_else(|| JsNativeError::typ().with_message("invalid MutationObserver handle"))?;
    let target = require_live_handle(args.get_or_undefined(0), context)?;
    let options = args
        .get_or_undefined(1)
        .as_object()
        .ok_or_else(|| JsNativeError::typ().with_message("observe requires an options object"))?;
    let child_list = options.get(js_string!("childList"), context)?.to_boolean();
    let attributes = options.get(js_string!("attributes"), context)?.to_boolean();
    let subtree = options.get(js_string!("subtree"), context)?.to_boolean();

    let store = context.get_data::<ObserverStore>().ok_or_else(|| {
        JsNativeError::error().with_message("MutationObserver store not initialized")
    })?;
    let mut entries = store.entries.try_borrow_mut().map_err(|_| {
        JsNativeError::error().with_message("MutationObserver store re-entrancy error")
    })?;
    if let Some(entry) = entries.iter_mut().find(|e| e.id == id) {
        entry.target = Some(target);
        entry.child_list = child_list;
        entry.attributes = attributes;
        entry.subtree = subtree;
        entry.active = child_list || attributes;
    }
    Ok(JsValue::undefined())
}

fn observer_disconnect(
    this: &JsValue,
    _args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let id = read_observer_id(this)
        .ok_or_else(|| JsNativeError::typ().with_message("invalid MutationObserver handle"))?;
    if let Some(store) = context.get_data::<ObserverStore>() {
        let mut entries = store.entries.try_borrow_mut().map_err(|_| {
            JsNativeError::error().with_message("MutationObserver store re-entrancy error")
        })?;
        entries.retain(|e| e.id != id);
    }
    Ok(JsValue::undefined())
}

/// Queue a mutation record into all matching active observers.
///
/// Drops the bridge borrow before borrowing [`ObserverStore`] to avoid re-entrancy.
pub(crate) fn record_mutation(context: &Context, record: MutationRecordData) {
    let Ok((max_records, ancestors)) = with_doc_dom(context, record.target.doc_id, |state| {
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

    let Some(store) = context.get_data::<ObserverStore>() else {
        return;
    };
    let Ok(mut entries) = store.entries.try_borrow_mut() else {
        return;
    };
    for entry in entries.iter_mut() {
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

/// Record an `"attributes"` mutation for `attr_name` on `target`.
pub(crate) fn record_attribute_mutation(context: &Context, target: ElementHandle, attr_name: &str) {
    record_mutation(
        context,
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
    context: &Context,
    parent: ElementHandle,
    added_nodes: Vec<ElementHandle>,
    removed_nodes: Vec<ElementHandle>,
) {
    record_mutation(
        context,
        MutationRecordData {
            record_type: "childList",
            target: parent,
            attribute_name: None,
            added_nodes,
            removed_nodes,
        },
    );
}

fn build_record_array(
    records: Vec<MutationRecordData>,
    context: &mut Context,
) -> JsResult<JsValue> {
    let array = JsArray::new(context);
    for rec in records {
        let added = JsArray::new(context);
        for handle in rec.added_nodes {
            let obj: JsValue = make_element_object(handle, context).into();
            added.push(obj, context)?;
        }
        let removed = JsArray::new(context);
        for handle in rec.removed_nodes {
            let obj: JsValue = make_element_object(handle, context).into();
            removed.push(obj, context)?;
        }
        let attr_val = rec
            .attribute_name
            .map_or_else(JsValue::null, |n| JsString::from(n).into());
        let target_val: JsValue = make_element_object(rec.target, context).into();
        let obj = ObjectInitializer::new(context)
            .property(
                js_string!("type"),
                JsString::from(rec.record_type),
                Attribute::READONLY | Attribute::ENUMERABLE,
            )
            .property(
                js_string!("target"),
                target_val,
                Attribute::READONLY | Attribute::ENUMERABLE,
            )
            .property(
                js_string!("attributeName"),
                attr_val,
                Attribute::READONLY | Attribute::ENUMERABLE,
            )
            .property(
                js_string!("addedNodes"),
                added,
                Attribute::READONLY | Attribute::ENUMERABLE,
            )
            .property(
                js_string!("removedNodes"),
                removed,
                Attribute::READONLY | Attribute::ENUMERABLE,
            )
            .build();
        array.push(obj, context)?;
    }
    Ok(array.into())
}

/// Drain pending `MutationObserver` records into registered callbacks up to `max_observer_drains`.
///
/// Always drops every borrow of [`ObserverStore`] and `DomBridgeState` before calling JS.
pub(crate) fn drain_mutation_observers(
    context: &mut Context,
    watchdog: Option<&WatchdogTimer>,
) -> Result<(), CoreEngineError> {
    let max_drains = with_bridge(context, |state| state.limits.max_observer_drains)
        .map_err(|e| CoreEngineError::Script(e.to_string()))?;
    for _ in 0..max_drains {
        if let Some(wd) = watchdog {
            wd.check()?;
        }
        let pending = {
            let Some(store) = context.get_data::<ObserverStore>() else {
                return Ok(());
            };
            let mut entries = store.entries.try_borrow_mut().map_err(|_| {
                CoreEngineError::Script("MutationObserver store re-entrancy error".to_owned())
            })?;
            let Some(entry) = entries
                .iter_mut()
                .find(|e| e.active && !e.records.is_empty())
            else {
                return Ok(());
            };
            let records = std::mem::take(&mut entry.records);
            (entry.id, entry.callback.clone(), records)
        };
        let (observer_id, callback, records) = pending;
        let records_val = build_record_array(records, context)
            .map_err(|e| CoreEngineError::Script(e.to_string()))?;
        let observer_val: JsValue = build_observer_object(observer_id, context).into();
        callback
            .call(&JsValue::undefined(), &[records_val, observer_val], context)
            .map_err(|e| CoreEngineError::Script(e.to_string()))?;
    }
    Ok(())
}

/// Getter for `el.parentNode`.
pub(crate) fn element_get_parent_node(
    this: &JsValue,
    _args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let handle = require_live_handle(this, context)?;
    let parent = with_doc_dom(context, handle.doc_id, |state| {
        let node = state.dom.get_checked(handle.slot, handle.generation)?;
        if node.parent == NO_NODE {
            return None;
        }
        let parent_slot = state.dom.get(node.parent)?;
        Some(ElementHandle {
            slot: parent_slot.slot_index,
            generation: parent_slot.generation,
            doc_id: handle.doc_id,
        })
    })?;
    Ok(parent.map_or_else(JsValue::null, |h| make_element_object(h, context).into()))
}

/// Getter for `el.children` returning direct element children capped at `4_096`.
pub(crate) fn element_get_children(
    this: &JsValue,
    _args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let handle = require_live_handle(this, context)?;
    let handles = with_doc_dom(context, handle.doc_id, |state| {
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
    let array = JsArray::new(context);
    for child in handles {
        let obj: JsValue = make_element_object(child, context).into();
        array.push(obj, context)?;
    }
    Ok(array.into())
}

/// Getter for `el.firstElementChild`.
pub(crate) fn element_get_first_element_child(
    this: &JsValue,
    _args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let handle = require_live_handle(this, context)?;
    let first = with_doc_dom(context, handle.doc_id, |state| {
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
    Ok(first.map_or_else(JsValue::null, |h| make_element_object(h, context).into()))
}

/// Getter for `el.tagName` returning uppercase ASCII tag for elements, `""` otherwise.
pub(crate) fn element_get_tag_name(
    this: &JsValue,
    _args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let handle = require_live_handle(this, context)?;
    let tag_name = with_doc_dom(context, handle.doc_id, |state| {
        state
            .dom
            .get_checked(handle.slot, handle.generation)
            .and_then(|node| node.tag())
            .map(str::to_ascii_uppercase)
            .unwrap_or_default()
    })?;
    Ok(JsString::from(tag_name).into())
}

/// Getter for `el.id`.
pub(crate) fn element_get_id(
    this: &JsValue,
    _args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let handle = require_live_handle(this, context)?;
    let id = with_doc_dom(context, handle.doc_id, |state| {
        state
            .dom
            .get_checked(handle.slot, handle.generation)
            .and_then(|node| node.attr("id"))
            .unwrap_or_default()
            .to_owned()
    })?;
    Ok(JsString::from(id).into())
}

/// Setter for `el.id`.
pub(crate) fn element_set_id(
    this: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let handle = require_live_handle(this, context)?;
    let value = args
        .get_or_undefined(0)
        .to_string(context)?
        .to_std_string_escaped();
    let max_bytes = with_bridge(context, |state| state.limits.max_string_bytes)?;
    check_string_limit(&value, max_bytes, "id")?;
    let outcome = with_doc_dom(context, handle.doc_id, |state| {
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
    if outcome.map_err(|msg| JsNativeError::error().with_message(msg))? {
        record_attribute_mutation(context, handle, "id");
    }
    Ok(JsValue::undefined())
}

/// Implementation of `el.insertBefore(newChild, refChild)`.
pub(crate) fn element_insert_before(
    this: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let parent = require_live_handle(this, context)?;
    let new_child_val = args.get_or_undefined(0).clone();
    let new_child = read_handle_from_value(&new_child_val)
        .ok_or_else(|| JsNativeError::typ().with_message("insertBefore requires a DOM node"))?;
    let ref_val = args.get_or_undefined(1);
    let ref_child = if ref_val.is_null_or_undefined() {
        None
    } else {
        Some(require_live_handle(ref_val, context)?)
    };

    let outcome = with_doc_dom(context, parent.doc_id, |state| {
        let Some(new_node) = state.dom.get_checked(new_child.slot, new_child.generation) else {
            return Err("insertBefore target child is stale or removed");
        };
        if matches!(new_node.kind, NodeKind::ShadowRoot(_)) {
            return Err("HierarchyRequestError: cannot insert a ShadowRoot as a child");
        }
        if parent.slot == new_child.slot {
            return Err("HierarchyRequestError: cannot insert an element before itself");
        }
        if new_child.slot == state.dom.document_slot() {
            return Err("HierarchyRequestError: cannot insert the document node");
        }
        if is_ancestor_or_too_deep(&state.dom, new_child.slot, parent.slot) {
            return Err("HierarchyRequestError: cyclic DOM insertBefore rejected");
        }
        if let Some(ref before) = ref_child {
            if !state
                .dom
                .insert_before(parent.slot, new_child.slot, before.slot)
            {
                return Err("NotFoundError: refChild is not a child of this node");
            }
        } else {
            state.dom.append_child(parent.slot, new_child.slot);
        }
        let mutated = !ref_child.is_some_and(|b| b.slot == new_child.slot);
        if mutated {
            state.dom_mutated = true;
        }
        Ok(mutated)
    })?;
    let mutated = outcome.map_err(|msg| JsNativeError::error().with_message(msg))?;
    if mutated {
        record_child_list_mutation(context, parent, vec![new_child], Vec::new());
    }
    Ok(new_child_val)
}

/// Implementation of `form.submit()`.
pub(crate) fn element_submit(
    this: &JsValue,
    _args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let handle = require_live_handle(this, context)?;
    let form_key = with_doc_dom(context, handle.doc_id, |state| {
        let slot = state.dom.get_checked(handle.slot, handle.generation)?;
        let id = slot
            .attr("id")
            .filter(|v| !v.is_empty())
            .map(str::to_owned)
            .unwrap_or_else(|| format!("slot:{}", handle.slot));
        Some(id)
    })?;
    dispatch_event_on_handle(handle, "submit", context)?;
    if let Some(key) = form_key {
        with_bridge(context, |state| {
            if state.submitted_forms.len() < MAX_SUBMITTED_FORMS {
                state.submitted_forms.push(key);
            }
        })?;
    }
    Ok(JsValue::undefined())
}
