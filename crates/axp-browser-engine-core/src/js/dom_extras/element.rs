//! Extra DOM element accessors and methods (`className`, `innerHTML`, `append`,
//! `removeChild`, `firstChild`, `setAttributeNS`, `width`, `height`, layout metrics,
//! and `getBoundingClientRect` / `getClientRects`).

use ecmar::{EcmaResult, Handle, JsValue, Vm};

use crate::dom::{NodeKind, NodeSlot};
use crate::js::dom_bridge::{check_string_limit, with_bridge};
use crate::js::dom_constructors::upgrade_custom_elements_in_subtree;
use crate::js::dom_ranges::element_append_child_impl;
use crate::js::ecmar_rt::{
    StatelessMethodFn, alloc_array, arg, define_method, define_stateless_accessor,
    define_stateless_method, dom_exception, get_prop, js_null, js_num, js_str, js_undef, set_prop,
    type_error,
};
use crate::js::element::{
    ElementHandle, make_element_object, read_handle_from_value, reclaim_unwrapped_subtrees,
    require_live_handle,
};
use crate::js::iframe::with_doc_dom;
use crate::js::iframe_lifecycle::is_callable;
use crate::js::observer::record_attribute_mutation;
use crate::js::web_apis::arg_str_cow;

use super::attributes::element_get_attributes;
use super::child_nodes::el_get_child_nodes;
use super::dataset::el_get_dataset;
use super::node_ops::{
    el_clone_node, el_compare_document_position, el_contains, el_insert_adjacent_html,
    el_insert_adjacent_text, el_is_equal_node, el_is_same_node,
};
use super::outer_html::{
    element_get_node_value, element_is_hidden_or_detached, element_set_node_value,
};
use super::style::element_get_style;
use super::traversal::{
    el_get_elements_by_class_name, el_get_elements_by_tag_name, el_get_is_connected,
    el_get_last_child, el_get_last_el_child, el_get_local_name, el_get_namespace_uri,
    el_get_next_el_sib, el_get_next_sib, el_get_node_name, el_get_node_type, el_get_owner_doc,
    el_get_parent_element, el_get_prev_el_sib, el_get_prev_sib, el_get_scroll_top,
    el_has_attribute, el_noop, el_query_selector, el_query_selector_all, el_replace_child,
    el_replace_children, el_set_scroll_top,
};
use super::window::{DEFAULT_VIEWPORT_HEIGHT, DEFAULT_VIEWPORT_WIDTH};

/// Attach extra `Node` accessors and methods onto the shared `Node.prototype`.
pub(crate) fn attach_extra_node_apis(vm: &mut Vm, proto: Handle) -> EcmaResult<()> {
    define_stateless_accessor(vm, proto, "firstChild", Some(element_get_first_child), None)?;
    define_stateless_accessor(
        vm,
        proto,
        "nodeValue",
        Some(element_get_node_value),
        Some(element_set_node_value),
    )?;
    let getters: [(&str, StatelessMethodFn); 9] = [
        ("nextSibling", el_get_next_sib),
        ("previousSibling", el_get_prev_sib),
        ("lastChild", el_get_last_child),
        ("childNodes", el_get_child_nodes),
        ("nodeType", el_get_node_type),
        ("nodeName", el_get_node_name),
        ("ownerDocument", el_get_owner_doc),
        ("parentElement", el_get_parent_element),
        ("isConnected", el_get_is_connected),
    ];
    for (name, getter) in getters {
        define_stateless_accessor(vm, proto, name, Some(getter), None)?;
    }
    define_stateless_accessor(vm, proto, "namespaceURI", Some(el_get_namespace_uri), None)?;
    define_stateless_accessor(vm, proto, "localName", Some(el_get_local_name), None)?;
    define_stateless_accessor(vm, proto, "prefix", Some(|_, _, _| Ok(js_null())), None)?;
    define_stateless_method(vm, proto, "replaceChild", el_replace_child)?;
    define_stateless_method(vm, proto, "removeChild", element_remove_child)?;
    define_stateless_method(vm, proto, "cloneNode", el_clone_node)?;
    define_method(vm, proto, "contains", Box::new(el_contains))?;
    define_method(
        vm,
        proto,
        "compareDocumentPosition",
        Box::new(el_compare_document_position),
    )?;
    define_method(vm, proto, "isSameNode", Box::new(el_is_same_node))?;
    define_method(vm, proto, "isEqualNode", Box::new(el_is_equal_node))?;
    super::node_std::install_node_std_members(vm, proto)?;
    Ok(())
}

/// Attach extra accessors and methods onto the shared `Element.prototype`.
pub(crate) fn attach_extra_element_apis(vm: &mut Vm, proto: Handle) -> EcmaResult<()> {
    attach_value_accessors(vm, proto)?;
    attach_layout_and_relation_accessors(vm, proto)?;
    attach_extra_element_methods(vm, proto)?;
    Ok(())
}

fn attach_value_accessors(vm: &mut Vm, proto: Handle) -> EcmaResult<()> {
    define_stateless_accessor(
        vm,
        proto,
        "className",
        Some(element_get_class_name),
        Some(element_set_class_name),
    )?;
    define_stateless_accessor(
        vm,
        proto,
        "innerHTML",
        Some(element_get_inner_html),
        Some(element_set_inner_html),
    )?;
    define_stateless_accessor(
        vm,
        proto,
        "outerHTML",
        Some(super::outer_html::element_get_outer_html),
        Some(super::outer_html::element_set_outer_html),
    )?;
    define_stateless_accessor(
        vm,
        proto,
        "outerText",
        Some(super::outer_html::element_get_outer_text),
        Some(super::outer_html::element_set_outer_text),
    )?;
    define_stateless_accessor(vm, proto, "style", Some(element_get_style), None)?;
    define_stateless_accessor(
        vm,
        proto,
        "scrollTop",
        Some(el_get_scroll_top),
        Some(el_set_scroll_top),
    )?;
    define_stateless_accessor(vm, proto, "dataset", Some(el_get_dataset), None)?;
    Ok(())
}

