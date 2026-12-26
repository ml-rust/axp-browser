//! DOM `Range` content mutation helpers (`cloneContents`, `extractContents`,
//! `deleteContents`, `insertNode`, `toString`).

use ecmar::{EcmaResult, Handle, JsValue, Vm};

use crate::dom::{NO_NODE, NodeKind, SlabDom};
use crate::js::dom_ranges::{
    adopt_node_into_doc, append_node_or_fragment, is_fragment_node, make_range_object, read_range,
    update_range, utf16_offset_to_byte,
};
use crate::js::ecmar_rt::{
    arg, arg_bool, define_readonly_prop, js_num, js_str, js_undef, throw_dom_exception,
};
use crate::js::element::{ElementHandle, make_element_object};
use crate::js::focus_forms::range_live::{
    SplitTextInfo, notify_ranges_insert, notify_ranges_remove, notify_ranges_split_text,
};
use crate::js::focus_forms::range_spec::{
    compare_boundary_points_opt, is_text_slot, resolve_node_handle, root_of_slot,
    to_unsigned_short_arg, validate_range_insert_node,
};
use crate::js::iframe::with_doc_dom;

const MAX_CLONE_DEPTH: usize = 128;
const MAX_RANGE_NODES: usize = 65_536;

fn next_node_in_tree(dom: &SlabDom, slot: u32) -> Option<u32> {
    if let Some(&first) = dom.get(slot)?.children.first() {
        return Some(first);
    }
    let mut cur = slot;
    for _ in 0..MAX_CLONE_DEPTH {
        let parent = dom.get(cur)?.parent;
        if parent == NO_NODE {
            return None;
        }
        let pnode = dom.get(parent)?;
        let pos = pnode.children.iter().position(|&c| c == cur)?;
        if let Some(&sib) = pnode.children.get(pos + 1) {
            return Some(sib);
        }
        cur = parent;
    }
    None
}

fn boundary_first_node(dom: &SlabDom, slot: u32, offset: usize) -> Option<u32> {
    let node = dom.get(slot)?;
    if matches!(
        node.kind,
        NodeKind::Text(_)
            | NodeKind::CDataSection(_)
            | NodeKind::Comment(_)
            | NodeKind::ProcessingInstruction { .. }
    ) {
        return Some(slot);
    }
    if let Some(&child) = node.children.get(offset) {
        return Some(child);
    }
    let mut cur = slot;
    for _ in 0..MAX_CLONE_DEPTH {
        let parent = dom.get(cur)?.parent;
        if parent == NO_NODE {
            return None;
        }
        let pnode = dom.get(parent)?;
        let pos = pnode.children.iter().position(|&c| c == cur)?;
        if let Some(&sib) = pnode.children.get(pos + 1) {
            return Some(sib);
        }
        cur = parent;
    }
    None
}

fn collect_range_text(
    dom: &SlabDom,
    start_slot: u32,
    start_off: usize,
    end_slot: u32,
    end_off: usize,
) -> String {
    let mut out = String::new();
    let end_is_text = dom.get(end_slot).is_some_and(|n| {
        matches!(
            n.kind,
            NodeKind::Text(_)
                | NodeKind::CDataSection(_)
                | NodeKind::Comment(_)
                | NodeKind::ProcessingInstruction { .. }
        )
    });
    let end_stop = if end_is_text {
        None
    } else {
        boundary_first_node(dom, end_slot, end_off)
    };
    let Some(mut cur) = boundary_first_node(dom, start_slot, start_off) else {
        return out;
    };
    for _ in 0..MAX_RANGE_NODES {
        if !end_is_text && end_stop == Some(cur) {
            break;
        }
        if let Some(NodeKind::Text(t) | NodeKind::CDataSection(t)) = dom.get(cur).map(|n| &n.kind) {
            let a = if cur == start_slot {
                utf16_offset_to_byte(t, start_off)
            } else {
                0
            };
            let b = if cur == end_slot {
                utf16_offset_to_byte(t, end_off)
            } else {
                t.len()
            };
            if a < b {
                out.push_str(&t[a..b]);
            }
        }
        if end_is_text && cur == end_slot {
            break;
        }
        let Some(next) = next_node_in_tree(dom, cur) else {
            break;
        };
        cur = next;
    }
    out
}

