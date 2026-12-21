//! DOM element property accessors and `form.submit()` helper extracted from `observer`.

use ecmar::{EcmaResult, JsValue, Vm};

use crate::dom::{NO_NODE, NodeKind};
use crate::js::dom_bridge::{check_string_limit, with_bridge};
use crate::js::ecmar_rt::{alloc_array, arg_str, js_null, js_str, js_undef};
use crate::js::element::{ElementHandle, make_element_object, require_live_handle};
use crate::js::events::dispatch_event_on_handle;
use crate::js::iframe::{get_or_create_child_document, with_doc_dom};
use crate::js::observer::record_attribute_mutation;

const MAX_CHILDREN_RESULTS: usize = 4_096;
const MAX_SUBMITTED_FORMS: usize = 64;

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
            let doc = get_or_create_child_document(vm, doc_id, frame_gen)?;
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
