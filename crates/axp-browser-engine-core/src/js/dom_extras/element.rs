//! Extra DOM element accessors and methods (`className`, `innerHTML`, `append`,
//! `removeChild`, `firstChild`, `setAttributeNS`, `width`, `height`, layout metrics,
//! and `getBoundingClientRect`).

use boa_engine::object::{FunctionObjectBuilder, ObjectInitializer};
use boa_engine::property::Attribute;
use boa_engine::{
    Context, JsArgs, JsNativeError, JsResult, JsString, JsValue, NativeFunction, js_string,
};

use crate::dom::{NodeKind, SlabDom, parse_html_chunked};
use crate::js::dom_bridge::{check_string_limit, with_bridge};
use crate::js::dom_ranges::append_node_or_fragment;
use crate::js::element::{
    ElementHandle, make_element_object, read_handle_from_value, require_live_handle,
};
use crate::js::iframe::with_doc_dom;

use super::node_ops::{el_clone_node, el_compare_document_position, el_contains};
use super::style::element_get_style;
use super::traversal::{
    el_get_checked, el_get_child_nodes, el_get_dataset, el_get_elements_by_class_name,
    el_get_elements_by_tag_name, el_get_last_child, el_get_last_el_child, el_get_next_el_sib,
    el_get_next_sib, el_get_node_name, el_get_node_type, el_get_owner_doc, el_get_parent_element,
    el_get_parent_node, el_get_prev_el_sib, el_get_prev_sib, el_get_scroll_top, el_get_tbodies,
    el_has_attribute, el_insert_adjacent_html, el_insert_cell, el_insert_row, el_noop,
    el_query_selector, el_query_selector_all, el_replace_child, el_replace_children,
    el_set_checked, el_set_scroll_top,
};
use super::window::{DEFAULT_VIEWPORT_HEIGHT, DEFAULT_VIEWPORT_WIDTH};

fn build_fn(
    context: &mut Context,
    name: &str,
    length: usize,
    func: fn(&JsValue, &[JsValue], &mut Context) -> JsResult<JsValue>,
) -> boa_engine::object::builtins::JsFunction {
    FunctionObjectBuilder::new(context.realm(), NativeFunction::from_fn_ptr(func))
        .name(JsString::from(name))
        .length(length)
        .constructor(false)
        .build()
}

/// Pre-built JS accessor functions for extra element properties.
pub(crate) struct ExtraElementAccessors {
    class_g: boa_engine::object::builtins::JsFunction,
    class_s: boa_engine::object::builtins::JsFunction,
    inner_g: boa_engine::object::builtins::JsFunction,
    inner_s: boa_engine::object::builtins::JsFunction,
    style_g: boa_engine::object::builtins::JsFunction,
    first_g: boa_engine::object::builtins::JsFunction,
    width_g: boa_engine::object::builtins::JsFunction,
    width_s: boa_engine::object::builtins::JsFunction,
    height_g: boa_engine::object::builtins::JsFunction,
    height_s: boa_engine::object::builtins::JsFunction,
    offset_w_g: boa_engine::object::builtins::JsFunction,
    offset_h_g: boa_engine::object::builtins::JsFunction,
    scroll_top_g: boa_engine::object::builtins::JsFunction,
    scroll_top_s: boa_engine::object::builtins::JsFunction,
    checked_g: boa_engine::object::builtins::JsFunction,
    checked_s: boa_engine::object::builtins::JsFunction,
    dataset_g: boa_engine::object::builtins::JsFunction,
    tbodies_g: boa_engine::object::builtins::JsFunction,
    next_el_g: boa_engine::object::builtins::JsFunction,
    prev_el_g: boa_engine::object::builtins::JsFunction,
    next_sib_g: boa_engine::object::builtins::JsFunction,
    prev_sib_g: boa_engine::object::builtins::JsFunction,
    last_child_g: boa_engine::object::builtins::JsFunction,
    last_el_g: boa_engine::object::builtins::JsFunction,
    child_nodes_g: boa_engine::object::builtins::JsFunction,
    node_type_g: boa_engine::object::builtins::JsFunction,
    node_name_g: boa_engine::object::builtins::JsFunction,
    node_value_g: boa_engine::object::builtins::JsFunction,
    node_value_s: boa_engine::object::builtins::JsFunction,
    owner_doc_g: boa_engine::object::builtins::JsFunction,
    parent_node_g: boa_engine::object::builtins::JsFunction,
    parent_el_g: boa_engine::object::builtins::JsFunction,
}

