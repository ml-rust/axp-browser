//! `DocumentFragment`, `Range`, `TreeWalker`, and `document.elementFromPoint`.

use boa_engine::object::ObjectInitializer;
use boa_engine::property::Attribute;
use boa_engine::{Context, JsArgs, JsResult, JsValue, NativeFunction, js_string};

use crate::dom::{NodeKind, SlabDom};
use crate::js::element::{
    ElementHandle, is_ancestor_or_too_deep, make_element_object, read_handle_from_value,
    require_live_handle,
};
use crate::js::iframe::{read_doc_id, with_doc_dom};
use crate::js::observer::record_child_list_mutation;

fn range_noop(_this: &JsValue, _args: &[JsValue], _context: &mut Context) -> JsResult<JsValue> {
    Ok(JsValue::undefined())
}

/// Return `true` when `slot` is a `DocumentFragment` node (`#fragment`).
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
    this: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let parent = require_live_handle(this, context)?;
    let child_val = args.get_or_undefined(0).clone();
    let child = read_handle_from_value(&child_val).ok_or_else(|| {
        boa_engine::JsNativeError::typ().with_message("appendChild requires a DOM element")
    })?;
    let outcome = with_doc_dom(context, parent.doc_id, |state| {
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
    let moved = outcome.map_err(|msg| boa_engine::JsNativeError::error().with_message(msg))?;
    if !moved.is_empty() {
        record_child_list_mutation(context, parent, moved, Vec::new());
    }
    Ok(child_val)
}

/// Fragment-aware `Node.prototype.insertBefore(newChild, refChild)` scoped to `parent.doc_id`.
pub(crate) fn element_insert_before_impl(
    this: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let parent = require_live_handle(this, context)?;
    let new_child_val = args.get_or_undefined(0).clone();
    let new_child = read_handle_from_value(&new_child_val).ok_or_else(|| {
        boa_engine::JsNativeError::typ().with_message("insertBefore requires a DOM node")
    })?;
    let ref_val = args.get_or_undefined(1);
    let ref_child = if ref_val.is_null_or_undefined() {
        None
    } else {
        Some(require_live_handle(ref_val, context)?)
    };

    let outcome = with_doc_dom(context, parent.doc_id, |state| {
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
    let (mutated, moved) =
        outcome.map_err(|msg| boa_engine::JsNativeError::error().with_message(msg))?;
    if mutated {
        record_child_list_mutation(context, parent, moved, Vec::new());
    }
    Ok(new_child_val)
}

/// Native `document.createDocumentFragment()` returning an element-backed fragment handle.
pub(crate) fn document_create_document_fragment(
    this: &JsValue,
    _args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let doc_id = read_doc_id(this);
    let handle = with_doc_dom(context, doc_id, |state| {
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
    Ok(make_element_object(handle, context).into())
}

/// Native `document.createRange()` returning a minimal Range object.
pub(crate) fn document_create_range(
    _this: &JsValue,
    _args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let obj = ObjectInitializer::new(context)
        .property(js_string!("collapsed"), true, Attribute::all())
        .function(
            NativeFunction::from_fn_ptr(range_noop),
            js_string!("setStart"),
            2,
        )
        .function(
            NativeFunction::from_fn_ptr(range_noop),
            js_string!("setEnd"),
            2,
        )
        .function(
            NativeFunction::from_fn_ptr(range_noop),
            js_string!("selectNode"),
            1,
        )
        .function(
            NativeFunction::from_fn_ptr(range_noop),
            js_string!("selectNodeContents"),
            1,
        )
        .function(
            NativeFunction::from_fn_ptr(range_noop),
            js_string!("collapse"),
            1,
        )
        .function(
            NativeFunction::from_fn_ptr(document_create_document_fragment),
            js_string!("cloneContents"),
            0,
        )
        .function(
            NativeFunction::from_fn_ptr(document_create_document_fragment),
            js_string!("extractContents"),
            0,
        )
        .function(
            NativeFunction::from_fn_ptr(range_noop),
            js_string!("deleteContents"),
            0,
        )
        .function(
            NativeFunction::from_fn_ptr(range_noop),
            js_string!("insertNode"),
            1,
        )
        .function(
            NativeFunction::from_fn_ptr(range_get_client_rect),
            js_string!("getBoundingClientRect"),
            0,
        )
        .build();
    Ok(obj.into())
}

fn range_get_client_rect(
    _this: &JsValue,
    _args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let rect = ObjectInitializer::new(context)
        .property(js_string!("x"), 0.0, Attribute::all())
        .property(js_string!("y"), 0.0, Attribute::all())
        .property(js_string!("left"), 0.0, Attribute::all())
        .property(js_string!("top"), 0.0, Attribute::all())
        .property(js_string!("right"), 0.0, Attribute::all())
        .property(js_string!("bottom"), 0.0, Attribute::all())
        .property(js_string!("width"), 0.0, Attribute::all())
        .property(js_string!("height"), 0.0, Attribute::all())
        .build();
    Ok(rect.into())
}

fn walker_null(_this: &JsValue, _args: &[JsValue], _context: &mut Context) -> JsResult<JsValue> {
    Ok(JsValue::null())
}

/// Native `document.createTreeWalker(root, whatToShow, filter)`.
pub(crate) fn document_create_tree_walker(
    _this: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let root = args.get_or_undefined(0).clone();
    let obj = ObjectInitializer::new(context)
        .property(js_string!("root"), root.clone(), Attribute::all())
        .property(js_string!("currentNode"), root, Attribute::all())
        .function(
            NativeFunction::from_fn_ptr(walker_null),
            js_string!("nextNode"),
            0,
        )
        .function(
            NativeFunction::from_fn_ptr(walker_null),
            js_string!("previousNode"),
            0,
        )
        .function(
            NativeFunction::from_fn_ptr(walker_null),
            js_string!("firstChild"),
            0,
        )
        .function(
            NativeFunction::from_fn_ptr(walker_null),
            js_string!("parentNode"),
            0,
        )
        .build();
    Ok(obj.into())
}

/// Native `document.elementFromPoint(x, y)`.
pub(crate) fn document_element_from_point(
    this: &JsValue,
    _args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let doc_id = read_doc_id(this);
    let found = with_doc_dom(context, doc_id, |state| {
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
    Ok(found.map_or_else(JsValue::null, |h| make_element_object(h, context).into()))
}
