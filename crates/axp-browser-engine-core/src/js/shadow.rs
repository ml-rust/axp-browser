//! Shadow DOM JS bridge (`attachShadow`, `shadowRoot`, `innerHTML`, and scoped queries).

use ecmar::{EcmaResult, Handle, JsValue, Vm};

use crate::css::{parse_selector_list_strict, selector_list_matches};
use crate::dom::{NodeKind, NodeSlot, ShadowMode, SlabDom, parse_html_chunked};
use crate::js::dom_bridge::{
    cache_element_wrapper, check_string_limit, get_cached_element_wrapper, with_bridge,
};
pub(crate) use crate::js::dom_constructors::install_custom_elements_api;
use crate::js::dom_constructors::upgrade_custom_elements_in_subtree;
use crate::js::ecmar_rt::{
    alloc_array, arg, arg_str, define_accessor, define_readonly_prop, define_stateless_accessor,
    define_stateless_method, get_prop, install_host_data_object, js_bool, js_null, js_num, js_str,
    js_undef, range_error, set_prop, throw_dom_exception, type_error,
};
use crate::js::element::{
    ElementHandle, dom_prototypes, element_append_child, make_element_object,
    read_handle_from_value, require_live_handle,
};
use crate::js::iframe::with_doc_dom;
use crate::js::observer::element_get_children;

const MAX_TRAVERSAL_NODES: usize = 65_536;
const MAX_QUERY_RESULTS: usize = 4_096;
const MAX_SHADOW_FRAGMENT_DEPTH: usize = 64;

/// Implementation of `el.attachShadow(init)`.
pub(crate) fn element_attach_shadow(
    vm: &mut Vm,
    this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    let host = require_live_handle(vm, this)?;
    let init = arg(args, 0)
        .as_handle()
        .ok_or_else(|| type_error("attachShadow requires an init object"))?;
    let mode_val = get_prop(vm, init, "mode")?;
    let mode_str = vm.format_value(mode_val);
    let mode = match mode_str.as_str() {
        "open" => ShadowMode::Open,
        "closed" => ShadowMode::Closed,
        _ => {
            return Err(type_error("attachShadow mode must be 'open' or 'closed'"));
        }
    };

    let Some(root_handle) = with_doc_dom(vm, host.doc_id, |state| {
        state.dom.get_checked(host.slot, host.generation)?;
        let root_slot = state.dom.attach_shadow(host.slot, mode)?;
        let generation = state.dom.get(root_slot).map_or(0, |n| n.generation);
        state.dom_mutated = true;
        Some(ElementHandle {
            slot: root_slot,
            generation,
            doc_id: host.doc_id,
        })
    })?
    else {
        return Err(throw_dom_exception(
            vm,
            "NotSupportedError",
            "shadow root cannot be attached to this host",
        ));
    };

    Ok(JsValue::from_handle(make_shadow_root_object(
        root_handle,
        vm,
    )?))
}

/// Getter for `el.shadowRoot`.
///
/// Returns the shadow root wrapper only when `mode == ShadowMode::Open`.
pub(crate) fn element_get_shadow_root(
    vm: &mut Vm,
    this: JsValue,
    _args: &[JsValue],
) -> EcmaResult<JsValue> {
    let host = require_live_handle(vm, this)?;
    let open_root = with_doc_dom(vm, host.doc_id, |state| {
        let (root_slot, mode) = state.dom.shadow_root(host.slot)?;
        if mode != ShadowMode::Open {
            return None;
        }
        let generation = state.dom.get(root_slot).map_or(0, |n| n.generation);
        Some(ElementHandle {
            slot: root_slot,
            generation,
            doc_id: host.doc_id,
        })
    })?;
    match open_root {
        Some(handle) => Ok(JsValue::from_handle(make_shadow_root_object(handle, vm)?)),
        None => Ok(js_null()),
    }
}

fn shadow_root_proto(vm: &mut Vm) -> Option<Handle> {
    vm.get_global("ShadowRoot")
        .and_then(|v| v.as_handle())
        .and_then(|ctor| get_prop(vm, ctor, "prototype").ok())
        .and_then(|v| v.as_handle())
        .or_else(|| dom_prototypes(vm).map(|p| p.node_proto))
        .or_else(|| vm.object_proto())
}