fn attach_layout_and_relation_accessors(vm: &mut Vm, proto: Handle) -> EcmaResult<()> {
    let getters: [(&str, StatelessMethodFn); 8] = [
        ("offsetWidth", element_get_layout_width),
        ("offsetHeight", element_get_layout_height),
        ("clientWidth", element_get_layout_width),
        ("clientHeight", element_get_layout_height),
        ("scrollHeight", element_get_layout_height),
        ("nextElementSibling", el_get_next_el_sib),
        ("previousElementSibling", el_get_prev_el_sib),
        ("lastElementChild", el_get_last_el_child),
    ];
    for (name, getter) in getters {
        define_stateless_accessor(vm, proto, name, Some(getter), None)?;
    }
    Ok(())
}

fn attach_extra_element_methods(vm: &mut Vm, proto: Handle) -> EcmaResult<()> {
    define_stateless_method(vm, proto, "focus", el_noop)?;
    define_stateless_method(vm, proto, "blur", el_noop)?;
    define_stateless_method(vm, proto, "scrollIntoView", el_scroll_into_view)?;
    define_stateless_method(vm, proto, "scrollTo", el_noop)?;
    define_stateless_method(vm, proto, "scrollBy", el_noop)?;
    define_stateless_method(vm, proto, "scroll", el_noop)?;
    define_method(
        vm,
        proto,
        "getBoundingClientRect",
        Box::new(element_get_bounding_client_rect),
    )?;
    define_method(
        vm,
        proto,
        "getClientRects",
        Box::new(element_get_client_rects),
    )?;
    define_stateless_method(vm, proto, "append", element_append)?;
    define_stateless_method(
        vm,
        proto,
        "prepend",
        crate::js::dom_constructors::node_prepend,
    )?;
    define_stateless_method(
        vm,
        proto,
        "before",
        crate::js::dom_constructors::char_data_before,
    )?;
    define_stateless_method(
        vm,
        proto,
        "after",
        crate::js::dom_constructors::char_data_after,
    )?;
    define_stateless_method(
        vm,
        proto,
        "replaceWith",
        crate::js::dom_constructors::char_data_replace_with,
    )?;
    attach_positional_html_methods(vm, proto)?;
    define_method(
        vm,
        proto,
        "setAttributeNS",
        Box::new(element_set_attribute_ns),
    )?;
    define_stateless_accessor(vm, proto, "attributes", Some(element_get_attributes), None)?;
    define_stateless_method(
        vm,
        proto,
        "removeAttributeNode",
        element_remove_attribute_node,
    )?;
    define_method(vm, proto, "hasAttribute", Box::new(el_has_attribute))?;
    define_method(vm, proto, "querySelector", Box::new(el_query_selector))?;
    define_method(
        vm,
        proto,
        "querySelectorAll",
        Box::new(el_query_selector_all),
    )?;
    define_method(
        vm,
        proto,
        "getElementsByTagName",
        Box::new(el_get_elements_by_tag_name),
    )?;
    define_method(
        vm,
        proto,
        "getElementsByClassName",
        Box::new(el_get_elements_by_class_name),
    )?;
    define_method(vm, proto, "replaceChildren", Box::new(el_replace_children))?;
    define_method(
        vm,
        proto,
        "insertAdjacentHTML",
        Box::new(el_insert_adjacent_html),
    )?;
    define_method(
        vm,
        proto,
        "insertAdjacentText",
        Box::new(el_insert_adjacent_text),
    )?;
    Ok(())
}

fn attach_positional_html_methods(vm: &mut Vm, proto: Handle) -> EcmaResult<()> {
    use crate::js::dom_html_insert as hi;
    for (name, f) in [
        (
            "setHTMLUnsafe",
            hi::element_set_html_unsafe as StatelessMethodFn,
        ),
        ("appendHTML", hi::node_append_html),
        ("appendHTMLUnsafe", hi::node_append_html_unsafe),
        ("prependHTML", hi::node_prepend_html),
        ("prependHTMLUnsafe", hi::node_prepend_html_unsafe),
        ("beforeHTML", hi::node_before_html),
        ("beforeHTMLUnsafe", hi::node_before_html_unsafe),
        ("afterHTML", hi::node_after_html),
        ("afterHTMLUnsafe", hi::node_after_html_unsafe),
        ("replaceWithHTML", hi::node_replace_with_html),
        ("replaceWithHTMLUnsafe", hi::node_replace_with_html_unsafe),
    ] {
        define_stateless_method(vm, proto, name, f)?;
    }
    Ok(())
}

fn el_scroll_into_view(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let handle = require_live_handle(vm, this)?;
    let bounds =
        crate::js::doc_layout_cache::compute_doc_layout(vm, handle.doc_id, |_dom, tree| {
            tree.get(handle.slot).map(|b| b.bounds)
        })?;
    if let Some(rect) = bounds {
        let clamped = (
            rect.x.clamp(0.0, 1_000_000.0),
            rect.y.clamp(0.0, 1_000_000.0),
        );
        with_bridge(vm, |state| {
            state.scroll_to = Some(clamped);
        })?;
        super::window::sync_scroll_globals(vm, clamped.0, clamped.1);
    }
    Ok(js_undef())
}

