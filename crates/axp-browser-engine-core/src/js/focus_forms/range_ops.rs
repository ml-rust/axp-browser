//! DOM `Range` content mutation helpers (`cloneContents`, `extractContents`,
//! `deleteContents`, `insertNode`, `toString`).

use ecmar::{EcmaResult, JsValue, Vm};

use crate::dom::{NO_NODE, NodeKind, SlabDom};
use crate::js::dom_ranges::{
    append_node_or_fragment, common_ancestor, is_fragment_node, read_range, update_range,
    utf16_offset_to_byte,
};
use crate::js::ecmar_rt::{arg, dom_exception, js_str, js_undef};
use crate::js::element::{ElementHandle, make_element_object, require_live_handle};
use crate::js::iframe::with_doc_dom;

const MAX_CLONE_DEPTH: usize = 128;

fn clone_slot_subtree(dom: &mut SlabDom, slot: u32, depth: usize) -> Option<u32> {
    if depth > MAX_CLONE_DEPTH {
        return None;
    }
    let (kind, attrs, children) = {
        let n = dom.get(slot)?;
        let kind = match &n.kind {
            NodeKind::Element { tag } => NodeKind::Element { tag: tag.clone() },
            NodeKind::Text(t) => NodeKind::Text(t.clone()),
            NodeKind::Comment(c) => NodeKind::Comment(c.clone()),
            _ => return None,
        };
        (kind, n.attrs.clone(), n.children.clone())
    };
    let copy = dom.alloc_slot(kind, attrs);
    for child in children {
        if let Some(c) = clone_slot_subtree(dom, child, depth.saturating_add(1)) {
            dom.append_child(copy, c);
        }
    }
    Some(copy)
}

fn range_extract_or_clone(vm: &mut Vm, this: JsValue, delete_source: bool) -> EcmaResult<JsValue> {
    let r = read_range(vm, this)?;
    let doc_id = r.doc_id;
    let frag_handle = with_doc_dom(vm, doc_id, |state| {
        let frag = state.dom.alloc_slot(
            NodeKind::Element {
                tag: "#fragment".to_owned(),
            },
            Vec::new(),
        );
        if let (Some(start), Some(end)) = (&r.start_container, &r.end_container)
            && start == end
        {
            if state
                .dom
                .get(start.slot)
                .is_some_and(|n| matches!(n.kind, NodeKind::Text(_)))
            {
                let slice = state.dom.get(start.slot).and_then(|n| match &n.kind {
                    NodeKind::Text(t) => {
                        let a = utf16_offset_to_byte(t, r.start_offset);
                        let b = utf16_offset_to_byte(t, r.end_offset).max(a);
                        Some((t[a..b].to_owned(), a, b))
                    }
                    _ => None,
                });
                if let Some((part, a, b)) = slice {
                    if !part.is_empty() {
                        let tslot = state.dom.alloc_slot(NodeKind::Text(part), Vec::new());
                        state.dom.append_child(frag, tslot);
                    }
                    if delete_source
                        && let Some(node) = state.dom.get_mut(start.slot)
                        && let NodeKind::Text(ref mut text) = node.kind
                    {
                        text.drain(a..b);
                    }
                }
            } else {
                let children: Vec<u32> = state
                    .dom
                    .get(start.slot)
                    .map(|n| {
                        let e = r.end_offset.min(n.children.len());
                        n.children[r.start_offset.min(e)..e].to_vec()
                    })
                    .unwrap_or_default();
                for child in children {
                    if delete_source {
                        state.dom.append_child(frag, child);
                    } else if let Some(cloned) = clone_slot_subtree(&mut state.dom, child, 0) {
                        state.dom.append_child(frag, cloned);
                    }
                }
            }
        }
        state.dom_mutated = true;
        let generation = state.dom.get(frag).map_or(0, |n| n.generation);
        ElementHandle {
            slot: frag,
            generation,
            doc_id,
        }
    })?;
    if delete_source {
        update_range(vm, this, |inner| {
            inner.end_container = inner.start_container.clone();
            inner.end_offset = inner.start_offset;
        })?;
    }
    Ok(JsValue::from_handle(make_element_object(frag_handle, vm)?))
}

pub(crate) fn range_clone_contents(
    vm: &mut Vm,
    this: JsValue,
    _args: &[JsValue],
) -> EcmaResult<JsValue> {
    range_extract_or_clone(vm, this, false)
}

pub(crate) fn range_extract_contents(
    vm: &mut Vm,
    this: JsValue,
    _args: &[JsValue],
) -> EcmaResult<JsValue> {
    range_extract_or_clone(vm, this, true)
}