fn delete_range_between(
    dom: &mut SlabDom,
    start_slot: u32,
    start_off: usize,
    end_slot: u32,
    end_off: usize,
) -> bool {
    let end_is_text = dom.get(end_slot).is_some_and(|n| {
        matches!(
            n.kind,
            NodeKind::Text(_)
                | NodeKind::CDataSection(_)
                | NodeKind::Comment(_)
                | NodeKind::ProcessingInstruction { .. }
        )
    });
    let end_stop = if end_is_text {
        None
    } else {
        boundary_first_node(dom, end_slot, end_off)
    };
    let Some(mut cur) = boundary_first_node(dom, start_slot, start_off) else {
        return false;
    };
    let mut to_detach = Vec::new();
    let mut mutated = false;
    for _ in 0..MAX_RANGE_NODES {
        if !end_is_text && end_stop == Some(cur) {
            break;
        }
        let next = next_node_in_tree(dom, cur);
        if cur == start_slot
            && let Some(node) = dom.get_mut(cur)
            && let NodeKind::Text(ref mut t) | NodeKind::CDataSection(ref mut t) = node.kind
        {
            let a = utf16_offset_to_byte(t, start_off);
            t.truncate(a);
            mutated = true;
        } else if cur == end_slot
            && let Some(node) = dom.get_mut(cur)
            && let NodeKind::Text(ref mut t) | NodeKind::CDataSection(ref mut t) = node.kind
        {
            let b = utf16_offset_to_byte(t, end_off);
            t.drain(..b);
            mutated = true;
            break;
        } else if end_is_text && cur == end_slot {
            break;
        } else {
            to_detach.push(cur);
        }
        let Some(n) = next else {
            break;
        };
        cur = n;
    }
    for slot in to_detach {
        if dom.get(slot).is_some_and(|n| n.parent != NO_NODE) {
            dom.detach(slot);
            mutated = true;
        }
    }
    mutated
}

