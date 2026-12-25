//! DOM element property accessors and `form.submit()` helper extracted from `observer`.

use std::borrow::Cow;

use ecmar::{EcmaResult, JsValue, Vm};

use crate::dom::{NO_NODE, NodeKind};
use crate::js::dom_bridge::{check_string_limit, with_bridge};
use crate::js::ecmar_rt::{arg_str, js_null, js_str, js_undef};
use crate::js::element::{
    ElementHandle, make_element_object, with_live_handle, with_live_handle_mut,
};
use crate::js::events::dispatch_event_on_handle;
use crate::js::iframe::get_or_create_child_document;
use crate::js::observer::record_attribute_mutation;

const MAX_CHILDREN_RESULTS: usize = 4_096;
const MAX_SUBMITTED_FORMS: usize = 64;

/// Return a static uppercase tag name for common HTML/SVG tags to avoid allocating.
#[must_use]
pub(crate) fn static_upper_tag(tag: &str) -> Option<&'static str> {
    match tag {
        "div" => Some("DIV"),
        "span" => Some("SPAN"),
        "li" => Some("LI"),
        "ul" => Some("UL"),
        "ol" => Some("OL"),
        "input" => Some("INPUT"),
        "button" => Some("BUTTON"),
        "label" => Some("LABEL"),
        "a" => Some("A"),
        "p" => Some("P"),
        "section" => Some("SECTION"),
        "header" => Some("HEADER"),
        "footer" => Some("FOOTER"),
        "main" => Some("MAIN"),
        "table" => Some("TABLE"),
        "tr" => Some("TR"),
        "td" => Some("TD"),
        "th" => Some("TH"),
        "tbody" => Some("TBODY"),
        "svg" => Some("SVG"),
        "g" => Some("G"),
        "path" => Some("PATH"),
        "rect" => Some("RECT"),
        "circle" => Some("CIRCLE"),
        "line" => Some("LINE"),
        "text" => Some("TEXT"),
        "canvas" => Some("CANVAS"),
        "template" => Some("TEMPLATE"),
        "style" => Some("STYLE"),
        "script" => Some("SCRIPT"),
        "body" => Some("BODY"),
        "html" => Some("HTML"),
        "head" => Some("HEAD"),
        _ => None,
    }
}

/// Getter for `el.parentNode`.
pub(crate) fn element_get_parent_node(
    vm: &mut Vm,
    this: JsValue,
    _args: &[JsValue],
) -> EcmaResult<JsValue> {
    let (handle, is_doc_parent, parent) = with_live_handle(vm, this, |state, handle, node| {
        if node.parent == NO_NODE {
            return (handle, false, None);
        }
        let Some(parent_slot) = state.dom.get(node.parent) else {
            return (handle, false, None);
        };
        if matches!(parent_slot.kind, NodeKind::Document) {
            return (handle, true, None);
        }
        let doc_id = handle.doc_id;
        (
            handle,
            false,
            Some(ElementHandle {
                slot: parent_slot.slot_index,
                generation: parent_slot.generation,
                doc_id,
            }),
        )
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
    let handles = with_live_handle(vm, this, |state, handle, node| {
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
    Ok(JsValue::from_handle(
        crate::js::class_list::alloc_dom_collection(vm, vals)?,
    ))
}

/// Getter for `el.firstElementChild`.
pub(crate) fn element_get_first_element_child(
    vm: &mut Vm,
    this: JsValue,
    _args: &[JsValue],
) -> EcmaResult<JsValue> {
    let first = with_live_handle(vm, this, |state, handle, node| {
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

/// Getter for `el.tagName` returning uppercase ASCII tag for HTML elements,
/// exact tag for XML or namespaced elements, and `""` otherwise.
pub(crate) fn element_get_tag_name(
    vm: &mut Vm,
    this: JsValue,
    _args: &[JsValue],
) -> EcmaResult<JsValue> {
    let tag_name = with_live_handle(vm, this, |state, handle, node| {
        let is_xml = state.xml_docs.contains(&handle.doc_id);
        match node.tag() {
            Some(tag) if is_xml || tag.contains(':') => Cow::Owned(tag.to_owned()),
            Some(tag) => static_upper_tag(tag)
                .map(Cow::Borrowed)
                .unwrap_or_else(|| Cow::Owned(tag.to_ascii_uppercase())),
            None => Cow::Borrowed(""),
        }
    })?;
    js_str(vm, &tag_name)
}

/// Getter for `el.id`.
pub(crate) fn element_get_id(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let id = with_live_handle(vm, this, |_state, _handle, node| {
        node.attr("id").unwrap_or_default().to_owned()
    })?;
    js_str(vm, &id)
}

/// Setter for `el.id`.
pub(crate) fn element_set_id(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let value = arg_str(vm, args, 0);
    let outcome = with_live_handle_mut(vm, this, |state, handle| {
        check_string_limit(&value, state.limits.max_string_bytes, "id")?;
        if handle.slot == state.dom.document_slot() {
            return Err(ecmar::EcmaError::Thrown(
                "HierarchyRequestError: cannot set id on document node".to_owned(),
            ));
        }
        if let Some(node) = state.dom.get_mut(handle.slot)
            && node.generation == handle.generation
        {
            let old_val = node.attr("id").map(str::to_owned);
            node.set_attr("id", value.clone());
            state
                .dom
                .note_index_attr_change(handle.slot, "id", old_val, Some(value));
            state.dom_mutated = true;
            return Ok(Some(handle));
        }
        Ok(None)
    })??;
    if let Some(handle) = outcome {
        record_attribute_mutation(vm, handle, "id");
    }
    Ok(js_undef())
}

/// Implementation of `form.submit()`.
pub(crate) fn element_submit(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let (handle, form_key) = with_live_handle(vm, this, |_state, handle, slot| {
        let id = slot
            .attr("id")
            .filter(|v| !v.is_empty())
            .map(str::to_owned)
            .unwrap_or_else(|| format!("slot:{}", handle.slot));
        (handle, id)
    })?;
    let _ = dispatch_event_on_handle(handle, "submit", vm)?;
    with_bridge(vm, |state| {
        if state.submitted_forms.len() < MAX_SUBMITTED_FORMS {
            state.submitted_forms.push(form_key);
        }
    })?;
    Ok(js_undef())
}

/// Free detached subtrees into `dom`'s free-list when no node has a cached JS wrapper.
pub(crate) fn reclaim_unwrapped_subtrees(
    vm: &Vm,
    dom: &mut crate::dom::SlabDom,
    doc_id: Option<u32>,
    roots: &[u32],
) {
    let mut stack = Vec::new();
    for &root in roots {
        stack.clear();
        stack.push(root);
        let mut wrapped = false;
        while let Some(idx) = stack.pop() {
            let Some(slot) = dom.get(idx) else { continue };
            if crate::js::ecmar_rt::has_cached_wrapper(vm, doc_id, slot.slot_index, slot.generation)
            {
                wrapped = true;
                break;
            }
            stack.extend(slot.shadow_root);
            stack.extend(slot.children.iter().copied());
        }
        if !wrapped {
            dom.remove_subtree(root);
        }
    }
}