/// Construct a JS `ShadowRoot` wrapper backed by unforgeable [`ElementHandle`] data.
pub(crate) fn make_shadow_root_object(handle: ElementHandle, vm: &mut Vm) -> EcmaResult<Handle> {
    if let Some(cached) =
        get_cached_element_wrapper(vm, handle.doc_id, handle.slot, handle.generation)
    {
        return Ok(cached);
    }
    let cache_key = (handle.doc_id, handle.slot, handle.generation);
    let adopted = alloc_array(vm, Vec::new())?;
    let proto = shadow_root_proto(vm);
    let obj = install_host_data_object(vm, proto, handle.clone())?;
    let node_name = js_str(vm, "#document-fragment")?;
    define_readonly_prop(vm, obj, "nodeType", js_num(11.0))?;
    define_readonly_prop(vm, obj, "nodeName", node_name)?;
    attach_shadow_methods(vm, obj)?;
    attach_shadow_accessors(vm, obj)?;
    set_prop(vm, obj, "adoptedStyleSheets", JsValue::from_handle(adopted))?;
    let connected = with_doc_dom(vm, handle.doc_id, |state| {
        crate::js::dom_bridge::is_node_connected(&state.dom, handle.slot)
    })
    .unwrap_or(true);
    if connected {
        cache_element_wrapper(vm, cache_key.0, cache_key.1, cache_key.2, obj)?;
    } else {
        crate::js::dom_bridge::cache_detached_element_wrapper(
            vm,
            cache_key.0,
            cache_key.1,
            cache_key.2,
            obj,
        )?;
        crate::js::ecmar_rt::register_detached_tree_member(vm, cache_key.0, cache_key.1, obj, true);
    }
    Ok(obj)
}

fn attach_shadow_methods(vm: &mut Vm, obj: Handle) -> EcmaResult<()> {
    type ShadowMethod = fn(&mut Vm, JsValue, &[JsValue]) -> EcmaResult<JsValue>;
    let methods: [(&str, ShadowMethod); 19] = [
        ("appendChild", element_append_child),
        ("append", crate::js::dom_extras::element_append),
        ("prepend", crate::js::dom_constructors::node_prepend),
        ("appendHTML", crate::js::dom_bridge_doc::node_append_html),
        (
            "appendHTMLUnsafe",
            crate::js::dom_bridge_doc::node_append_html,
        ),
        ("prependHTML", crate::js::dom_bridge_doc::node_prepend_html),
        (
            "prependHTMLUnsafe",
            crate::js::dom_bridge_doc::node_prepend_html,
        ),
        ("removeChild", crate::js::dom_extras::element_remove_child),
        (
            "insertBefore",
            crate::js::dom_ranges::element_insert_before_impl,
        ),
        ("replaceChild", shadow_replace_child),
        ("contains", shadow_contains),
        ("cloneNode", shadow_clone_node),
        ("getSelection", shadow_get_selection),
        ("getElementById", shadow_get_element_by_id),
        (
            "addEventListener",
            crate::js::events::element_add_event_listener,
        ),
        (
            "removeEventListener",
            crate::js::events::element_remove_event_listener,
        ),
        ("dispatchEvent", crate::js::events::element_dispatch_event),
        ("querySelector", shadow_query_selector),
        ("querySelectorAll", shadow_query_selector_all),
    ];
    for (name, f) in methods {
        define_stateless_method(vm, obj, name, f)?;
    }
    Ok(())
}

fn attach_shadow_accessors(vm: &mut Vm, obj: Handle) -> EcmaResult<()> {
    define_accessor(
        vm,
        obj,
        "textContent",
        Some(Box::new(shadow_get_text)),
        Some(Box::new(shadow_set_text)),
    )?;
    define_stateless_accessor(
        vm,
        obj,
        "innerHTML",
        Some(shadow_get_inner_html),
        Some(shadow_set_inner_html),
    )?;
    define_accessor(
        vm,
        obj,
        "children",
        Some(Box::new(element_get_children)),
        None,
    )?;
    define_accessor(
        vm,
        obj,
        "childNodes",
        Some(Box::new(crate::js::dom_extras::el_get_child_nodes)),
        None,
    )?;
    define_accessor(
        vm,
        obj,
        "firstChild",
        Some(Box::new(shadow_get_first_child)),
        None,
    )?;
    define_accessor(
        vm,
        obj,
        "lastChild",
        Some(Box::new(shadow_get_last_child)),
        None,
    )?;
    define_accessor(
        vm,
        obj,
        "ownerDocument",
        Some(Box::new(shadow_get_owner_document)),
        None,
    )?;
    define_accessor(vm, obj, "mode", Some(Box::new(shadow_get_mode)), None)?;
    define_accessor(vm, obj, "host", Some(Box::new(shadow_get_host)), None)?;
    Ok(())
}