fn element_get_class_name(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let handle = require_live_handle(vm, this)?;
    let val = with_doc_dom(vm, handle.doc_id, |state| {
        state
            .dom
            .get_checked(handle.slot, handle.generation)
            .and_then(|node| node.attr("class"))
            .unwrap_or("")
            .to_owned()
    })?;
    js_str(vm, &val)
}

fn element_set_class_name(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let handle = crate::js::element::read_element_handle(vm, this)
        .ok_or_else(|| type_error("invalid DOM element handle"))?;
    let val_arg = arg(args, 0);
    let value_cow: std::borrow::Cow<'_, str> = if let Some(s) = vm.heap.as_str(val_arg) {
        s
    } else {
        std::borrow::Cow::Owned(crate::js::ecmar_rt::to_dom_string(vm, val_arg)?)
    };
    crate::js::iframe::with_target_dom_mut(vm, handle.doc_id, |dom, mutated, limits, _| {
        check_string_limit(value_cow.as_ref(), limits.max_string_bytes, "className")?;
        let track_index = !dom.is_index_full_dirty();
        let Some(node) = dom.get_mut(handle.slot) else {
            return Err(type_error("stale or removed DOM element handle"));
        };
        if node.generation != handle.generation {
            return Err(type_error("stale or removed DOM element handle"));
        }
        if node.attr("class") == Some(value_cow.as_ref()) {
            return Ok(());
        }
        if track_index {
            let old_val = node.attr("class").map(str::to_owned);
            node.set_attr_str("class", value_cow.as_ref());
            dom.note_index_attr_change(handle.slot, "class", old_val, Some(value_cow.into_owned()));
        } else {
            node.set_attr_str("class", value_cow.as_ref());
        }
        *mutated = true;
        Ok(())
    })??;
    Ok(js_undef())
}

fn element_set_attribute_ns(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let handle = require_live_handle(vm, this)?;
    let max_bytes = with_bridge(vm, |state| state.limits.max_string_bytes)?;
    let ns_arg = arg(args, 0);
    let ns_opt: Option<String> = if ns_arg.is_nullish() {
        None
    } else {
        let s = vm.format_value(ns_arg);
        check_string_limit(&s, max_bytes, "namespaceURI")?;
        (!s.is_empty()).then_some(s)
    };
    let name = arg_str_cow(vm, args, 1).into_owned();
    let value = arg_str_cow(vm, args, 2).into_owned();
    check_string_limit(&name, max_bytes, "attribute name")?;
    check_string_limit(&value, max_bytes, "attribute value")?;
    super::attributes::record_attr_ns(vm, &handle, &name, ns_opt.as_deref());
    let _prev_val = with_doc_dom(vm, handle.doc_id, |state| {
        let old = state
            .dom
            .get_checked(handle.slot, handle.generation)?
            .attr(&name)
            .map(str::to_owned);
        if old.as_deref() == Some(value.as_str()) {
            return None;
        }
        if let Some(node) = state.dom.get_mut(handle.slot) {
            node.set_attr(&name, value.clone());
            state
                .dom
                .note_index_attr_change(handle.slot, &name, old.clone(), Some(value));
            state.dom_mutated = true;
            return Some(old);
        }
        None
    })?;
    Ok(js_undef())
}

/// Implementation of `Element.prototype.removeAttributeNode(attrNode)`.
pub(crate) fn element_remove_attribute_node(
    vm: &mut Vm,
    this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    let handle = require_live_handle(vm, this)?;
    let attr_val = arg(args, 0);
    let attr_obj = attr_val
        .as_handle()
        .ok_or_else(|| type_error("removeAttributeNode requires an Attr object"))?;
    let name_val = get_prop(vm, attr_obj, "name")?;
    let name = vm.format_value(name_val);
    let max_bytes = with_bridge(vm, |state| state.limits.max_string_bytes)?;
    check_string_limit(&name, max_bytes, "attribute name")?;
    let outcome = with_doc_dom(vm, handle.doc_id, |state| {
        if handle.slot == state.dom.document_slot() {
            return Err("cannot remove attribute on document node");
        }
        let old = state
            .dom
            .get_checked(handle.slot, handle.generation)
            .and_then(|n| n.attr(&name))
            .map(str::to_owned);
        if let Some(prev) = old
            && let Some(node) = state.dom.get_mut(handle.slot)
            && node.remove_attr(&name)
        {
            state
                .dom
                .note_index_attr_change(handle.slot, &name, Some(prev.clone()), None);
            state.dom_mutated = true;
            return Ok(Some(prev));
        }
        Ok(None)
    })?;
    let Some(_prev) = outcome.map_err(|msg| dom_exception("HierarchyRequestError", msg))? else {
        return Err(dom_exception(
            "NotFoundError",
            "attribute node is not owned by this element",
        ));
    };
    set_prop(vm, attr_obj, "ownerElement", js_null())?;
    record_attribute_mutation(vm, handle, &name);
    Ok(attr_val)
}

fn element_get_first_child(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let child_handle = crate::js::element::with_live_node(vm, this, |dom, handle, node| {
        let &first = node.children.first()?;
        let child = dom.get(first)?;
        Some(ElementHandle {
            slot: child.slot_index,
            generation: child.generation,
            doc_id: handle.doc_id,
        })
    })?;
    match child_handle {
        Some(h) => Ok(JsValue::from_handle(make_element_object(h, vm)?)),
        None => Ok(js_null()),
    }
}