fn clone_slot_subtree(dom: &mut SlabDom, slot: u32, depth: usize) -> Option<u32> {
    if depth > MAX_CLONE_DEPTH {
        return None;
    }
    let (kind, attrs, children) = {
        let n = dom.get(slot)?;
        let kind = match &n.kind {
            NodeKind::Element { tag } => NodeKind::Element { tag: tag.clone() },
            NodeKind::Text(t) => NodeKind::Text(t.clone()),
            NodeKind::CDataSection(t) => NodeKind::CDataSection(t.clone()),
            NodeKind::ProcessingInstruction { target, data } => NodeKind::ProcessingInstruction {
                target: target.clone(),
                data: data.clone(),
            },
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
    let (frag_handle, extracted_children, start_parent_connected) =
        with_doc_dom(vm, doc_id, |state| {
            let frag = state.dom.alloc_slot(
                NodeKind::Element {
                    tag: "#fragment".to_owned(),
                },
                Vec::new(),
            );
            let mut extracted = Vec::new();
            let mut connected = false;
            if let (Some(start), Some(end)) = (&r.start_container, &r.end_container)
                && start == end
            {
                connected = crate::js::dom_bridge::is_node_connected(&state.dom, start.slot);
                if state.dom.get(start.slot).is_some_and(|n| {
                    matches!(n.kind, NodeKind::Text(_) | NodeKind::CDataSection(_))
                }) {
                    let slice = state.dom.get(start.slot).and_then(|n| match &n.kind {
                        NodeKind::Text(t) | NodeKind::CDataSection(t) => {
                            let a = utf16_offset_to_byte(t, r.start_offset);
                            let b = utf16_offset_to_byte(t, r.end_offset).max(a);
                            let is_cdata = matches!(n.kind, NodeKind::CDataSection(_));
                            Some((t[a..b].to_owned(), a, b, is_cdata))
                        }
                        _ => None,
                    });
                    if let Some((part, a, b, is_cdata)) = slice {
                        if !part.is_empty() {
                            let kind = if is_cdata {
                                NodeKind::CDataSection(part)
                            } else {
                                NodeKind::Text(part)
                            };
                            let tslot = state.dom.alloc_slot(kind, Vec::new());
                            state.dom.append_child(frag, tslot);
                        }
                        if delete_source
                            && let Some(node) = state.dom.get_mut(start.slot)
                            && let NodeKind::Text(ref mut text)
                            | NodeKind::CDataSection(ref mut text) = node.kind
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
                            extracted.push(child);
                        } else if let Some(cloned) = clone_slot_subtree(&mut state.dom, child, 0) {
                            state.dom.append_child(frag, cloned);
                        }
                    }
                }
            }
            state.dom_mutated = true;
            let generation = state.dom.get(frag).map_or(0, |n| n.generation);
            (
                ElementHandle {
                    slot: frag,
                    generation,
                    doc_id,
                },
                extracted,
                connected,
            )
        })?;
    if delete_source {
        if !extracted_children.is_empty()
            && let Some(ref start) = r.start_container
        {
            crate::js::ecmar_rt::detach_subtrees_tree_group(
                vm,
                doc_id,
                start.slot,
                start_parent_connected,
                &extracted_children,
            );
        }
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
    if let (Some(start), Some(end)) = (&r.start_container, &r.end_container) {
        let (removed, parent_connected) = with_doc_dom(vm, start.doc_id, |state| {
            let connected = crate::js::dom_bridge::is_node_connected(&state.dom, start.slot);
            let mut removed = Vec::new();
            if start == end {
                let is_text = state.dom.get(start.slot).is_some_and(|n| {
                    matches!(n.kind, NodeKind::Text(_) | NodeKind::CDataSection(_))
                });
                if is_text {
                    if let Some(node) = state.dom.get_mut(start.slot)
                        && let NodeKind::Text(ref mut t) | NodeKind::CDataSection(ref mut t) =
                            node.kind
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
                        state.dom.detach(child);
                        removed.push(child);
                        state.dom_mutated = true;
                    }
                }
            } else if delete_range_between(
                &mut state.dom,
                start.slot,
                r.start_offset,
                end.slot,
                r.end_offset,
            ) {
                state.dom_mutated = true;
            }
            (removed, connected)
        })?;
        if !removed.is_empty() {
            crate::js::ecmar_rt::detach_subtrees_tree_group(
                vm,
                start.doc_id,
                start.slot,
                parent_connected,
                &removed,
            );
        }
    }
    update_range(vm, this, |inner| {
        inner.end_container = inner.start_container.clone();
        inner.end_offset = inner.start_offset;
    })?;
    Ok(js_undef())
}

struct RangeInsertNotify {
    split: Option<SplitTextInfo>,
    removed: Option<(u32, u32, usize)>,
    inserted_parent: u32,
    inserted_index: usize,
    inserted_count: usize,
    new_end: (ElementHandle, usize),
}

fn split_text_for_range_insert(
    dom: &mut SlabDom,
    doc_id: Option<u32>,
    start_slot: u32,
    start_off: usize,
) -> Option<SplitTextInfo> {
    let (parent, tail, is_cdata) = dom.get_mut(start_slot).and_then(|n| {
        let is_cdata = matches!(n.kind, NodeKind::CDataSection(_));
        if let NodeKind::Text(ref mut t) | NodeKind::CDataSection(ref mut t) = n.kind {
            let tail = t.split_off(utf16_offset_to_byte(t, start_off));
            return Some((n.parent, tail, is_cdata));
        }
        None
    })?;
    let tail_kind = if is_cdata {
        NodeKind::CDataSection(tail)
    } else {
        NodeKind::Text(tail)
    };
    let tail_slot = dom.alloc_slot(tail_kind, Vec::new());
    let tail_gen = dom.get(tail_slot).map_or(0, |n| n.generation);
    let idx = dom
        .get(parent)
        .and_then(|p| p.children.iter().position(|&c| c == start_slot))
        .unwrap_or(0);
    let next_sib = dom
        .get(parent)
        .and_then(|p| p.children.get(idx + 1).copied());
    if let Some(before) = next_sib {
        dom.insert_before(parent, tail_slot, before);
    } else {
        dom.append_child(parent, tail_slot);
    }
    Some(SplitTextInfo {
        doc_id,
        old_slot: start_slot,
        split_offset: start_off,
        new_handle: ElementHandle {
            slot: tail_slot,
            generation: tail_gen,
            doc_id,
        },
        parent_slot: parent,
        idx_after: idx + 1,
    })
}

fn insert_at_ref(
    dom: &mut SlabDom,
    parent_slot: u32,
    node_slot: u32,
    ref_node: Option<u32>,
) -> usize {
    if is_fragment_node(dom, node_slot) {
        let kids = dom
            .get(node_slot)
            .map_or_else(Vec::new, |n| n.children.clone());
        let count = kids.len();
        for k in kids {
            match ref_node {
                Some(rf) => {
                    dom.insert_before(parent_slot, k, rf);
                }
                None => {
                    dom.append_child(parent_slot, k);
                }
            }
        }
        return count;
    }
    match ref_node {
        Some(rf) => {
            dom.insert_before(parent_slot, node_slot, rf);
        }
        None => {
            append_node_or_fragment(dom, parent_slot, node_slot);
        }
    }
    1
}

fn execute_range_insert(
    dom: &mut SlabDom,
    doc_id: Option<u32>,
    start_slot: u32,
    start_off: usize,
    node_slot: u32,
) -> Result<RangeInsertNotify, &'static str> {
    let (parent_slot, mut ref_node, start_is_text) =
        validate_range_insert_node(dom, start_slot, start_off, node_slot)?;
    let split = if start_is_text {
        split_text_for_range_insert(dom, doc_id, start_slot, start_off).inspect(|info| {
            ref_node = Some(info.new_handle.slot);
        })
    } else {
        None
    };
    if ref_node == Some(node_slot) {
        ref_node = dom
            .get(node_slot)
            .and_then(|n| (n.next_sibling != NO_NODE).then_some(n.next_sibling));
    }
    let removed = dom.get(node_slot).and_then(|n| {
        if n.parent == NO_NODE {
            return None;
        }
        let p = n.parent;
        let idx = dom.get(p)?.children.iter().position(|&c| c == node_slot)?;
        Some((node_slot, p, idx))
    });
    if removed.is_some() {
        dom.detach(node_slot);
    }
    let inserted_index = match ref_node {
        Some(rf) => dom
            .get(parent_slot)
            .and_then(|p| p.children.iter().position(|&c| c == rf))
            .unwrap_or(0),
        None => dom.get(parent_slot).map_or(0, |p| p.children.len()),
    };
    let inserted_count = insert_at_ref(dom, parent_slot, node_slot, ref_node);
    let parent_gen = dom.get(parent_slot).map_or(0, |n| n.generation);
    let new_end = (
        ElementHandle {
            slot: parent_slot,
            generation: parent_gen,
            doc_id,
        },
        inserted_index.saturating_add(inserted_count),
    );
    Ok(RangeInsertNotify {
        split,
        removed,
        inserted_parent: parent_slot,
        inserted_index,
        inserted_count,
        new_end,
    })
}