/// Build extra element accessors before borrowing `context` for `ObjectInitializer`.
pub(crate) fn build_extra_element_accessors(context: &mut Context) -> ExtraElementAccessors {
    ExtraElementAccessors {
        class_g: build_fn(context, "get className", 0, element_get_class_name),
        class_s: build_fn(context, "set className", 1, element_set_class_name),
        inner_g: build_fn(context, "get innerHTML", 0, element_get_inner_html),
        inner_s: build_fn(context, "set innerHTML", 1, element_set_inner_html),
        style_g: build_fn(context, "get style", 0, element_get_style),
        first_g: build_fn(context, "get firstChild", 0, element_get_first_child),
        width_g: build_fn(context, "get width", 0, element_get_width),
        width_s: build_fn(context, "set width", 1, element_set_width),
        height_g: build_fn(context, "get height", 0, element_get_height),
        height_s: build_fn(context, "set height", 1, element_set_height),
        offset_w_g: build_fn(context, "get offsetWidth", 0, element_get_layout_width),
        offset_h_g: build_fn(context, "get offsetHeight", 0, element_get_layout_height),
        scroll_top_g: build_fn(context, "get scrollTop", 0, el_get_scroll_top),
        scroll_top_s: build_fn(context, "set scrollTop", 1, el_set_scroll_top),
        checked_g: build_fn(context, "get checked", 0, el_get_checked),
        checked_s: build_fn(context, "set checked", 1, el_set_checked),
        dataset_g: build_fn(context, "get dataset", 0, el_get_dataset),
        tbodies_g: build_fn(context, "get tBodies", 0, el_get_tbodies),
        next_el_g: build_fn(context, "get nextElementSibling", 0, el_get_next_el_sib),
        prev_el_g: build_fn(context, "get previousElementSibling", 0, el_get_prev_el_sib),
        next_sib_g: build_fn(context, "get nextSibling", 0, el_get_next_sib),
        prev_sib_g: build_fn(context, "get previousSibling", 0, el_get_prev_sib),
        last_child_g: build_fn(context, "get lastChild", 0, el_get_last_child),
        last_el_g: build_fn(context, "get lastElementChild", 0, el_get_last_el_child),
        child_nodes_g: build_fn(context, "get childNodes", 0, el_get_child_nodes),
        node_type_g: build_fn(context, "get nodeType", 0, el_get_node_type),
        node_name_g: build_fn(context, "get nodeName", 0, el_get_node_name),
        node_value_g: build_fn(context, "get nodeValue", 0, element_get_node_value),
        node_value_s: build_fn(context, "set nodeValue", 1, element_set_node_value),
        owner_doc_g: build_fn(context, "get ownerDocument", 0, el_get_owner_doc),
        parent_node_g: build_fn(context, "get parentNode", 0, el_get_parent_node),
        parent_el_g: build_fn(context, "get parentElement", 0, el_get_parent_element),
    }
}