pub(crate) fn element_remove_child(
    vm: &mut Vm,
    this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    let parent = require_live_handle(vm, this)?;
    let child_val = arg(args, 0);
    let child = read_handle_from_value(vm, child_val)
        .ok_or_else(|| type_error("removeChild requires a DOM node"))?;
    let removed = with_doc_dom(vm, parent.doc_id, |state| {
        if parent.doc_id != child.doc_id {
            return None;
        }
        let child_node = state.dom.get_checked(child.slot, child.generation)?;
        if child_node.parent != parent.slot {
            return None;
        }
        let parent_connected = crate::js::dom_bridge::is_node_connected(&state.dom, parent.slot);
        let iframes = if state.child_frames.is_empty() {
            Vec::new()
        } else {
            crate::js::iframe_globals::collect_removed_iframes(&state.dom, &[child.slot])
        };
        crate::js::focus_forms::notify_ranges_remove_from_current_parent(
            vm,
            &state.dom,
            parent.doc_id,
            child.slot,
        );
        state.dom.detach(child.slot);
        state.dom_mutated = true;
        Some((parent_connected, iframes))
    })?;
    let Some((parent_connected, removed_iframes)) = removed else {
        return Err(dom_exception(
            "NotFoundError",
            "child is not a child of this node",
        ));
    };
    crate::js::iframe_globals::cleanup_removed_iframes(vm, parent.doc_id, &removed_iframes);
    crate::js::ecmar_rt::detach_subtree_tree_group(
        vm,
        parent.doc_id,
        parent.slot,
        parent_connected,
        child.slot,
    );
    if crate::js::observer::has_active_child_list_observer(vm) {
        crate::js::observer::record_child_list_mutation(vm, parent, Vec::new(), vec![child]);
    }
    Ok(child_val)
}

pub(crate) fn element_append(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let parent = require_live_handle(vm, this)?;
    let mut appended_text = false;
    for &item in args {
        if read_handle_from_value(vm, item).is_some() {
            element_append_child_impl(vm, this, &[item])?;
        } else {
            let text = vm.format_value(item);
            let max_bytes = with_bridge(vm, |state| state.limits.max_string_bytes)?;
            check_string_limit(&text, max_bytes, "append text")?;
            with_doc_dom(vm, parent.doc_id, |state| {
                let txt_slot = state.dom.alloc_slot(NodeKind::Text(text), Vec::new());
                state.dom.append_child(parent.slot, txt_slot);
                state.dom_mutated = true;
            })?;
            appended_text = true;
        }
    }
    if appended_text {
        super::inline_script::notify_slotchange(vm, &parent);
    }
    Ok(js_undef())
}

fn element_get_inner_html(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let handle = require_live_handle(vm, this)?;
    let (target_slot, target_gen) = crate::js::focus_forms::template_content_slot(
        vm,
        handle.doc_id,
        handle.slot,
        handle.generation,
    )
    .unwrap_or((handle.slot, handle.generation));
    let html = with_doc_dom(vm, handle.doc_id, |state| {
        let mut out = String::new();
        if let Some(node) = state.dom.get_checked(target_slot, target_gen) {
            let children = node.children.clone();
            for child in children {
                super::outer_html::serialize_node(&state.dom, child, &mut out, 0);
            }
        }
        out
    })?;
    js_str(vm, &html)
}

fn element_set_inner_html(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let handle = require_live_handle(vm, this)?;
    let max_bytes = with_bridge(vm, |state| state.limits.max_string_bytes)?;
    let html = arg_str_cow(vm, args, 0);
    check_string_limit(&html, max_bytes, "innerHTML")?;
    let is_empty = html.is_empty();
    let is_plain_text = !is_empty && !html.contains('<') && !html.contains('&');
    let (target_slot, target_gen) = crate::js::focus_forms::template_content_slot(
        vm,
        handle.doc_id,
        handle.slot,
        handle.generation,
    )
    .unwrap_or((handle.slot, handle.generation));
    let (removed_iframes, parent_connected, existing_children) =
        with_doc_dom(vm, handle.doc_id, |state| {
            if state.dom.get_checked(target_slot, target_gen).is_none() {
                return (Vec::new(), false, Vec::new());
            }
            let parent_connected =
                crate::js::dom_bridge::is_node_connected(&state.dom, target_slot);
            if let Some(children) = state.dom.get(target_slot).map(|n| n.children.clone()) {
                crate::js::focus_forms::notify_ranges_remove_children(
                    vm,
                    &state.dom,
                    handle.doc_id,
                    target_slot,
                    &children,
                );
            }
            let existing_children = state.dom.clear_children(target_slot);
            let iframes = if !state.child_frames.is_empty() && !existing_children.is_empty() {
                crate::js::iframe_globals::collect_removed_iframes(&state.dom, &existing_children)
            } else {
                Vec::new()
            };
            if !existing_children.is_empty() {
                reclaim_unwrapped_subtrees(vm, &mut state.dom, handle.doc_id, &existing_children);
            }
            if is_plain_text {
                let txt_slot = state
                    .dom
                    .alloc_slot(NodeKind::Text(html.into_owned()), Vec::new());
                state.dom.append_child(target_slot, txt_slot);
            } else if !is_empty {
                let mut tag_buf = [0u8; 32];
                let mut tag_owned = String::new();
                let context_tag = {
                    let raw = state
                        .dom
                        .get(handle.slot)
                        .and_then(NodeSlot::tag)
                        .unwrap_or("div");
                    if let Some(dst) = tag_buf.get_mut(..raw.len()) {
                        dst.copy_from_slice(raw.as_bytes());
                        std::str::from_utf8(dst).unwrap_or("div")
                    } else {
                        tag_owned.push_str(raw);
                        tag_owned.as_str()
                    }
                };
                state
                    .dom
                    .parse_html_fragment_into(target_slot, context_tag, html.as_ref());
            }
            state.dom_mutated = true;
            (iframes, parent_connected, existing_children)
        })?;
    crate::js::iframe_globals::cleanup_removed_iframes(vm, handle.doc_id, &removed_iframes);
    if !existing_children.is_empty() {
        crate::js::ecmar_rt::detach_subtrees_tree_group(
            vm,
            handle.doc_id,
            target_slot,
            parent_connected,
            &existing_children,
        );
    }
    if !is_empty && !is_plain_text {
        upgrade_custom_elements_in_subtree(
            vm,
            ElementHandle {
                slot: target_slot,
                generation: target_gen,
                doc_id: handle.doc_id,
            },
        )?;
    }
    Ok(js_undef())
}