pub(crate) fn range_insert_node(
    vm: &mut Vm,
    this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    let r = read_range(vm, this)?;
    let node_val = arg(args, 0);
    let node = resolve_node_handle(vm, node_val).ok_or_else(|| {
        throw_dom_exception(
            vm,
            "TypeError",
            "Range.insertNode: parameter is not of type 'Node'",
        )
    })?;
    let Some(start) = r.start_container else {
        return Ok(js_undef());
    };
    let doc_id = start.doc_id;
    let node_is_doc = with_doc_dom(vm, node.doc_id, |state| {
        state
            .dom
            .get(node.slot)
            .is_some_and(|n| matches!(n.kind, NodeKind::Document))
    })?;
    if node_is_doc {
        return Err(throw_dom_exception(
            vm,
            "HierarchyRequestError",
            "cannot insert a Document node",
        ));
    }
    let start_invalid = with_doc_dom(vm, doc_id, |state| {
        let Some(start_node) = state.dom.get(start.slot) else {
            return Some("startContainer is detached");
        };
        if matches!(
            start_node.kind,
            NodeKind::ProcessingInstruction { .. } | NodeKind::Comment(_)
        ) {
            return Some("cannot insert into a ProcessingInstruction or Comment node");
        }
        if is_text_slot(&state.dom, start.slot) && start_node.parent == NO_NODE {
            return Some("cannot insert into a parentless Text node");
        }
        None
    })?;
    if let Some(msg) = start_invalid {
        return Err(throw_dom_exception(vm, "HierarchyRequestError", msg));
    }
    let pre_err = if node.doc_id == doc_id {
        with_doc_dom(vm, doc_id, |state| {
            validate_range_insert_node(&state.dom, start.slot, r.start_offset, node.slot).err()
        })?
    } else {
        None
    };
    if let Some(msg) = pre_err {
        return Err(throw_dom_exception(vm, "HierarchyRequestError", msg));
    }
    let node = adopt_node_into_doc(vm, node_val, node, doc_id)?;
    let was_collapsed = r.end_container.as_ref() == Some(&start) && r.start_offset == r.end_offset;
    let outcome = with_doc_dom(vm, doc_id, |state| {
        let info = execute_range_insert(
            &mut state.dom,
            doc_id,
            start.slot,
            r.start_offset,
            node.slot,
        )?;
        state.dom_mutated = true;
        Ok(info)
    })?;
    let info = outcome.map_err(|msg| throw_dom_exception(vm, "HierarchyRequestError", msg))?;
    if let Some(split_info) = info.split {
        notify_ranges_split_text(vm, &split_info);
    }
    if let Some((rem_slot, rem_parent, rem_idx)) = info.removed {
        let _ = with_doc_dom(vm, doc_id, |state| {
            notify_ranges_remove(vm, &state.dom, doc_id, rem_slot, rem_parent, rem_idx);
        });
    }
    notify_ranges_insert(
        vm,
        doc_id,
        info.inserted_parent,
        info.inserted_index,
        info.inserted_count,
    );
    if was_collapsed {
        update_range(vm, this, |inner| {
            inner.end_container = Some(info.new_end.0);
            inner.end_offset = info.new_end.1;
        })?;
    }
    Ok(js_undef())
}