/// Attach extra accessors and methods onto an element `ObjectInitializer`.
pub(crate) fn attach_extra_element_apis(
    builder: &mut ObjectInitializer<'_>,
    acc: ExtraElementAccessors,
) {
    let attrs = Attribute::CONFIGURABLE | Attribute::ENUMERABLE;
    builder
        .accessor(
            js_string!("className"),
            Some(acc.class_g),
            Some(acc.class_s),
            attrs,
        )
        .accessor(
            js_string!("innerHTML"),
            Some(acc.inner_g),
            Some(acc.inner_s),
            attrs,
        )
        .accessor(js_string!("style"), Some(acc.style_g), None, attrs)
        .accessor(js_string!("firstChild"), Some(acc.first_g), None, attrs)
        .accessor(
            js_string!("width"),
            Some(acc.width_g),
            Some(acc.width_s),
            attrs,
        )
        .accessor(
            js_string!("height"),
            Some(acc.height_g),
            Some(acc.height_s),
            attrs,
        )
        .accessor(
            js_string!("offsetWidth"),
            Some(acc.offset_w_g.clone()),
            None,
            attrs,
        )
        .accessor(
            js_string!("offsetHeight"),
            Some(acc.offset_h_g.clone()),
            None,
            attrs,
        )
        .accessor(js_string!("clientWidth"), Some(acc.offset_w_g), None, attrs)
        .accessor(
            js_string!("clientHeight"),
            Some(acc.offset_h_g.clone()),
            None,
            attrs,
        )
        .accessor(
            js_string!("scrollHeight"),
            Some(acc.offset_h_g),
            None,
            attrs,
        )
        .accessor(
            js_string!("scrollTop"),
            Some(acc.scroll_top_g),
            Some(acc.scroll_top_s),
            attrs,
        )
        .accessor(
            js_string!("checked"),
            Some(acc.checked_g),
            Some(acc.checked_s),
            attrs,
        )
        .accessor(js_string!("dataset"), Some(acc.dataset_g), None, attrs)
        .accessor(js_string!("tBodies"), Some(acc.tbodies_g), None, attrs)
        .accessor(
            js_string!("nodeValue"),
            Some(acc.node_value_g.clone()),
            Some(acc.node_value_s.clone()),
            attrs,
        )
        .accessor(
            js_string!("data"),
            Some(acc.node_value_g),
            Some(acc.node_value_s),
            attrs,
        );
    attach_node_relation_accessors(
        builder,
        &[
            ("nextElementSibling", acc.next_el_g),
            ("previousElementSibling", acc.prev_el_g),
            ("nextSibling", acc.next_sib_g),
            ("previousSibling", acc.prev_sib_g),
            ("lastChild", acc.last_child_g),
            ("lastElementChild", acc.last_el_g),
            ("childNodes", acc.child_nodes_g),
            ("nodeType", acc.node_type_g),
            ("nodeName", acc.node_name_g),
            ("ownerDocument", acc.owner_doc_g),
            ("parentNode", acc.parent_node_g),
            ("parentElement", acc.parent_el_g),
        ],
        attrs,
    );
    attach_extra_element_methods(builder);
}

fn attach_node_relation_accessors(
    builder: &mut ObjectInitializer<'_>,
    entries: &[(&str, boa_engine::object::builtins::JsFunction)],
    attrs: Attribute,
) {
    for (name, getter) in entries {
        builder.accessor(JsString::from(*name), Some(getter.clone()), None, attrs);
    }
}

fn attach_extra_element_methods(builder: &mut ObjectInitializer<'_>) {
    builder
        .function(NativeFunction::from_fn_ptr(el_noop), js_string!("focus"), 0)
        .function(NativeFunction::from_fn_ptr(el_noop), js_string!("blur"), 0)
        .function(
            NativeFunction::from_fn_ptr(el_noop),
            js_string!("scrollIntoView"),
            1,
        )
        .function(
            NativeFunction::from_fn_ptr(el_replace_child),
            js_string!("replaceChild"),
            2,
        )
        .function(
            NativeFunction::from_fn_ptr(el_insert_row),
            js_string!("insertRow"),
            1,
        )
        .function(
            NativeFunction::from_fn_ptr(el_insert_cell),
            js_string!("insertCell"),
            1,
        )
        .function(
            NativeFunction::from_fn_ptr(element_get_bounding_client_rect),
            js_string!("getBoundingClientRect"),
            0,
        )
        .function(
            NativeFunction::from_fn_ptr(element_append),
            js_string!("append"),
            1,
        )
        .function(
            NativeFunction::from_fn_ptr(element_remove_child),
            js_string!("removeChild"),
            1,
        )
        .function(
            NativeFunction::from_fn_ptr(element_set_attribute_ns),
            js_string!("setAttributeNS"),
            3,
        )
        .function(
            NativeFunction::from_fn_ptr(el_has_attribute),
            js_string!("hasAttribute"),
            1,
        )
        .function(
            NativeFunction::from_fn_ptr(el_query_selector),
            js_string!("querySelector"),
            1,
        )
        .function(
            NativeFunction::from_fn_ptr(el_query_selector_all),
            js_string!("querySelectorAll"),
            1,
        )
        .function(
            NativeFunction::from_fn_ptr(el_get_elements_by_tag_name),
            js_string!("getElementsByTagName"),
            1,
        )
        .function(
            NativeFunction::from_fn_ptr(el_get_elements_by_class_name),
            js_string!("getElementsByClassName"),
            1,
        )
        .function(
            NativeFunction::from_fn_ptr(el_replace_children),
            js_string!("replaceChildren"),
            0,
        )
        .function(
            NativeFunction::from_fn_ptr(el_insert_adjacent_html),
            js_string!("insertAdjacentHTML"),
            2,
        )
        .function(
            NativeFunction::from_fn_ptr(el_clone_node),
            js_string!("cloneNode"),
            1,
        )
        .function(
            NativeFunction::from_fn_ptr(el_contains),
            js_string!("contains"),
            1,
        )
        .function(
            NativeFunction::from_fn_ptr(el_compare_document_position),
            js_string!("compareDocumentPosition"),
            1,
        );
}

