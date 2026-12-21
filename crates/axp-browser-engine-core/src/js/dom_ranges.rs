//! `DocumentFragment`, `Range`, `TreeWalker`, and `document.elementFromPoint`.

use ecmar::{EcmaResult, JsValue, Vm};

use crate::dom::{NodeKind, SlabDom};
use crate::js::ecmar_rt::{
    alloc_object, arg, define_method, define_readonly_prop, js_bool, js_null, js_num, js_undef,
    type_error,
};
use crate::js::element::{
    ElementHandle, is_ancestor_or_too_deep, make_element_object, read_handle_from_value,
    require_live_handle,
};
use crate::js::iframe::{read_doc_id, with_doc_dom};
use crate::js::observer::record_child_list_mutation;

fn range_noop(_vm: &mut Vm, _this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    Ok(js_undef())
}

/// Return `true` when `slot` is a `DocumentFragment` node (`#fragment`).
#[must_use]
pub(crate) fn is_fragment_node(dom: &SlabDom, slot: u32) -> bool {
    dom.get(slot)
        .and_then(|n| n.tag())
        .is_some_and(|t| t == "#fragment")
}

fn validate_child_insert(
    dom: &SlabDom,
    parent_slot: u32,
    child_slot: u32,
) -> Result<(), &'static str> {
    let Some(node) = dom.get(child_slot) else {
        return Err("target child is stale or removed");
    };
    if matches!(node.kind, NodeKind::ShadowRoot(_)) {
        return Err("HierarchyRequestError: cannot insert a ShadowRoot as a child");
    }
    if parent_slot == child_slot {
        return Err("HierarchyRequestError: cannot insert a node into itself");
    }
    if child_slot == dom.document_slot() {
        return Err("HierarchyRequestError: cannot insert the document node");
    }
    if is_ancestor_or_too_deep(dom, child_slot, parent_slot) {
        return Err("HierarchyRequestError: cyclic DOM insertion rejected");
    }
    Ok(())
}

fn collect_insert_handles(
    dom: &SlabDom,
    parent_slot: u32,
    child: ElementHandle,
) -> Result<Vec<ElementHandle>, &'static str> {
    if is_fragment_node(dom, child.slot) {
        let slots = dom
            .get(child.slot)
            .map_or_else(Vec::new, |n| n.children.clone());
        let mut handles = Vec::with_capacity(slots.len());
        for slot in slots {
            validate_child_insert(dom, parent_slot, slot)?;
            let generation = dom.get(slot).map_or(0, |n| n.generation);
            handles.push(ElementHandle {
                slot,
                generation,
                doc_id: child.doc_id,
            });
        }
        return Ok(handles);
    }
    validate_child_insert(dom, parent_slot, child.slot)?;
    Ok(vec![child])
}

/// Append `child_slot` to `parent_slot`, expanding `DocumentFragment` children per DOM spec.
pub(crate) fn append_node_or_fragment(
    dom: &mut SlabDom,
    parent_slot: u32,
    child_slot: u32,
) -> bool {
    if is_fragment_node(dom, child_slot) {
        let slots = dom
            .get(child_slot)
            .map_or_else(Vec::new, |n| n.children.clone());
        let mut moved = false;
        for slot in slots {
            if validate_child_insert(dom, parent_slot, slot).is_ok() {
                dom.append_child(parent_slot, slot);
                moved = true;
            }
        }
        return moved;
    }
    if validate_child_insert(dom, parent_slot, child_slot).is_ok() {
        dom.append_child(parent_slot, child_slot);
        return true;
    }
    false
}

/// Fragment-aware `Node.prototype.appendChild(child)` scoped to `parent.doc_id`.
pub(crate) fn element_append_child_impl(
    vm: &mut Vm,
    this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    let parent = require_live_handle(vm, this)?;
    let child_val = arg(args, 0);
    let child = read_handle_from_value(vm, child_val)
        .ok_or_else(|| type_error("appendChild requires a DOM element"))?;
    let outcome = with_doc_dom(vm, parent.doc_id, |state| {
        if parent.doc_id != child.doc_id {
            return Err("HierarchyRequestError: cross-document appendChild not supported");
        }
        if state
            .dom
            .get_checked(child.slot, child.generation)
            .is_none()
        {
            return Err("appendChild target child is stale or removed");
        }
        let handles = collect_insert_handles(&state.dom, parent.slot, child)?;
        for h in &handles {
            state.dom.append_child(parent.slot, h.slot);
        }
        if !handles.is_empty() {
            state.dom_mutated = true;
        }
        Ok(handles)
    })?;
    let moved = outcome.map_err(|msg| ecmar::EcmaError::Thrown(msg.to_owned()))?;
    if !moved.is_empty() {
        record_child_list_mutation(vm, parent, moved, Vec::new());
    }
    Ok(child_val)
}

