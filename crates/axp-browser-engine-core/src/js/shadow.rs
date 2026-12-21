//! Shadow DOM JS bridge (`attachShadow`, `shadowRoot`, `innerHTML`, and scoped queries).

use boa_engine::object::builtins::JsArray;
use boa_engine::object::{FunctionObjectBuilder, ObjectInitializer};
use boa_engine::property::Attribute;
use boa_engine::{
    Context, JsArgs, JsNativeError, JsObject, JsResult, JsString, JsValue, NativeFunction,
    js_string,
};

use crate::css::{parse_selector_list_strict, selector_list_matches};
use crate::dom::{NodeKind, NodeSlot, ShadowMode, SlabDom, parse_html_chunked};
use crate::js::dom_bridge::{check_string_limit, evict_element_wrappers, with_bridge};
use crate::js::element::{
    ElementHandle, collect_subtree_handles, element_append_child, make_element_object,
    require_live_handle,
};
use crate::js::iframe::with_doc_dom;
use crate::js::observer::{element_get_children, element_insert_before};
use crate::js::web_apis::make_dom_exception_error;

const MAX_TRAVERSAL_NODES: usize = 65_536;
const MAX_QUERY_RESULTS: usize = 4_096;
const MAX_SHADOW_FRAGMENT_DEPTH: usize = 64;

pub(crate) use crate::js::dom_constructors::install_custom_elements_api;