pub(crate) fn install_range_constants(vm: &mut Vm, target: Handle) -> EcmaResult<()> {
    for (k, v) in [
        ("START_TO_START", 0.0),
        ("START_TO_END", 1.0),
        ("END_TO_END", 2.0),
        ("END_TO_START", 3.0),
    ] {
        define_readonly_prop(vm, target, k, js_num(v))?;
    }
    Ok(())
}

pub(crate) fn range_compare_boundary_points(
    vm: &mut Vm,
    this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    let how = to_unsigned_short_arg(vm, args, 0);
    if how > 3 {
        return Err(throw_dom_exception(
            vm,
            "NotSupportedError",
            "invalid compareBoundaryPoints how value",
        ));
    }
    let this_r = read_range(vm, this)?;
    let src_r = read_range(vm, arg(args, 1))?;
    if this_r.doc_id != src_r.doc_id {
        return Err(throw_dom_exception(
            vm,
            "WrongDocumentError",
            "ranges are in different documents",
        ));
    }
    let (a, b) = match how {
        0 => (
            (this_r.start_container, this_r.start_offset),
            (src_r.start_container, src_r.start_offset),
        ),
        1 => (
            (this_r.end_container, this_r.end_offset),
            (src_r.start_container, src_r.start_offset),
        ),
        2 => (
            (this_r.end_container, this_r.end_offset),
            (src_r.end_container, src_r.end_offset),
        ),
        _ => (
            (this_r.start_container, this_r.start_offset),
            (src_r.end_container, src_r.end_offset),
        ),
    };
    let (Some(a_h), Some(b_h)) = (a.0, b.0) else {
        return Ok(js_num(0.0));
    };
    let ord = with_doc_dom(vm, a_h.doc_id, |state| {
        if root_of_slot(&state.dom, a_h.slot) != root_of_slot(&state.dom, b_h.slot) {
            return None;
        }
        compare_boundary_points_opt(&state.dom, a_h.slot, a.1, b_h.slot, b.1)
    })?;
    let Some(ord) = ord else {
        return Err(throw_dom_exception(
            vm,
            "WrongDocumentError",
            "ranges are in different trees",
        ));
    };
    Ok(js_num(f64::from(ord)))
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
            if let Some(NodeKind::Text(t) | NodeKind::CDataSection(t)) =
                state.dom.get(start.slot).map(|n| &n.kind)
            {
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
        collect_range_text(
            &state.dom,
            start.slot,
            r.start_offset,
            end.slot,
            r.end_offset,
        )
    })?;
    js_str(vm, &text)
}

pub(crate) fn range_collapse(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let to_start = arg_bool(vm, args, 0);
    update_range(vm, this, |r| {
        if to_start {
            r.end_container = r.start_container.clone();
            r.end_offset = r.start_offset;
        } else {
            r.start_container = r.end_container.clone();
            r.start_offset = r.end_offset;
        }
    })?;
    Ok(js_undef())
}

pub(crate) fn range_clone_range(
    vm: &mut Vm,
    this: JsValue,
    _args: &[JsValue],
) -> EcmaResult<JsValue> {
    let inner = read_range(vm, this)?;
    Ok(JsValue::from_handle(make_range_object(vm, inner)?))
}