fn element_layout_dim(vm: &Vm, handle: &ElementHandle, attr: &str, default: f64) -> f64 {
    with_doc_dom(vm, handle.doc_id, |state| {
        let node = state.dom.get_checked(handle.slot, handle.generation)?;
        node.attr(attr)
            .and_then(|raw| raw.trim().trim_end_matches("px").trim().parse::<f64>().ok())
            .filter(|v| v.is_finite() && *v > 0.0)
    })
    .ok()
    .flatten()
    .unwrap_or(default)
}

fn element_get_layout_width(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let handle = require_live_handle(vm, this)?;
    Ok(js_num(element_layout_dim(
        vm,
        &handle,
        "width",
        DEFAULT_VIEWPORT_WIDTH,
    )))
}

fn element_get_layout_height(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let handle = require_live_handle(vm, this)?;
    Ok(js_num(element_layout_dim(
        vm,
        &handle,
        "height",
        DEFAULT_VIEWPORT_HEIGHT,
    )))
}

fn element_get_bounding_client_rect(
    vm: &mut Vm,
    this: JsValue,
    _args: &[JsValue],
) -> EcmaResult<JsValue> {
    let handle = require_live_handle(vm, this)?;
    let w = element_layout_dim(vm, &handle, "width", DEFAULT_VIEWPORT_WIDTH);
    let h = element_layout_dim(vm, &handle, "height", DEFAULT_VIEWPORT_HEIGHT);
    let rect = crate::js::dom_ranges::build_dom_rect(vm, 0.0, 0.0, w, h)?;
    Ok(JsValue::from_handle(rect))
}

fn element_get_client_rects(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let handle = require_live_handle(vm, this)?;
    if element_is_hidden_or_detached(vm, &handle) {
        return Ok(JsValue::from_handle(alloc_array(vm, Vec::new())?));
    }
    let rect = match this
        .as_handle()
        .and_then(|h| get_prop(vm, h, "getBoundingClientRect").ok())
        .filter(|v| is_callable(*v))
    {
        Some(f) => vm.call_value(f, this, &[])?,
        None => element_get_bounding_client_rect(vm, this, args)?,
    };
    Ok(JsValue::from_handle(alloc_array(vm, vec![rect])?))
}

#[cfg(test)]
mod tests {
    use crate::dom::parse_html_chunked;
    use crate::js::backend::JsLimits;
    use crate::js::realm::FrameJsRealm;

    #[test]
    fn dom_extras_support_match_media_style_class_name_inner_html_and_append() {
        let mut dom = parse_html_chunked(
            r#"<!doctype html><html><body><div id="box"></div><div id="out"></div></body></html>"#,
        );
        let mut realm = FrameJsRealm::new(1);
        let cache = crate::js::FetchCacheMap::default();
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
                var rects = box.getClientRects();
                var detached = document.createElement("div");
                var hidden = document.createElement("div");
                hidden.setAttribute("style", "display: none");
                document.body.appendChild(hidden);
                var rectChecks = rects.length === 1 && rects[0].width === rect.width && rects[0].height === rect.height && detached.getClientRects().length === 0 && hidden.getClientRects().length === 0;
                var out = [box.className, bg, m1, m2, !!document.documentElement, !!box.firstChild, rect.width, Math.round(rect.height * 10) / 10, rectChecks].join("|");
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
        let out_text = dom.text_content(out_slot.slot_index);
        let parts: Vec<&str> = out_text.split('|').collect();
        assert_eq!(parts.len(), 9, "unexpected output: {out_text}");
        assert_eq!(
            &parts[..7],
            ["alpha beta", "red", "true", "false", "true", "true", "1280"]
        );
        let rect_h: f64 = parts[7].parse().expect("rect height f64");
        assert!(
            (rect_h - 19.2).abs() < 1.0,
            "expected measured single-line height ~19.2px, got {rect_h}"
        );
        assert_eq!(parts[8], "true");
    }