/// Fragment-aware `Node.prototype.insertBefore(newChild, refChild)` scoped to `parent.doc_id`.
pub(crate) fn element_insert_before_impl(
    vm: &mut Vm,
    this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    let parent = require_live_handle(vm, this)?;
    let new_child_val = arg(args, 0);
    let new_child = read_handle_from_value(vm, new_child_val)
        .ok_or_else(|| type_error("insertBefore requires a DOM node"))?;
    let ref_val = arg(args, 1);
    let ref_child = if ref_val.is_nullish() {
        None
    } else {
        Some(require_live_handle(vm, ref_val)?)
    };

    let outcome = with_doc_dom(vm, parent.doc_id, |state| {
        if parent.doc_id != new_child.doc_id {
            return Err("HierarchyRequestError: cross-document insertBefore not supported");
        }
        if let Some(before) = &ref_child {
            if before.doc_id != parent.doc_id {
                return Err("NotFoundError: refChild is not a child of this node");
            }
            let is_child = state
                .dom
                .get_checked(parent.slot, parent.generation)
                .is_some_and(|p| p.children.contains(&before.slot));
            if !is_child {
                return Err("NotFoundError: refChild is not a child of this node");
            }
        }
        if state
            .dom
            .get_checked(new_child.slot, new_child.generation)
            .is_none()
        {
            return Err("insertBefore target child is stale or removed");
        }
        let handles = collect_insert_handles(&state.dom, parent.slot, new_child)?;
        let mutated = if let Some(before) = &ref_child {
            for h in &handles {
                state.dom.insert_before(parent.slot, h.slot, before.slot);
            }
            !handles.is_empty() && !(handles.len() == 1 && handles[0].slot == before.slot)
        } else {
            for h in &handles {
                state.dom.append_child(parent.slot, h.slot);
            }
            !handles.is_empty()
        };
        if mutated {
            state.dom_mutated = true;
        }
        Ok((mutated, handles))
    })?;
    let (mutated, moved) = outcome.map_err(|msg| ecmar::EcmaError::Thrown(msg.to_owned()))?;
    if mutated {
        record_child_list_mutation(vm, parent, moved, Vec::new());
    }
    Ok(new_child_val)
}

/// Native `document.createDocumentFragment()` returning an element-backed fragment handle.
pub(crate) fn document_create_document_fragment(
    vm: &mut Vm,
    this: JsValue,
    _args: &[JsValue],
) -> EcmaResult<JsValue> {
    let doc_id = read_doc_id(vm, this);
    let handle = with_doc_dom(vm, doc_id, |state| {
        state.dom_mutated = true;
        let slot = state.dom.alloc_slot(
            NodeKind::Element {
                tag: "#fragment".to_owned(),
            },
            Vec::new(),
        );
        let generation = state.dom.get(slot).map_or(0, |n| n.generation);
        ElementHandle {
            slot,
            generation,
            doc_id,
        }
    })?;
    Ok(JsValue::from_handle(make_element_object(handle, vm)?))
}

/// Native `document.createRange()` returning a minimal Range object.
pub(crate) fn document_create_range(
    vm: &mut Vm,
    _this: JsValue,
    _args: &[JsValue],
) -> EcmaResult<JsValue> {
    let obj = alloc_object(vm)?;
    define_readonly_prop(vm, obj, "collapsed", js_bool(true))?;
    define_method(vm, obj, "setStart", Box::new(range_noop))?;
    define_method(vm, obj, "setEnd", Box::new(range_noop))?;
    define_method(vm, obj, "selectNode", Box::new(range_noop))?;
    define_method(vm, obj, "selectNodeContents", Box::new(range_noop))?;
    define_method(vm, obj, "collapse", Box::new(range_noop))?;
    define_method(
        vm,
        obj,
        "cloneContents",
        Box::new(document_create_document_fragment),
    )?;
    define_method(
        vm,
        obj,
        "extractContents",
        Box::new(document_create_document_fragment),
    )?;
    define_method(vm, obj, "deleteContents", Box::new(range_noop))?;
    define_method(vm, obj, "insertNode", Box::new(range_noop))?;
    define_method(
        vm,
        obj,
        "getBoundingClientRect",
        Box::new(range_get_client_rect),
    )?;
    Ok(JsValue::from_handle(obj))
}

fn range_get_client_rect(vm: &mut Vm, _this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let rect = alloc_object(vm)?;
    for key in [
        "x", "y", "left", "top", "right", "bottom", "width", "height",
    ] {
        define_readonly_prop(vm, rect, key, js_num(0.0))?;
    }
    Ok(JsValue::from_handle(rect))
}

fn walker_null(_vm: &mut Vm, _this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    Ok(js_null())
}

/// Native `document.createTreeWalker(root, whatToShow, filter)`.
pub(crate) fn document_create_tree_walker(
    vm: &mut Vm,
    _this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    let root = arg(args, 0);
    let obj = alloc_object(vm)?;
    define_readonly_prop(vm, obj, "root", root)?;
    define_readonly_prop(vm, obj, "currentNode", root)?;
    define_method(vm, obj, "nextNode", Box::new(walker_null))?;
    define_method(vm, obj, "previousNode", Box::new(walker_null))?;
    define_method(vm, obj, "firstChild", Box::new(walker_null))?;
    define_method(vm, obj, "parentNode", Box::new(walker_null))?;
    Ok(JsValue::from_handle(obj))
}

/// Native `document.elementFromPoint(x, y)`.
pub(crate) fn document_element_from_point(
    vm: &mut Vm,
    this: JsValue,
    _args: &[JsValue],
) -> EcmaResult<JsValue> {
    let doc_id = read_doc_id(vm, this);
    let found = with_doc_dom(vm, doc_id, |state| {
        state
            .dom
            .iter_slots()
            .find(|s| s.tag().is_some_and(|t| t.eq_ignore_ascii_case("body")))
            .map(|s| ElementHandle {
                slot: s.slot_index,
                generation: s.generation,
                doc_id,
            })
    })?;
    match found {
        Some(h) => Ok(JsValue::from_handle(make_element_object(h, vm)?)),
        None => Ok(js_null()),
    }
}