/// Implementation of `el.attachShadow(init)`.
pub(crate) fn element_attach_shadow(
    this: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let host = require_live_handle(this, context)?;
    let init = args
        .get_or_undefined(0)
        .as_object()
        .ok_or_else(|| JsNativeError::typ().with_message("attachShadow requires an init object"))?;
    let mode_str = init
        .get(js_string!("mode"), context)?
        .to_string(context)?
        .to_std_string_escaped();
    let mode = match mode_str.as_str() {
        "open" => ShadowMode::Open,
        "closed" => ShadowMode::Closed,
        _ => {
            return Err(JsNativeError::typ()
                .with_message("attachShadow mode must be 'open' or 'closed'")
                .into());
        }
    };

    let root_handle = crate::js::iframe::with_doc_dom(context, host.doc_id, |state| {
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
    .ok_or_else(|| {
        JsNativeError::error()
            .with_message("NotSupportedError: shadow root cannot be attached to this host")
    })?;

    Ok(make_shadow_root_object(root_handle, context).into())
}

/// Getter for `el.shadowRoot`.
///
/// Returns the shadow root wrapper only when `mode == ShadowMode::Open`.
pub(crate) fn element_get_shadow_root(
    this: &JsValue,
    _args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let host = require_live_handle(this, context)?;
    let open_root = crate::js::iframe::with_doc_dom(context, host.doc_id, |state| {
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
    Ok(open_root.map_or_else(JsValue::null, |handle| {
        make_shadow_root_object(handle, context).into()
    }))
}

/// Construct a JS `ShadowRoot` wrapper backed by unforgeable [`ElementHandle`] data.
pub(crate) fn make_shadow_root_object(handle: ElementHandle, context: &mut Context) -> JsObject {
    let attrs = Attribute::CONFIGURABLE | Attribute::ENUMERABLE;
    let text_get = build_getter(context, "textContent", shadow_get_text);
    let text_set = build_setter(context, "textContent", shadow_set_text);
    let inner_get = build_getter(context, "innerHTML", shadow_get_inner_html);
    let inner_set = build_setter(context, "innerHTML", shadow_set_inner_html);
    let children_get = build_getter(context, "children", element_get_children);
    let mode_get = build_getter(context, "mode", shadow_get_mode);
    let host_get = build_getter(context, "host", shadow_get_host);
    let adopted = JsArray::new(context);

    ObjectInitializer::with_native_data(handle, context)
        .function(
            NativeFunction::from_fn_ptr(element_append_child),
            js_string!("appendChild"),
            1,
        )
        .function(
            NativeFunction::from_fn_ptr(element_insert_before),
            js_string!("insertBefore"),
            2,
        )
        .function(
            NativeFunction::from_fn_ptr(shadow_query_selector),
            js_string!("querySelector"),
            1,
        )
        .function(
            NativeFunction::from_fn_ptr(shadow_query_selector_all),
            js_string!("querySelectorAll"),
            1,
        )
        .accessor(
            js_string!("textContent"),
            Some(text_get),
            Some(text_set),
            attrs,
        )
        .accessor(
            js_string!("innerHTML"),
            Some(inner_get),
            Some(inner_set),
            attrs,
        )
        .accessor(js_string!("children"), Some(children_get), None, attrs)
        .accessor(js_string!("mode"), Some(mode_get), None, attrs)
        .accessor(js_string!("host"), Some(host_get), None, attrs)
        .property(
            js_string!("adoptedStyleSheets"),
            adopted,
            Attribute::WRITABLE | Attribute::CONFIGURABLE | Attribute::ENUMERABLE,
        )
        .build()
}

fn build_getter(
    context: &mut Context,
    name: &str,
    getter_fn: fn(&JsValue, &[JsValue], &mut Context) -> JsResult<JsValue>,
) -> boa_engine::object::builtins::JsFunction {
    FunctionObjectBuilder::new(context.realm(), NativeFunction::from_fn_ptr(getter_fn))
        .name(JsString::from(format!("get {name}")))
        .length(0)
        .constructor(false)
        .build()
}

fn build_setter(
    context: &mut Context,
    name: &str,
    setter_fn: fn(&JsValue, &[JsValue], &mut Context) -> JsResult<JsValue>,
) -> boa_engine::object::builtins::JsFunction {
    FunctionObjectBuilder::new(context.realm(), NativeFunction::from_fn_ptr(setter_fn))
        .name(JsString::from(format!("set {name}")))
        .length(1)
        .constructor(false)
        .build()
}

fn require_shadow_handle(this: &JsValue, context: &Context) -> JsResult<ElementHandle> {
    let handle = require_live_handle(this, context)?;
    let is_shadow = with_doc_dom(context, handle.doc_id, |state| {
        state
            .dom
            .get_checked(handle.slot, handle.generation)
            .is_some_and(|node| matches!(node.kind, NodeKind::ShadowRoot(_)))
    })?;
    if !is_shadow {
        return Err(JsNativeError::typ()
            .with_message("invalid ShadowRoot handle")
            .into());
    }
    Ok(handle)
}

fn shadow_get_mode(this: &JsValue, _args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let handle = require_shadow_handle(this, context)?;
    let mode = with_doc_dom(context, handle.doc_id, |state| {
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
    Ok(JsString::from(mode).into())
}

fn shadow_get_host(this: &JsValue, _args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let handle = require_shadow_handle(this, context)?;
    let host = with_doc_dom(context, handle.doc_id, |state| {
        let root = state.dom.get_checked(handle.slot, handle.generation)?;
        let host_slot = root.shadow_host?;
        let host_node = state.dom.get(host_slot)?;
        Some(ElementHandle {
            slot: host_node.slot_index,
            generation: host_node.generation,
            doc_id: handle.doc_id,
        })
    })?;
    Ok(host.map_or_else(JsValue::null, |h| make_element_object(h, context).into()))
}

fn shadow_get_text(this: &JsValue, _args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let handle = require_shadow_handle(this, context)?;
    let text = with_doc_dom(context, handle.doc_id, |state| {
        state.dom.text_content(handle.slot)
    })?;
    Ok(JsString::from(text).into())
}

fn shadow_set_text(this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let handle = require_shadow_handle(this, context)?;
    let text = args
        .get_or_undefined(0)
        .to_string(context)?
        .to_std_string_escaped();
    let max_bytes = with_bridge(context, |state| state.limits.max_string_bytes)?;
    check_string_limit(&text, max_bytes, "textContent")?;
    let removed = with_doc_dom(context, handle.doc_id, |state| {
        let removed = clear_children(&mut state.dom, handle.slot);
        let text_slot = state.dom.alloc_slot(NodeKind::Text(text), Vec::new());
        state.dom.append_child(handle.slot, text_slot);
        state.dom_mutated = true;
        removed
    })?;
    evict_element_wrappers(context, handle.doc_id, &removed);
    Ok(JsValue::undefined())
}

fn shadow_get_inner_html(
    this: &JsValue,
    _args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let handle = require_shadow_handle(this, context)?;
    let html = with_doc_dom(context, handle.doc_id, |state| {
        serialize_children_html(&state.dom, handle.slot, state.limits.max_string_bytes)
    })?;
    Ok(JsString::from(html).into())
}

fn shadow_set_inner_html(
    this: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let handle = require_shadow_handle(this, context)?;
    let html = args
        .get_or_undefined(0)
        .to_string(context)?
        .to_std_string_escaped();
    let max_bytes = with_bridge(context, |state| state.limits.max_string_bytes)?;
    check_string_limit(&html, max_bytes, "innerHTML")?;

    let wrapped = format!("<!doctype html><html><body>{html}</body></html>");
    let fragment = parse_html_chunked(&wrapped);
    let body_children = find_body_children(&fragment);

    let Ok(total_nodes) = inspect_fragment(&fragment, &body_children) else {
        return Err(JsNativeError::range()
            .with_message("innerHTML exceeded maximum shadow fragment depth")
            .into());
    };
    let outcome = with_doc_dom(context, handle.doc_id, |state| {
        let remaining = state
            .limits
            .max_created_elements
            .saturating_sub(state.created_elements);
        if total_nodes > remaining {
            return Err(Vec::new());
        }
        let removed = clear_children(&mut state.dom, handle.slot);
        let mut budget = remaining;
        let mut cloned = 0usize;
        for src_child in body_children {
            match clone_subtree(
                &fragment,
                src_child,
                &mut state.dom,
                handle.slot,
                &mut budget,
            ) {
                Ok(count) => cloned = cloned.saturating_add(count),
                Err(()) => return Err(removed),
            }
        }
        state.created_elements = state.created_elements.saturating_add(cloned);
        state.dom_mutated = true;
        Ok(removed)
    })?;
    let removed = match outcome {
        Ok(removed) => removed,
        Err(removed) => {
            evict_element_wrappers(context, handle.doc_id, &removed);
            return Err(JsNativeError::range()
                .with_message("innerHTML exceeded max_created_elements budget")
                .into());
        }
    };
    evict_element_wrappers(context, handle.doc_id, &removed);
    Ok(JsValue::undefined())
}

fn shadow_query_selector(
    this: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let handle = require_shadow_handle(this, context)?;
    let selector = args
        .get_or_undefined(0)
        .to_string(context)?
        .to_std_string_escaped();
    let max_bytes = with_bridge(context, |state| state.limits.max_string_bytes)?;
    check_string_limit(&selector, max_bytes, "selector")?;
    let list = parse_selector_list_strict(&selector)
        .map_err(|()| make_dom_exception_error(context, "invalid selector", "SyntaxError"))?;
    let found = with_doc_dom(context, handle.doc_id, |state| {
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
    Ok(found.map_or_else(JsValue::null, |h| make_element_object(h, context).into()))
}

fn shadow_query_selector_all(
    this: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let handle = require_shadow_handle(this, context)?;
    let selector = args
        .get_or_undefined(0)
        .to_string(context)?
        .to_std_string_escaped();
    let max_bytes = with_bridge(context, |state| state.limits.max_string_bytes)?;
    check_string_limit(&selector, max_bytes, "selector")?;
    let list = parse_selector_list_strict(&selector)
        .map_err(|()| make_dom_exception_error(context, "invalid selector", "SyntaxError"))?;
    let handles = with_doc_dom(context, handle.doc_id, |state| {
        find_in_subtree(
            &state.dom,
            handle.slot,
            handle.doc_id,
            |slot| selector_list_matches(&state.dom, slot.slot_index, &list),
            MAX_QUERY_RESULTS,
        )
    })?;
    let array = JsArray::new(context);
    for h in handles {
        let obj: JsValue = make_element_object(h, context).into();
        array.push(obj, context)?;
    }
    Ok(array.into())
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
        if matches!(slot.kind, NodeKind::Element { .. }) && predicate(slot) {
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
    let mut removed = Vec::new();
    for child in children {
        let subtree = collect_subtree_handles(dom, child);
        if dom.remove_subtree(child) > 0 {
            removed.extend(subtree);
        }
    }
    removed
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
        NodeKind::Comment(comment) => {
            out.push_str("<!--");
            out.push_str(comment);
            out.push_str("-->");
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