    #[test]
    fn document_fragment_append_insert_remove_and_text_node_value() {
        let mut dom = parse_html_chunked(
            r#"<!doctype html><html><body><div id="p"></div><div id="q"></div><div id="out"></div></body></html>"#,
        );
        let mut realm = FrameJsRealm::new(1);
        let cache = crate::js::FetchCacheMap::default();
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

    #[test]
    fn shadow_root_append_unpacks_imported_template_content_and_connects_custom_element() {
        let mut dom = parse_html_chunked(
            r#"<!doctype html><html><body><template id="tpl"><my-leaf>ok</my-leaf><span>two</span></template><div id="host"></div><div id="out"></div></body></html>"#,
        );
        let mut realm = FrameJsRealm::new(1);
        let cache = crate::js::FetchCacheMap::default();
        realm
            .eval_script(
                &mut dom,
                r#"
                var connected = 0;
                class MyLeaf extends HTMLElement {
                    connectedCallback() { connected += 1; }
                }
                customElements.define("my-leaf", MyLeaf);
                var tpl = document.getElementById("tpl");
                var host = document.getElementById("host");
                var sr = host.attachShadow({ mode: "open" });
                var frag = document.importNode(tpl.content, true);
                sr.append(frag);
                var tplKept = tpl.content.childNodes.length === 2;
                var fragDrained = frag.childNodes.length === 0;
                var srCount = sr.childNodes.length;
                document.getElementById("out").textContent =
                    [tplKept, fragDrained, srCount, connected].join("|");
                "#,
                JsLimits::default(),
                Some("http://127.0.0.1:8080/index.html"),
                None,
                &cache,
            )
            .expect("eval template import into shadowRoot");
        let out_slot = dom
            .iter_slots()
            .find(|s| s.attr("id") == Some("out"))
            .expect("out div");
        assert_eq!(dom.text_content(out_slot.slot_index), "true|true|2|1");
    }

    #[test]
    fn is_connected_and_namespace_uri() {
        let mut dom = parse_html_chunked(
            r#"<!doctype html><html><body><div id="host"></div><div id="out"></div></body></html>"#,
        );
        let mut realm = FrameJsRealm::new(1);
        let cache = crate::js::FetchCacheMap::default();
        realm
            .eval_script(
                &mut dom,
                r#"
                var host = document.getElementById("host");
                var detached = document.createElement("div");
                var sr = host.attachShadow({ mode: "open" });
                var inShadow = document.createElement("span");
                sr.appendChild(inShadow);
                var svg = document.createElementNS("http://www.w3.org/2000/svg", "svg");
                var g = document.createElementNS("http://www.w3.org/2000/svg", "g");
                svg.appendChild(g);
                var fo = document.createElementNS("http://www.w3.org/2000/svg", "foreignObject");
                var foDiv = document.createElement("div");
                fo.appendChild(foDiv);
                svg.appendChild(fo);
                var math = document.createElementNS("http://www.w3.org/1998/Math/MathML", "math");
                var txt = document.createTextNode("hi");
                var frag = document.createDocumentFragment();
                document.getElementById("out").textContent = [
                    host.isConnected,
                    detached.isConnected,
                    inShadow.isConnected,
                    host.namespaceURI,
                    svg.namespaceURI,
                    g.namespaceURI,
                    foDiv.namespaceURI,
                    math.namespaceURI,
                    txt.namespaceURI === null,
                    frag.namespaceURI === null,
                ].join("|");
                "#,
                JsLimits::default(),
                Some("http://127.0.0.1:8080/index.html"),
                None,
                &cache,
            )
            .expect("eval isConnected and namespaceURI");
        let out_slot = dom
            .iter_slots()
            .find(|s| s.attr("id") == Some("out"))
            .expect("out div");
        assert_eq!(
            dom.text_content(out_slot.slot_index),
            "true|false|true|http://www.w3.org/1999/xhtml|http://www.w3.org/2000/svg|http://www.w3.org/2000/svg|http://www.w3.org/1999/xhtml|http://www.w3.org/1998/Math/MathML|true|true"
        );
    }

    #[test]
    fn remove_attribute_node_removes_attr_and_returns_node() {
        let mut dom = parse_html_chunked(
            r#"<!doctype html><html><body><div id="el" data-x="1"></div><div id="out"></div></body></html>"#,
        );
        let mut realm = FrameJsRealm::new(1);
        let cache = crate::js::FetchCacheMap::default();
        realm
            .eval_script(
                &mut dom,
                r#"
                var el = document.getElementById("el");
                var attr = { name: "data-x", value: "1" };
                var returned = el.removeAttributeNode(attr);
                var missingThrew = false;
                try {
                    el.removeAttributeNode(attr);
                } catch (e) {
                    missingThrew = true;
                }
                document.getElementById("out").textContent = [
                    returned === attr,
                    el.hasAttribute("data-x"),
                    el.getAttribute("data-x") === null,
                    missingThrew,
                ].join("|");
                "#,
                JsLimits::default(),
                Some("http://127.0.0.1:8080/index.html"),
                None,
                &cache,
            )
            .expect("eval removeAttributeNode");
        let out_slot = dom
            .iter_slots()
            .find(|s| s.attr("id") == Some("out"))
            .expect("out div");
        assert_eq!(
            dom.text_content(out_slot.slot_index),
            "true|false|true|true"
        );
    }

    #[test]
    fn element_attributes_named_node_map_and_clear_loop() {
        let mut dom = parse_html_chunked(
            r#"<!doctype html><html><body><div id="el"></div><div id="out"></div></body></html>"#,
        );
        let mut realm = FrameJsRealm::new(1);
        let cache = crate::js::FetchCacheMap::default();
        realm
            .eval_script(
                &mut dom,
                r#"
                var el = document.createElement("div");
                el.setAttribute("class", "cm-line");
                el.setAttribute("dir", "auto");
                var lenBefore = el.attributes.length;
                var firstName = el.attributes[0].name;
                var firstOwner = el.attributes[0].ownerElement === el;
                var dirVal = el.attributes.getNamedItem("dir").value;
                var namedDir = el.attributes.dir.value;
                var itemOne = el.attributes.item(1).name;
                while (el.attributes.length) {
                    el.removeAttributeNode(el.attributes[0]);
                }
                document.getElementById("out").textContent = [
                    lenBefore,
                    firstName,
                    firstOwner,
                    dirVal,
                    namedDir,
                    itemOne,
                    el.attributes.length,
                    el.hasAttributes(),
                ].join("|");
                "#,
                JsLimits::default(),
                Some("http://127.0.0.1:8080/index.html"),
                None,
                &cache,
            )
            .expect("eval element attributes");
        let out_slot = dom
            .iter_slots()
            .find(|s| s.attr("id") == Some("out"))
            .expect("out div");
        assert_eq!(
            dom.text_content(out_slot.slot_index),
            "2|class|true|auto|auto|dir|0|false"
        );
    }

    #[test]
    fn live_named_node_map_updates_on_mutations_and_remove_attribute_node() {
        let mut dom =
            parse_html_chunked(r#"<!doctype html><html><body><div id="out"></div></body></html>"#);
        let mut realm = FrameJsRealm::new(1);
        let cache = crate::js::FetchCacheMap::default();
        realm
            .eval_script(
                &mut dom,
                r#"
                var el = document.createElement("div");
                el.setAttribute("class", "a");
                el.setAttribute("dir", "auto");
                var attrs = el.attributes;
                var len0 = attrs.length;
                el.setAttribute("data-k", "v");
                var len1 = attrs.length;
                var first = attrs[0];
                var detached = el.removeAttributeNode(first);
                var detachedOwnerNull = detached.ownerElement === null;
                var len2 = attrs.length;
                var newFirstName = attrs[0].name;
                el.removeAttribute("dir");
                var len3 = attrs.length;
                while (attrs.length > 0) {
                    el.removeAttributeNode(attrs[0]);
                }
                var len4 = attrs.length;
                var threwMissing = false;
                try {
                    el.removeAttributeNode(detached);
                } catch (e) {
                    threwMissing = String(e).indexOf("NotFoundError") !== -1;
                }
                document.getElementById("out").textContent = [
                    len0,
                    len1,
                    detachedOwnerNull,
                    len2,
                    newFirstName,
                    len3,
                    len4,
                    threwMissing,
                ].join("|");
                "#,
                JsLimits::default(),
                Some("http://127.0.0.1:8080/index.html"),
                None,
                &cache,
            )
            .expect("eval live NamedNodeMap");
        let out_slot = dom
            .iter_slots()
            .find(|s| s.attr("id") == Some("out"))
            .expect("out div");
        assert_eq!(
            dom.text_content(out_slot.slot_index),
            "2|3|true|2|dir|1|0|true"
        );
    }

    #[test]
    fn inner_html_reclaims_unwrapped_subtrees_and_preserves_wrapped_detached_nodes() {
        let mut dom = parse_html_chunked(
            r#"<!doctype html><html><body><div id="root"><span>keep</span></div><div id="out"></div></body></html>"#,
        );
        let mut realm = FrameJsRealm::new(1);
        let cache = crate::js::FetchCacheMap::default();
        realm
            .eval_script(
                &mut dom,
                r#"
                var root = document.getElementById("root");
                var saved = root.firstChild;
                root.innerHTML = "";
                var kept = saved.textContent;
                for (var i = 0; i < 500; i++) {
                    root.innerHTML = "<div class='item'><span>row " + i + "</span></div>";
                }
                document.getElementById("out").textContent = kept + "|" + root.firstChild.textContent;
                "#,
                JsLimits::default(),
                Some("http://127.0.0.1:8080/index.html"),
                None,
                &cache,
            )
            .expect("eval innerHTML reclamation");
        let out_slot = dom
            .iter_slots()
            .find(|s| s.attr("id") == Some("out"))
            .expect("out div");
        assert_eq!(dom.text_content(out_slot.slot_index), "keep|row 499");
        assert!(
            dom.slot_capacity() < 32,
            "expected slot_capacity to reuse freed slots, got {}",
            dom.slot_capacity()
        );
    }

    #[test]
    fn html_element_inner_text_skips_hidden_and_separates_blocks() {
        let mut dom = parse_html_chunked(
            r#"<!doctype html><html><body><div id="src"><h1>Title</h1><p>one<br>two</p><script>bad()</script><style>.x{}</style><noscript>nojs</noscript><template><span>tpl</span></template><span hidden>secret</span></div><div id="dst"></div></body></html>"#,
        );
        let mut realm = FrameJsRealm::new(1);
        let cache = crate::js::FetchCacheMap::default();
        realm
            .eval_script(
                &mut dom,
                r#"
                var src = document.getElementById("src");
                var dst = document.getElementById("dst");
                dst.innerText = src.innerText;
                "#,
                JsLimits::default(),
                Some("http://127.0.0.1:8080/index.html"),
                None,
                &cache,
            )
            .expect("eval innerText");
        let dst_slot = dom
            .iter_slots()
            .find(|s| s.attr("id") == Some("dst"))
            .expect("dst div");
        assert_eq!(dom.inner_text(dst_slot.slot_index), "Title\n\none\ntwo");
        let br_count = dst_slot
            .children
            .iter()
            .filter(|&&idx| dom.get(idx).and_then(crate::dom::NodeSlot::tag) == Some("br"))
            .count();
        assert_eq!(br_count, 3);
    }

    #[test]
    fn script_src_resolves_against_base_url_preserving_raw_attribute() {
        let mut dom = parse_html_chunked(
            r#"<!doctype html><html><head><script id="s" src="runtime.js"></script><script id="empty" src=""></script><script id="missing"></script></head><body><div id="out"></div></body></html>"#,
        );
        let mut realm = FrameJsRealm::new(1);
        let cache = crate::js::FetchCacheMap::default();
        realm
            .eval_script(
                &mut dom,
                r#"
                var s = document.getElementById("s");
                var e = document.getElementById("empty");
                var m = document.getElementById("missing");
                document.getElementById("out").textContent = [
                    s.src,
                    s.getAttribute("src"),
                    e.src,
                    m.src
                ].join("|");
                "#,
                JsLimits::default(),
                Some("https://microsoft.github.io/monaco-editor/"),
                None,
                &cache,
            )
            .expect("eval script.src");
        let out_slot = dom
            .iter_slots()
            .find(|s| s.attr("id") == Some("out"))
            .expect("out div");
        assert_eq!(
            dom.text_content(out_slot.slot_index),
            "https://microsoft.github.io/monaco-editor/runtime.js|runtime.js|https://microsoft.github.io/monaco-editor/|"
        );
    }

    #[test]
    fn element_positional_html_methods_insert_and_replace() {
        let mut dom = parse_html_chunked(
            r#"<!doctype html><body><div id="box"><span id="mid">M</span></div><div id="out"></div></body>"#,
        );
        let mut realm = FrameJsRealm::new(1);
        let cache = crate::js::FetchCacheMap::default();
        realm
            .eval_script(
                &mut dom,
                r#"
                const box = document.getElementById('box');
                const mid = document.getElementById('mid');
                box.appendHTML('<b>A</b>');
                box.prependHTML('<i>P</i>');
                mid.beforeHTML('<u>B</u>');
                mid.afterHTML('<em>F</em>');
                mid.replaceWithHTML('<strong>R</strong>');
                document.getElementById('out').textContent = box.textContent;
                "#,
                JsLimits::default(),
                Some("https://example.test/"),
                None,
                &cache,
            )
            .expect("eval positional html methods");
        let out_slot = dom
            .iter_slots()
            .find(|s| s.attr("id") == Some("out"))
            .expect("out div");
        assert_eq!(dom.text_content(out_slot.slot_index), "PBRFA");
    }

    #[test]
    fn set_html_unsafe_parse_html_unsafe_and_safe_script_stripping() {
        let mut dom = parse_html_chunked(
            r#"<!doctype html><body><div id="box"></div><div id="safe"></div><div id="unsafe"></div><div id="out"></div></body>"#,
        );
        let mut realm = FrameJsRealm::new(1);
        let cache = crate::js::FetchCacheMap::default();
        realm
            .eval_script(
                &mut dom,
                r#"
                const box = document.getElementById('box');
                box.setHTMLUnsafe('<script>var x=1;</script><span>ok</span>');
                const setUnsafeOk = box.getElementsByTagName('script').length === 1 && box.textContent.indexOf('ok') !== -1;

                const parsed = Document.parseHTMLUnsafe('<p id="u">hi</p><script></script>');
                const parseUnsafeOk = (parsed instanceof Document) &&
                    parsed.querySelector('#u').textContent === 'hi' &&
                    parsed.getElementsByTagName('script').length === 1;

                const safeEl = document.getElementById('safe');
                safeEl.appendHTML('<script>bad()</script><b>s</b>');
                const safeStripped = safeEl.getElementsByTagName('script').length === 0 && safeEl.textContent === 's';

                const unsafeEl = document.getElementById('unsafe');
                unsafeEl.appendHTMLUnsafe('<script>keep()</script><b>u</b>');
                const unsafeKept = unsafeEl.getElementsByTagName('script').length === 1 && unsafeEl.textContent.indexOf('u') !== -1;

                document.getElementById('out').textContent = [setUnsafeOk, parseUnsafeOk, safeStripped, unsafeKept].join('|');
                "#,
                JsLimits::default(),
                Some("https://example.test/"),
                None,
                &cache,
            )
            .expect("eval setHTMLUnsafe/parseHTMLUnsafe/safe stripping");
        let out_slot = dom
            .iter_slots()
            .find(|s| s.attr("id") == Some("out"))
            .expect("out div");
        assert_eq!(dom.text_content(out_slot.slot_index), "true|true|true|true");
    }

    #[test]
    fn detached_mutation_observer_and_template_inner_html() {
        let mut dom = parse_html_chunked(r#"<!doctype html><body><div id="out"></div></body>"#);
        let mut realm = FrameJsRealm::new(1);
        let cache = crate::js::FetchCacheMap::default();
        realm
            .eval_script(
                &mut dom,
                r#"
                var tp = document.createElement("template");
                tp.innerHTML = "<u><s>x</s></u>";
                tp.content.firstChild.mark = "tpl";
                var tplAfterRead = tp.innerHTML;
                tp.innerHTML = "<b>y</b>";
                var tplUpdated = tp.content.firstChild.tagName + ":" + tp.innerHTML;

                var d = document.createElement("div");
                d.innerHTML = "<p></p>";
                var m = [];
                new MutationObserver(function (r) {
                    m = m.concat(r);
                    document.getElementById("out").textContent = [
                        tplAfterRead,
                        tplUpdated,
                        m.length,
                        m[0].target.tagName,
                        m[0].removedNodes[0].mark
                    ].join("|");
                }).observe(d, { childList: true });
                var p = d.firstChild;
                p.mark = "mo";
                d.removeChild(p);
                "#,
                JsLimits::default(),
                Some("https://example.test/"),
                None,
                &cache,
            )
            .expect("eval detached MutationObserver and template innerHTML");
        let out_slot = dom
            .iter_slots()
            .find(|s| s.attr("id") == Some("out"))
            .expect("out div");
        assert_eq!(
            dom.text_content(out_slot.slot_index),
            "<u><s>x</s></u>|B:<b>y</b>|1|DIV|mo"
        );
    }
}