pub(crate) fn range_delete_contents(
    vm: &mut Vm,
    this: JsValue,
    _args: &[JsValue],
) -> EcmaResult<JsValue> {
    let r = read_range(vm, this)?;
    if let (Some(start), Some(end)) = (&r.start_container, &r.end_container)
        && start == end
    {
        with_doc_dom(vm, start.doc_id, |state| {
            let is_text = state
                .dom
                .get(start.slot)
                .is_some_and(|n| matches!(n.kind, NodeKind::Text(_)));
            if is_text {
                if let Some(node) = state.dom.get_mut(start.slot)
                    && let NodeKind::Text(ref mut t) = node.kind
                {
                    let a = utf16_offset_to_byte(t, r.start_offset);
                    let b = utf16_offset_to_byte(t, r.end_offset).max(a);
                    t.drain(a..b);
                    state.dom_mutated = true;
                }
            } else {
                let to_remove: Vec<u32> = state
                    .dom
                    .get(start.slot)
                    .map(|n| {
                        let e = r.end_offset.min(n.children.len());
                        n.children[r.start_offset.min(e)..e].to_vec()
                    })
                    .unwrap_or_default();
                for child in to_remove {
                    state.dom.remove_subtree(child);
                    state.dom_mutated = true;
                }
            }
        })?;
    }
    update_range(vm, this, |inner| {
        inner.end_container = inner.start_container.clone();
        inner.end_offset = inner.start_offset;
    })?;
    Ok(js_undef())
}

pub(crate) fn range_insert_node(
    vm: &mut Vm,
    this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    let r = read_range(vm, this)?;
    let node = require_live_handle(vm, arg(args, 0))?;
    let Some(start) = r.start_container else {
        return Ok(js_undef());
    };
    if start.doc_id != node.doc_id {
        return Err(dom_exception(
            "HierarchyRequestError",
            "cross-document insertNode not supported",
        ));
    }
    with_doc_dom(vm, start.doc_id, |state| {
        let is_text = state
            .dom
            .get(start.slot)
            .is_some_and(|n| matches!(n.kind, NodeKind::Text(_)));
        if is_text {
            let split = state.dom.get_mut(start.slot).and_then(|n| {
                if n.parent == NO_NODE {
                    return None;
                }
                if let NodeKind::Text(ref mut t) = n.kind {
                    let tail = t.split_off(utf16_offset_to_byte(t, r.start_offset));
                    return Some((n.parent, tail));
                }
                None
            });
            if let Some((parent, tail)) = split {
                let tail_slot = state.dom.alloc_slot(NodeKind::Text(tail), Vec::new());
                let next_sib = state
                    .dom
                    .get(parent)
                    .and_then(|p| p.children.iter().position(|&c| c == start.slot))
                    .and_then(|i| state.dom.get(parent)?.children.get(i + 1).copied());
                if let Some(before) = next_sib {
                    state.dom.insert_before(parent, node.slot, before);
                    state.dom.insert_before(parent, tail_slot, before);
                } else {
                    append_node_or_fragment(&mut state.dom, parent, node.slot);
                    state.dom.append_child(parent, tail_slot);
                }
                state.dom_mutated = true;
            }
        } else {
            let before = state
                .dom
                .get(start.slot)
                .and_then(|n| n.children.get(r.start_offset).copied());
            if let Some(ref_slot) = before {
                if is_fragment_node(&state.dom, node.slot) {
                    let kids = state
                        .dom
                        .get(node.slot)
                        .map_or_else(Vec::new, |n| n.children.clone());
                    for k in kids {
                        state.dom.insert_before(start.slot, k, ref_slot);
                    }
                } else {
                    state.dom.insert_before(start.slot, node.slot, ref_slot);
                }
            } else {
                append_node_or_fragment(&mut state.dom, start.slot, node.slot);
            }
            state.dom_mutated = true;
        }
    })?;
    Ok(js_undef())
}

pub(crate) fn range_to_string(
    vm: &mut Vm,
    this: JsValue,
    _args: &[JsValue],
) -> EcmaResult<JsValue> {
    let r = read_range(vm, this)?;
    let (Some(start), Some(end)) = (r.start_container, r.end_container) else {
        return js_str(vm, "");
    };
    let text = with_doc_dom(vm, start.doc_id, |state| {
        if start == end {
            if let Some(NodeKind::Text(t)) = state.dom.get(start.slot).map(|n| &n.kind) {
                let a = utf16_offset_to_byte(t, r.start_offset);
                let b = utf16_offset_to_byte(t, r.end_offset).max(a);
                return t[a..b].to_owned();
            }
            let children: Vec<u32> = state
                .dom
                .get(start.slot)
                .map(|n| {
                    let e = r.end_offset.min(n.children.len());
                    n.children[r.start_offset.min(e)..e].to_vec()
                })
                .unwrap_or_default();
            return children
                .into_iter()
                .map(|c| state.dom.text_content(c))
                .collect::<String>();
        }
        common_ancestor(&state.dom, start.slot, end.slot)
            .map(|h| state.dom.text_content(h.slot))
            .unwrap_or_default()
    })?;
    js_str(vm, &text)
}