fn element_get_class_name(
    this: &JsValue,
    _args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let handle = require_live_handle(this, context)?;
    let val = with_doc_dom(context, handle.doc_id, |state| {
        state
            .dom
            .get_checked(handle.slot, handle.generation)
            .and_then(|node| node.attr("class"))
            .unwrap_or("")
            .to_owned()
    })?;
    Ok(JsString::from(val).into())
}

fn element_set_class_name(
    this: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let handle = require_live_handle(this, context)?;
    let max_bytes = with_bridge(context, |state| state.limits.max_string_bytes)?;
    let value = args
        .get_or_undefined(0)
        .to_string(context)?
        .to_std_string_escaped();
    check_string_limit(&value, max_bytes, "className")?;
    with_doc_dom(context, handle.doc_id, |state| {
        if let Some(node) = state.dom.get_mut(handle.slot)
            && node.generation == handle.generation
        {
            node.set_attr("class", value);
            state.dom_mutated = true;
        }
    })?;
    Ok(JsValue::undefined())
}
fn element_set_attribute_ns(
    this: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let handle = require_live_handle(this, context)?;
    let max_bytes = with_bridge(context, |state| state.limits.max_string_bytes)?;
    let name = args
        .get_or_undefined(1)
        .to_string(context)?
        .to_std_string_escaped();
    let value = args
        .get_or_undefined(2)
        .to_string(context)?
        .to_std_string_escaped();
    check_string_limit(&name, max_bytes, "attribute name")?;
    check_string_limit(&value, max_bytes, "attribute value")?;
    with_doc_dom(context, handle.doc_id, |state| {
        if let Some(node) = state.dom.get_mut(handle.slot)
            && node.generation == handle.generation
        {
            node.set_attr(&name, value);
            state.dom_mutated = true;
        }
    })?;
    Ok(JsValue::undefined())
}
fn element_get_first_child(
    this: &JsValue,
    _args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let handle = require_live_handle(this, context)?;
    let child_handle = with_doc_dom(context, handle.doc_id, |state| {
        let node = state.dom.get_checked(handle.slot, handle.generation)?;
        let &first = node.children.first()?;
        let child = state.dom.get(first)?;
        Some(ElementHandle {
            slot: child.slot_index,
            generation: child.generation,
            doc_id: handle.doc_id,
        })
    })?;
    Ok(match child_handle {
        Some(h) => make_element_object(h, context).into(),
        None => JsValue::null(),
    })
}

fn element_get_node_value(
    this: &JsValue,
    _args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let handle = require_live_handle(this, context)?;
    let val = with_doc_dom(context, handle.doc_id, |state| {
        let node = state.dom.get_checked(handle.slot, handle.generation)?;
        match &node.kind {
            NodeKind::Text(s) | NodeKind::Comment(s) => Some(s.clone()),
            _ => None,
        }
    })?;
    Ok(val.map_or_else(JsValue::null, |s| JsString::from(s).into()))
}

fn element_set_node_value(
    this: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let handle = require_live_handle(this, context)?;
    let max_bytes = with_bridge(context, |state| state.limits.max_string_bytes)?;
    let val = args
        .get_or_undefined(0)
        .to_string(context)?
        .to_std_string_escaped();
    check_string_limit(&val, max_bytes, "nodeValue")?;
    with_doc_dom(context, handle.doc_id, |state| {
        if let Some(node) = state.dom.get_mut(handle.slot)
            && node.generation == handle.generation
        {
            match &mut node.kind {
                NodeKind::Text(s) | NodeKind::Comment(s) => {
                    *s = val;
                    state.dom_mutated = true;
                }
                _ => {}
            }
        }
    })?;
    Ok(JsValue::undefined())
}