fn shadow_get_first_child(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    shadow_edge_child(vm, this, true)
}

fn shadow_get_last_child(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    shadow_edge_child(vm, this, false)
}

fn shadow_edge_child(vm: &mut Vm, this: JsValue, first: bool) -> EcmaResult<JsValue> {
    let handle = require_shadow_handle(vm, this)?;
    let child_handle = with_doc_dom(vm, handle.doc_id, |state| {
        let node = state.dom.get_checked(handle.slot, handle.generation)?;
        let &slot = if first {
            node.children.first()?
        } else {
            node.children.last()?
        };
        let child = state.dom.get(slot)?;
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

fn shadow_get_owner_document(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let handle = require_shadow_handle(vm, this)?;
    if let Some(doc_id) = handle.doc_id
        && let Some(store) = crate::js::iframe::child_window_store(vm)
        && let Some(&(_, doc_h)) = store.documents.get(&doc_id)
    {
        return Ok(JsValue::from_handle(doc_h));
    }
    Ok(vm.get_global("document").unwrap_or_else(js_null))
}

fn shadow_contains(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let root = require_shadow_handle(vm, this)?;
    let Some(target) = read_handle_from_value(vm, arg(args, 0)) else {
        return Ok(js_bool(false));
    };
    if root.doc_id != target.doc_id {
        return Ok(js_bool(false));
    }
    let contained = with_doc_dom(vm, root.doc_id, |state| {
        let mut cur = target.slot;
        for _ in 0..MAX_TRAVERSAL_NODES {
            if cur == root.slot {
                return true;
            }
            let Some(node) = state.dom.get(cur) else {
                return false;
            };
            if node.parent == crate::dom::NO_NODE {
                return false;
            }
            cur = node.parent;
        }
        false
    })?;
    Ok(js_bool(contained))
}

fn shadow_replace_child(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let new_child = arg(args, 0);
    let old_child = arg(args, 1);
    crate::js::dom_ranges::element_insert_before_impl(vm, this, &[new_child, old_child])?;
    crate::js::dom_extras::element_remove_child(vm, this, &[old_child])
}

fn shadow_clone_node(vm: &mut Vm, _this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    Err(throw_dom_exception(
        vm,
        "NotSupportedError",
        "ShadowRoot nodes cannot be cloned",
    ))
}

fn shadow_get_selection(vm: &mut Vm, _this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let Some(win) = vm.get_global("window").and_then(|v| v.as_handle()) else {
        return Ok(js_null());
    };
    let sel_fn = get_prop(vm, win, "getSelection")?;
    vm.call_value(sel_fn, JsValue::from_handle(win), args)
}

fn require_shadow_handle(vm: &Vm, this: JsValue) -> EcmaResult<ElementHandle> {
    let handle = require_live_handle(vm, this)?;
    let is_shadow = with_doc_dom(vm, handle.doc_id, |state| {
        state
            .dom
            .get_checked(handle.slot, handle.generation)
            .is_some_and(|node| matches!(node.kind, NodeKind::ShadowRoot(_)))
    })?;
    if !is_shadow {
        return Err(type_error("invalid ShadowRoot handle"));
    }
    Ok(handle)
}

fn shadow_get_mode(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let handle = require_shadow_handle(vm, this)?;
    let mode = with_doc_dom(vm, handle.doc_id, |state| {
        state
            .dom
            .get_checked(handle.slot, handle.generation)
            .and_then(|node| match node.kind {
                NodeKind::ShadowRoot(ShadowMode::Open) => Some("open"),
                NodeKind::ShadowRoot(ShadowMode::Closed) => Some("closed"),
                _ => None,
            })
    })?
    .unwrap_or("closed");
    js_str(vm, mode)
}

fn shadow_get_host(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let handle = require_shadow_handle(vm, this)?;
    let host = with_doc_dom(vm, handle.doc_id, |state| {
        let root = state.dom.get_checked(handle.slot, handle.generation)?;
        let host_slot = root.shadow_host?;
        let host_node = state.dom.get(host_slot)?;
        Some(ElementHandle {
            slot: host_node.slot_index,
            generation: host_node.generation,
            doc_id: handle.doc_id,
        })
    })?;
    match host {
        Some(h) => Ok(JsValue::from_handle(make_element_object(h, vm)?)),
        None => Ok(js_null()),
    }
}

fn shadow_get_text(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let handle = require_shadow_handle(vm, this)?;
    let text = with_doc_dom(vm, handle.doc_id, |state| {
        state.dom.text_content(handle.slot)
    })?;
    js_str(vm, &text)
}

fn shadow_set_text(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let handle = require_shadow_handle(vm, this)?;
    let text = arg_str(vm, args, 0);
    let max_bytes = with_bridge(vm, |state| state.limits.max_string_bytes)?;
    check_string_limit(&text, max_bytes, "textContent")?;
    let removed_iframes = with_doc_dom(vm, handle.doc_id, |state| {
        let iframes = clear_children(&mut state.dom, handle.slot);
        let text_slot = state.dom.alloc_slot(NodeKind::Text(text), Vec::new());
        state.dom.append_child(handle.slot, text_slot);
        state.dom_mutated = true;
        iframes
    })?;
    crate::js::iframe_globals::cleanup_removed_iframes(vm, handle.doc_id, &removed_iframes);
    Ok(js_undef())
}

fn shadow_get_inner_html(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let handle = require_shadow_handle(vm, this)?;
    let html = with_doc_dom(vm, handle.doc_id, |state| {
        serialize_children_html(&state.dom, handle.slot, state.limits.max_string_bytes)
    })?;
    js_str(vm, &html)
}

fn shadow_set_inner_html(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let handle = require_shadow_handle(vm, this)?;
    let html = arg_str(vm, args, 0);
    let max_bytes = with_bridge(vm, |state| state.limits.max_string_bytes)?;
    check_string_limit(&html, max_bytes, "innerHTML")?;

    let wrapped = format!("<!doctype html><html><body>{html}</body></html>");
    let fragment = parse_html_chunked(&wrapped);
    let body_children = find_body_children(&fragment);

    let Ok(total_nodes) = inspect_fragment(&fragment, &body_children) else {
        return Err(range_error(
            "innerHTML exceeded maximum shadow fragment depth",
        ));
    };
    let remaining = crate::js::dom_bridge::remaining_dom_node_budget(vm, handle.doc_id)?;
    let outcome = with_doc_dom(vm, handle.doc_id, |state| {
        if total_nodes > remaining {
            return Err(());
        }
        let iframes = clear_children(&mut state.dom, handle.slot);
        let mut budget = remaining;
        for src_child in body_children {
            if clone_subtree(
                &fragment,
                src_child,
                &mut state.dom,
                handle.slot,
                &mut budget,
            )
            .is_err()
            {
                return Err(());
            }
        }
        state.dom_mutated = true;
        Ok(iframes)
    })?;
    let Ok(removed_iframes) = outcome else {
        return Err(range_error(
            "innerHTML exceeded max_created_elements budget",
        ));
    };
    crate::js::iframe_globals::cleanup_removed_iframes(vm, handle.doc_id, &removed_iframes);
    upgrade_custom_elements_in_subtree(vm, handle)?;
    Ok(js_undef())
}

fn shadow_get_element_by_id(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let handle = require_shadow_handle(vm, this)?;
    let id = arg_str(vm, args, 0);
    if id.is_empty() {
        return Ok(js_null());
    }
    let found = with_doc_dom(vm, handle.doc_id, |state| {
        find_in_subtree(
            &state.dom,
            handle.slot,
            handle.doc_id,
            |slot| slot.attr("id") == Some(id.as_str()),
            1,
        )
        .into_iter()
        .next()
    })?;
    match found {
        Some(h) => Ok(JsValue::from_handle(make_element_object(h, vm)?)),
        None => Ok(js_null()),
    }
}

fn shadow_query_selector(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let handle = require_shadow_handle(vm, this)?;
    let selector = arg_str(vm, args, 0);
    let max_bytes = with_bridge(vm, |state| state.limits.max_string_bytes)?;
    check_string_limit(&selector, max_bytes, "selector")?;
    let list = parse_selector_list_strict(&selector)
        .map_err(|()| throw_dom_exception(vm, "SyntaxError", "invalid selector"))?;
    let found = with_doc_dom(vm, handle.doc_id, |state| {
        find_in_subtree(
            &state.dom,
            handle.slot,
            handle.doc_id,
            |slot| selector_list_matches(&state.dom, slot.slot_index, &list),
            1,
        )
        .into_iter()
        .next()
    })?;
    match found {
        Some(h) => Ok(JsValue::from_handle(make_element_object(h, vm)?)),
        None => Ok(js_null()),
    }
}

fn shadow_query_selector_all(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let handle = require_shadow_handle(vm, this)?;
    let selector = arg_str(vm, args, 0);
    let max_bytes = with_bridge(vm, |state| state.limits.max_string_bytes)?;
    check_string_limit(&selector, max_bytes, "selector")?;
    let list = parse_selector_list_strict(&selector)
        .map_err(|()| throw_dom_exception(vm, "SyntaxError", "invalid selector"))?;
    let handles = with_doc_dom(vm, handle.doc_id, |state| {
        find_in_subtree(
            &state.dom,
            handle.slot,
            handle.doc_id,
            |slot| selector_list_matches(&state.dom, slot.slot_index, &list),
            MAX_QUERY_RESULTS,
        )
    })?;
    let mut vals = Vec::with_capacity(handles.len());
    for h in handles {
        vals.push(JsValue::from_handle(make_element_object(h, vm)?));
    }
    Ok(JsValue::from_handle(
        crate::js::class_list::alloc_dom_collection(vm, vals)?,
    ))
}

fn find_in_subtree(
    dom: &SlabDom,
    root: u32,
    doc_id: Option<u32>,
    predicate: impl Fn(&NodeSlot) -> bool,
    limit: usize,
) -> Vec<ElementHandle> {
    let mut results = Vec::new();
    let Some(root_slot) = dom.get(root) else {
        return results;
    };
    let mut stack: Vec<u32> = root_slot.children.iter().rev().copied().collect();
    let mut visited = 0usize;
    while let Some(idx) = stack.pop() {
        if visited >= MAX_TRAVERSAL_NODES || results.len() >= limit {
            break;
        }
        let Some(slot) = dom.get(idx) else {
            continue;
        };
        visited = visited.saturating_add(1);
        if slot.is_real_element() && predicate(slot) {
            results.push(ElementHandle {
                slot: slot.slot_index,
                generation: slot.generation,
                doc_id,
            });
            if results.len() >= limit {
                break;
            }
        }
        for &child in slot.children.iter().rev() {
            stack.push(child);
        }
    }
    results
}

fn clear_children(dom: &mut SlabDom, parent: u32) -> Vec<(u32, u32)> {
    let children = dom
        .get(parent)
        .map_or_else(Vec::new, |node| node.children.clone());
    let iframes = crate::js::iframe_globals::collect_removed_iframes(dom, &children);
    for child in children {
        dom.detach(child);
    }
    iframes
}

fn find_body_children(dom: &SlabDom) -> Vec<u32> {
    dom.iter_slots()
        .find(|slot| slot.tag().is_some_and(|t| t.eq_ignore_ascii_case("body")))
        .map_or_else(Vec::new, |body| body.children.clone())
}

fn inspect_fragment(src: &SlabDom, roots: &[u32]) -> Result<usize, ()> {
    let mut stack: Vec<(u32, usize)> = roots.iter().rev().map(|&idx| (idx, 1)).collect();
    let mut count = 0usize;
    while let Some((idx, depth)) = stack.pop() {
        if depth > MAX_SHADOW_FRAGMENT_DEPTH {
            return Err(());
        }
        let Some(node) = src.get(idx) else {
            continue;
        };
        if is_script_element(node) {
            continue;
        }
        count = count.saturating_add(1);
        let next_depth = depth.saturating_add(1);
        for &child in node.children.iter().rev() {
            stack.push((child, next_depth));
        }
    }
    Ok(count)
}

fn clone_subtree(
    src: &SlabDom,
    src_root: u32,
    dst: &mut SlabDom,
    dst_parent: u32,
    budget: &mut usize,
) -> Result<usize, ()> {
    let mut stack = vec![(src_root, dst_parent, 1usize)];
    let mut cloned = 0usize;
    while let Some((src_idx, parent_idx, depth)) = stack.pop() {
        if depth > MAX_SHADOW_FRAGMENT_DEPTH {
            return Err(());
        }
        let Some(src_node) = src.get(src_idx) else {
            continue;
        };
        if is_script_element(src_node) {
            continue;
        }
        if *budget == 0 {
            return Err(());
        }
        let attrs = sanitize_attrs(&src_node.attrs);
        let dst_slot = dst.alloc_slot(src_node.kind.clone(), attrs);
        dst.append_child(parent_idx, dst_slot);
        *budget = budget.saturating_sub(1);
        cloned = cloned.saturating_add(1);
        let next_depth = depth.saturating_add(1);
        for &child in src_node.children.iter().rev() {
            stack.push((child, dst_slot, next_depth));
        }
    }
    Ok(cloned)
}

fn is_script_element(node: &NodeSlot) -> bool {
    node.tag().is_some_and(|t| t.eq_ignore_ascii_case("script"))
}

fn is_inline_event_attr(name: &str) -> bool {
    name.get(..2)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case("on"))
}

fn sanitize_attrs(attrs: &[(String, String)]) -> Vec<(String, String)> {
    attrs
        .iter()
        .filter(|(name, _)| !is_inline_event_attr(name))
        .cloned()
        .collect()
}

enum SerializeStep<'a> {
    Node(u32, usize),
    CloseTag(&'a str),
}

fn serialize_children_html(dom: &SlabDom, parent: u32, max_bytes: usize) -> String {
    let mut out = String::new();
    let Some(root) = dom.get(parent) else {
        return out;
    };
    let mut stack: Vec<SerializeStep<'_>> = root
        .children
        .iter()
        .rev()
        .map(|&child| SerializeStep::Node(child, 1))
        .collect();
    let mut visited = 0usize;

    while let Some(step) = stack.pop() {
        if out.len() >= max_bytes {
            break;
        }
        match step {
            SerializeStep::CloseTag(tag) => {
                out.push_str("</");
                out.push_str(tag);
                out.push('>');
            }
            SerializeStep::Node(idx, depth) => {
                if visited >= MAX_TRAVERSAL_NODES || depth > MAX_SHADOW_FRAGMENT_DEPTH {
                    continue;
                }
                let Some(node) = dom.get(idx) else {
                    continue;
                };
                visited = visited.saturating_add(1);
                serialize_node(node, depth, &mut out, &mut stack);
            }
        }
    }
    out
}

fn serialize_node<'a>(
    node: &'a NodeSlot,
    depth: usize,
    out: &mut String,
    stack: &mut Vec<SerializeStep<'a>>,
) {
    match &node.kind {
        NodeKind::Text(text) => push_escaped_text(out, text),
        NodeKind::CDataSection(text) => {
            out.push_str("<![CDATA[");
            out.push_str(text);
            out.push_str("]]>");
        }
        NodeKind::Comment(comment) => {
            out.push_str("<!--");
            out.push_str(comment);
            out.push_str("-->");
        }
        NodeKind::ProcessingInstruction { target, data } => {
            out.push_str("<?");
            out.push_str(target);
            out.push(' ');
            out.push_str(data);
            out.push_str("?>");
        }
        NodeKind::Element { tag } => {
            write_open_tag(out, tag, &node.attrs);
            if !is_void_html_element(tag) {
                stack.push(SerializeStep::CloseTag(tag.as_str()));
                let next_depth = depth.saturating_add(1);
                for &child in node.children.iter().rev() {
                    stack.push(SerializeStep::Node(child, next_depth));
                }
            }
        }
        NodeKind::Document | NodeKind::ShadowRoot(_) => {}
    }
}

fn write_open_tag(out: &mut String, tag: &str, attrs: &[(String, String)]) {
    out.push('<');
    out.push_str(tag);
    for (name, val) in attrs {
        out.push(' ');
        out.push_str(name);
        out.push_str("=\"");
        push_escaped_attr(out, val);
        out.push('"');
    }
    out.push('>');
}

fn push_escaped_text(out: &mut String, text: &str) {
    for ch in text.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            _ => out.push(ch),
        }
    }
}

fn push_escaped_attr(out: &mut String, value: &str) {
    for ch in value.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '"' => out.push_str("&quot;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            _ => out.push(ch),
        }
    }
}

fn is_void_html_element(tag: &str) -> bool {
    matches!(
        tag,
        "area"
            | "base"
            | "br"
            | "col"
            | "embed"
            | "hr"
            | "img"
            | "input"
            | "link"
            | "meta"
            | "param"
            | "source"
            | "track"
            | "wbr"
    )
}
