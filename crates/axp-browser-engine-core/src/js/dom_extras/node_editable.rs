//! `contentEditable` property accessors and `Node.prototype.normalize`.

use ecmar::{EcmaResult, JsValue, Vm};

use crate::dom::{NO_NODE, NodeKind};
use crate::js::ecmar_rt::{arg_str, dom_exception, js_bool, js_str, js_undef};
use crate::js::element::require_live_handle;
use crate::js::iframe::with_doc_dom;

/// Native getter for `element.contentEditable`.
pub(crate) fn element_get_content_editable(
    vm: &mut Vm,
    this: JsValue,
    _args: &[JsValue],
) -> EcmaResult<JsValue> {
    let handle = require_live_handle(vm, this)?;
    let val = with_doc_dom(vm, handle.doc_id, |state| {
        let raw = state
            .dom
            .get_checked(handle.slot, handle.generation)
            .and_then(|node| node.attr("contenteditable"));
        match raw.map(str::to_ascii_lowercase).as_deref() {
            Some("") | Some("true") => "true",
            Some("plaintext-only") => "plaintext-only",
            Some("false") => "false",
            _ => "inherit",
        }
    })?;
    js_str(vm, val)
}

/// Native setter for `element.contentEditable`.
pub(crate) fn element_set_content_editable(
    vm: &mut Vm,
    this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    let handle = require_live_handle(vm, this)?;
    let raw = arg_str(vm, args, 0).to_ascii_lowercase();
    let normalized = match raw.as_str() {
        "true" | "false" | "plaintext-only" | "inherit" => raw,
        _ => {
            return Err(dom_exception(
                "SyntaxError",
                &format!("invalid contentEditable value `{raw}`"),
            ));
        }
    };
    let changed = with_doc_dom(vm, handle.doc_id, |state| {
        if let Some(node) = state.dom.get_mut(handle.slot)
            && node.generation == handle.generation
        {
            if normalized == "inherit" {
                node.remove_attr("contenteditable");
            } else {
                node.set_attr("contenteditable", normalized);
            }
            state.dom_mutated = true;
            return true;
        }
        false
    })?;
    if changed {
        crate::js::observer::record_attribute_mutation(vm, handle, "contenteditable");
    }
    Ok(js_undef())
}

/// Native getter for `element.isContentEditable` with ancestor inheritance.
pub(crate) fn element_is_content_editable(
    vm: &mut Vm,
    this: JsValue,
    _args: &[JsValue],
) -> EcmaResult<JsValue> {
    let handle = require_live_handle(vm, this)?;
    let editable = with_doc_dom(vm, handle.doc_id, |state| {
        let mut cur = handle.slot;
        let mut hops = 0usize;
        while cur != NO_NODE && hops < 256 {
            let Some(node) = state.dom.get(cur) else {
                break;
            };
            if let Some(raw) = node.attr("contenteditable") {
                let lower = raw.to_ascii_lowercase();
                if lower.is_empty() || lower == "true" || lower == "plaintext-only" {
                    return true;
                }
                if lower == "false" {
                    return false;
                }
            }
            cur = node.parent;
            hops = hops.saturating_add(1);
        }
        false
    })?;
    Ok(js_bool(editable))
}

/// Implementation of `Node.prototype.normalize()` per the WHATWG DOM spec.
///
/// Removes empty `Text` nodes and merges adjacent `Text` sibling nodes into the
/// first `Text` node throughout the subtree rooted at `this`.
pub(crate) fn node_normalize(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    const MAX_NORMALIZE_NODES: usize = 65_536;
    const MAX_NORMALIZE_DEPTH: usize = 64;
    let handle = require_live_handle(vm, this)?;
    with_doc_dom(vm, handle.doc_id, |state| {
        if state
            .dom
            .get_checked(handle.slot, handle.generation)
            .is_none()
        {
            return;
        }
        let mut stack = vec![(handle.slot, 0usize)];
        let mut visited = 0usize;
        let mut mutated = false;
        while let Some((parent_idx, depth)) = stack.pop() {
            if visited >= MAX_NORMALIZE_NODES || depth > MAX_NORMALIZE_DEPTH {
                break;
            }
            visited = visited.saturating_add(1);
            let Some(children) = state.dom.get(parent_idx).map(|n| n.children.clone()) else {
                continue;
            };
            let mut prev_text_slot: Option<u32> = None;
            let mut child_parents = Vec::new();
            for child_idx in children {
                let is_text = state
                    .dom
                    .get(child_idx)
                    .map(|n| match &n.kind {
                        NodeKind::Text(s) => Some(s.clone()),
                        _ => None,
                    })
                    .unwrap_or(None);
                if let Some(text) = is_text {
                    if text.is_empty() {
                        state.dom.detach(child_idx);
                        mutated = true;
                    } else if let Some(first_idx) = prev_text_slot {
                        if let Some(NodeKind::Text(dst)) =
                            state.dom.get_mut(first_idx).map(|n| &mut n.kind)
                        {
                            dst.push_str(&text);
                        }
                        state.dom.detach(child_idx);
                        mutated = true;
                    } else {
                        prev_text_slot = Some(child_idx);
                    }
                } else {
                    prev_text_slot = None;
                    if depth < MAX_NORMALIZE_DEPTH
                        && state.dom.get(child_idx).is_some_and(|n| {
                            !n.children.is_empty()
                                && matches!(
                                    n.kind,
                                    NodeKind::Element { .. }
                                        | NodeKind::Document
                                        | NodeKind::ShadowRoot(_)
                                )
                        })
                    {
                        child_parents.push((child_idx, depth.saturating_add(1)));
                    }
                }
            }
            for item in child_parents.into_iter().rev() {
                stack.push(item);
            }
        }
        if mutated {
            state.dom_mutated = true;
        }
    })?;
    Ok(js_undef())
}