fn element_remove_child(
    this: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let parent = require_live_handle(this, context)?;
    let child_val = args.get_or_undefined(0);
    let child = read_handle_from_value(child_val)
        .ok_or_else(|| JsNativeError::typ().with_message("removeChild requires a DOM node"))?;
    let removed = with_doc_dom(context, parent.doc_id, |state| {
        if parent.doc_id != child.doc_id {
            return None;
        }
        let child_node = state.dom.get_checked(child.slot, child.generation)?;
        if child_node.parent != parent.slot {
            return None;
        }
        state.dom.detach(child.slot);
        state.dom_mutated = true;
        Some(child)
    })?;
    if removed.is_none() {
        return Err(JsNativeError::typ()
            .with_message("NotFoundError: child is not a child of this node")
            .into());
    }
    Ok(child_val.clone())
}

fn element_append(this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let parent = require_live_handle(this, context)?;
    let max_bytes = with_bridge(context, |state| state.limits.max_string_bytes)?;
    for arg in args {
        if let Some(child) = read_handle_from_value(arg) {
            with_doc_dom(context, parent.doc_id, |state| {
                if parent.doc_id == child.doc_id
                    && state
                        .dom
                        .get_checked(parent.slot, parent.generation)
                        .is_some()
                    && state
                        .dom
                        .get_checked(child.slot, child.generation)
                        .is_some()
                    && append_node_or_fragment(&mut state.dom, parent.slot, child.slot)
                {
                    state.dom_mutated = true;
                }
            })?;
        } else {
            let text = arg.to_string(context)?.to_std_string_escaped();
            check_string_limit(&text, max_bytes, "append text")?;
            with_doc_dom(context, parent.doc_id, |state| {
                let txt_slot = state.dom.alloc_slot(NodeKind::Text(text), Vec::new());
                state.dom.append_child(parent.slot, txt_slot);
                state.dom_mutated = true;
            })?;
        }
    }
    Ok(JsValue::undefined())
}
fn element_get_inner_html(
    this: &JsValue,
    _args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let handle = require_live_handle(this, context)?;
    let html = with_doc_dom(context, handle.doc_id, |state| {
        let mut out = String::new();
        if let Some(node) = state.dom.get_checked(handle.slot, handle.generation) {
            let children = node.children.clone();
            for child in children {
                serialize_node(&state.dom, child, &mut out, 0);
            }
        }
        out
    })?;
    Ok(JsString::from(html).into())
}

fn element_set_inner_html(
    this: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let handle = require_live_handle(this, context)?;
    let max_bytes = with_bridge(context, |state| state.limits.max_string_bytes)?;
    let html = args
        .get_or_undefined(0)
        .to_string(context)?
        .to_std_string_escaped();
    check_string_limit(&html, max_bytes, "innerHTML")?;
    with_doc_dom(context, handle.doc_id, |state| {
        if state
            .dom
            .get_checked(handle.slot, handle.generation)
            .is_none()
        {
            return;
        }
        let existing_children = state
            .dom
            .get(handle.slot)
            .map(|n| n.children.clone())
            .unwrap_or_default();
        for child in existing_children {
            state.dom.detach(child);
        }
        if !html.is_empty() {
            let wrapped = format!("<!doctype html><html><body>{html}</body></html>");
            let parsed = parse_html_chunked(&wrapped);
            if let Some(body_slot) = parsed
                .iter_slots()
                .find(|s| s.tag().is_some_and(|t| t.eq_ignore_ascii_case("body")))
                .map(|s| s.slot_index)
                && let Some(body) = parsed.get(body_slot)
            {
                let top_children = body.children.clone();
                for src_idx in top_children {
                    clone_subtree_into(&parsed, src_idx, &mut state.dom, handle.slot, 0);
                }
            }
        }
        state.dom_mutated = true;
    })?;
    Ok(JsValue::undefined())
}
pub(super) fn clone_subtree_into(
    src_dom: &SlabDom,
    src_idx: u32,
    dst_dom: &mut SlabDom,
    dst_parent: u32,
    depth: usize,
) {
    if depth > 64 {
        return;
    }
    let Some(node) = src_dom.get(src_idx) else {
        return;
    };
    match &node.kind {
        NodeKind::Text(text) => {
            let slot = dst_dom.alloc_slot(NodeKind::Text(text.clone()), Vec::new());
            dst_dom.append_child(dst_parent, slot);
        }
        NodeKind::Element { tag, .. } => {
            let slot =
                dst_dom.alloc_slot(NodeKind::Element { tag: tag.clone() }, node.attrs.clone());
            dst_dom.append_child(dst_parent, slot);
            for &child in &node.children {
                clone_subtree_into(src_dom, child, dst_dom, slot, depth.saturating_add(1));
            }
        }
        _ => {}
    }
}

fn serialize_node(dom: &SlabDom, idx: u32, out: &mut String, depth: usize) {
    if depth > 64 {
        return;
    }
    let Some(node) = dom.get(idx) else {
        return;
    };
    match &node.kind {
        NodeKind::Text(text) => out.push_str(text),
        NodeKind::Element { tag, .. } => {
            out.push('<');
            out.push_str(tag);
            for (k, v) in &node.attrs {
                out.push(' ');
                out.push_str(k);
                out.push_str("=\"");
                out.push_str(&v.replace('"', "&quot;"));
                out.push('"');
            }
            out.push('>');
            for &child in &node.children {
                serialize_node(dom, child, out, depth.saturating_add(1));
            }
            out.push_str("</");
            out.push_str(tag);
            out.push('>');
        }
        _ => {}
    }
}

fn element_get_width(
    this: &JsValue,
    _args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    element_get_dim(this, "width", 300, context)
}

fn element_set_width(this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    element_set_dim(this, "width", args, context)
}

fn element_get_height(
    this: &JsValue,
    _args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    element_get_dim(this, "height", 150, context)
}

fn element_set_height(
    this: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    element_set_dim(this, "height", args, context)
}

fn element_get_dim(
    this: &JsValue,
    attr: &str,
    canvas_default: u32,
    context: &mut Context,
) -> JsResult<JsValue> {
    let handle = require_live_handle(this, context)?;
    let val = with_doc_dom(context, handle.doc_id, |state| {
        let node = state.dom.get_checked(handle.slot, handle.generation)?;
        if let Some(raw) = node.attr(attr)
            && let Ok(n) = raw.trim().parse::<u32>()
        {
            return Some(n);
        }
        node.tag()
            .is_some_and(|t| t.eq_ignore_ascii_case("canvas"))
            .then_some(canvas_default)
    })?;
    Ok(JsValue::from(val.unwrap_or(0)))
}

fn element_layout_dim(handle: &ElementHandle, attr: &str, default: f64, context: &Context) -> f64 {
    with_doc_dom(context, handle.doc_id, |state| {
        let node = state.dom.get_checked(handle.slot, handle.generation)?;
        node.attr(attr)
            .and_then(|raw| raw.trim().trim_end_matches("px").trim().parse::<f64>().ok())
            .filter(|v| v.is_finite() && *v > 0.0)
    })
    .ok()
    .flatten()
    .unwrap_or(default)
}

fn element_get_layout_width(
    this: &JsValue,
    _args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let handle = require_live_handle(this, context)?;
    let w = element_layout_dim(&handle, "width", DEFAULT_VIEWPORT_WIDTH, context);
    Ok(JsValue::from(w))
}

fn element_get_layout_height(
    this: &JsValue,
    _args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let handle = require_live_handle(this, context)?;
    let h = element_layout_dim(&handle, "height", DEFAULT_VIEWPORT_HEIGHT, context);
    Ok(JsValue::from(h))
}

fn element_get_bounding_client_rect(
    this: &JsValue,
    _args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let handle = require_live_handle(this, context)?;
    let w = element_layout_dim(&handle, "width", DEFAULT_VIEWPORT_WIDTH, context);
    let h = element_layout_dim(&handle, "height", DEFAULT_VIEWPORT_HEIGHT, context);
    let rect = ObjectInitializer::new(context)
        .property(js_string!("x"), 0.0, Attribute::all())
        .property(js_string!("y"), 0.0, Attribute::all())
        .property(js_string!("left"), 0.0, Attribute::all())
        .property(js_string!("top"), 0.0, Attribute::all())
        .property(js_string!("right"), w, Attribute::all())
        .property(js_string!("bottom"), h, Attribute::all())
        .property(js_string!("width"), w, Attribute::all())
        .property(js_string!("height"), h, Attribute::all())
        .build();
    Ok(rect.into())
}

fn element_set_dim(
    this: &JsValue,
    attr: &str,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let handle = require_live_handle(this, context)?;
    let n = args.get_or_undefined(0).to_u32(context).unwrap_or(0);
    with_doc_dom(context, handle.doc_id, |state| {
        if let Some(node) = state.dom.get_mut(handle.slot)
            && node.generation == handle.generation
        {
            node.set_attr(attr, n.to_string());
            state.dom_mutated = true;
        }
    })?;
    Ok(JsValue::undefined())
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use crate::dom::parse_html_chunked;
    use crate::js::backend::JsLimits;
    use crate::js::realm::FrameJsRealm;

    #[test]
    fn dom_extras_support_match_media_style_class_name_inner_html_and_append() {
        let mut dom = parse_html_chunked(
            r#"<!doctype html><html><body><div id="box"></div><div id="out"></div></body></html>"#,
        );
        let mut realm = FrameJsRealm::new(1);
        let cache = HashMap::new();
        realm
            .eval_script(
                &mut dom,
                r##"
                var box = document.getElementById("box");
                box.className = "alpha beta";
                box.style.backgroundColor = "red";
                box.innerHTML = "<span id='s'>hi</span>";
                var extra = document.createElementNS("http://www.w3.org/2000/svg", "svg");
                extra.setAttributeNS("http://www.w3.org/1999/xlink", "xlink:href", "#r");
                box.append(" ", extra);
                var m1 = window.matchMedia("(orientation: landscape)").matches;
                var m2 = window.matchMedia("(max-width: 760px)").matches;
                var bg = box.style.backgroundColor;
                var rect = box.getBoundingClientRect();
                var out = [box.className, bg, m1, m2, !!document.documentElement, !!box.firstChild, rect.width, rect.height].join("|");
                document.getElementById("out").textContent = out;
                "##,
                JsLimits::default(),
                Some("http://127.0.0.1:8080/index.html"),
                None,
                &cache,
            )
            .expect("eval dom extras");
        let out_slot = dom
            .iter_slots()
            .find(|s| s.attr("id") == Some("out"))
            .expect("out div");
        assert_eq!(
            dom.text_content(out_slot.slot_index),
            "alpha beta|red|true|false|true|true|1280|720"
        );
    }

    #[test]
    fn document_fragment_append_insert_remove_and_text_node_value() {
        let mut dom = parse_html_chunked(
            r#"<!doctype html><html><body><div id="p"></div><div id="q"></div><div id="out"></div></body></html>"#,
        );
        let mut realm = FrameJsRealm::new(1);
        let cache = HashMap::new();
        realm
            .eval_script(
                &mut dom,
                r#"
                var p = document.getElementById("p");
                var q = document.getElementById("q");
                var frag = document.createDocumentFragment();
                var a = document.createElement("span");
                var t = document.createTextNode("init");
                t.nodeValue = "hello";
                a.appendChild(t);
                var b = document.createElement("b");
                b.textContent = "world";
                frag.appendChild(a);
                frag.appendChild(b);
                p.appendChild(frag);
                var fragEmpty = frag.childNodes.length === 0;
                p.removeChild(b);
                var frag2 = document.createDocumentFragment();
                frag2.appendChild(b);
                p.insertBefore(frag2, a);
                var movedOrder = p.childNodes.length === 2 && p.childNodes[0].tagName === "B" && p.childNodes[1].tagName === "SPAN";
                q.insertBefore(a, null);
                var movedParent = a.parentNode !== null && p.childNodes.length === 1 && q.childNodes.length === 1;
                var tnVal = t.nodeValue + "/" + t.data;
                t.data = "updated";
                var tnUpd = t.textContent;
                q.textContent = "";
                var cleared = q.childNodes.length === 0;
                document.getElementById("out").textContent =
                    [fragEmpty, movedOrder, movedParent, tnVal, tnUpd, cleared].join("|");
                "#,
                JsLimits::default(),
                Some("http://127.0.0.1:8080/index.html"),
                None,
                &cache,
            )
            .expect("eval fragment and text node value");
        let out_slot = dom
            .iter_slots()
            .find(|s| s.attr("id") == Some("out"))
            .expect("out div");
        assert_eq!(
            dom.text_content(out_slot.slot_index),
            "true|true|true|hello/hello|updated|true"
        );
    }
}
