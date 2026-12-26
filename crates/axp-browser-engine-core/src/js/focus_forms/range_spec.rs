//! Complete DOM Standard §5.4–§5.5 `Range`, `AbstractRange`, and `StaticRange` operations.

use std::cmp::Ordering;

use ecmar::{EcmaResult, JsValue, Vm};

use crate::dom::{NO_NODE, NodeKind, SlabDom};
use crate::js::dom_ranges::{is_fragment_node, read_range, update_range};
use crate::js::ecmar_rt::{
    arg, get_prop, js_bool, js_num, js_undef, throw_dom_exception, type_error,
};
use crate::js::element::{ElementHandle, read_handle_from_value};
use crate::js::focus_forms::range_ops::{range_extract_contents, range_insert_node};
use crate::js::iframe::{document_element_handle, with_doc_dom};

const MAX_ANCESTOR_HOPS: usize = 512;

/// Return `true` when `slot` represents a `DocumentType` node (`#doctype`).
#[must_use]
pub(crate) fn is_doctype_slot(dom: &SlabDom, slot: u32) -> bool {
    dom.get(slot)
        .and_then(|n| n.tag())
        .is_some_and(|t| t == "#doctype")
}

/// Return `true` when `slot` is a `Text` or `CDATASection` node.
#[must_use]
pub(crate) fn is_text_slot(dom: &SlabDom, slot: u32) -> bool {
    dom.get(slot)
        .is_some_and(|n| matches!(n.kind, NodeKind::Text(_) | NodeKind::CDataSection(_)))
}

/// Compute DOM Standard `nodeLength(node)`: UTF-16 code units for `CharacterData`,
/// `0` for `DocumentType`, and child count for all other nodes.
#[must_use]
pub(crate) fn node_length(dom: &SlabDom, slot: u32) -> usize {
    let Some(node) = dom.get(slot) else {
        return 0;
    };
    match &node.kind {
        NodeKind::Text(t)
        | NodeKind::CDataSection(t)
        | NodeKind::Comment(t)
        | NodeKind::ProcessingInstruction { data: t, .. } => t.encode_utf16().count(),
        NodeKind::Element { tag } if tag == "#doctype" => 0,
        NodeKind::Element { .. } | NodeKind::Document | NodeKind::ShadowRoot(_) => {
            node.children.len()
        }
    }
}

/// Convert a JS argument using WebIDL `unsigned short` (`ToUint16`).
#[must_use]
pub(crate) fn to_unsigned_short_arg(vm: &Vm, args: &[JsValue], idx: usize) -> u16 {
    let Some(val) = args.get(idx).copied() else {
        return 0;
    };
    let n = vm.to_number(val);
    if !n.is_finite() || n == 0.0 {
        return 0;
    }
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let u = n.trunc().rem_euclid(65_536.0) as u16;
    u
}

/// Convert a JS argument using WebIDL `unsigned long` (`ToUint32`).
#[must_use]
pub(crate) fn to_unsigned_long_arg(vm: &Vm, args: &[JsValue], idx: usize) -> usize {
    let Some(val) = args.get(idx).copied() else {
        return 0;
    };
    let n = vm.to_number(val);
    if !n.is_finite() || n == 0.0 {
        return 0;
    }
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let u = n.trunc().rem_euclid(4_294_967_296.0) as u32;
    u as usize
}

/// Resolve any JS `Node` (`Element`, `Text`, `Comment`, `CDATASection`, `PI`, `DocumentFragment`,
/// `DocumentType`, or `Document`) to an [`ElementHandle`].
pub(crate) fn resolve_node_handle(vm: &Vm, val: JsValue) -> Option<ElementHandle> {
    read_handle_from_value(vm, val).or_else(|| document_element_handle(vm, val))
}

fn is_doctype_js_value(vm: &mut Vm, val: JsValue) -> bool {
    let Some(h) = val.as_handle() else {
        return false;
    };
    get_prop(vm, h, "nodeType").is_ok_and(|nt| vm.to_number(nt) == 10.0)
}

fn require_non_doctype_node_handle(
    vm: &mut Vm,
    val: JsValue,
    api: &str,
) -> EcmaResult<ElementHandle> {
    if is_doctype_js_value(vm, val) {
        return Err(throw_dom_exception(
            vm,
            "InvalidNodeTypeError",
            &format!("{api}: DocumentType node is not allowed as a boundary container"),
        ));
    }
    require_node_handle(vm, val, api)
}

pub(super) fn require_node_handle(
    vm: &mut Vm,
    val: JsValue,
    api: &str,
) -> EcmaResult<ElementHandle> {
    resolve_node_handle(vm, val)
        .ok_or_else(|| type_error(&format!("{api}: parameter is not of type 'Node'")))
}

/// Walk parent links to the root slot of `start`.
#[must_use]
pub(crate) fn root_of_slot(dom: &SlabDom, start: u32) -> u32 {
    let mut cur = start;
    for _ in 0..MAX_ANCESTOR_HOPS {
        let Some(node) = dom.get(cur) else {
            break;
        };
        if node.parent == NO_NODE {
            break;
        }
        cur = node.parent;
    }
    cur
}

/// Build the root-to-node chain of slot indices (inclusive).
#[must_use]
pub(crate) fn ancestor_chain(dom: &SlabDom, start: u32) -> Vec<u32> {
    let mut chain = Vec::new();
    let mut cur = start;
    for _ in 0..MAX_ANCESTOR_HOPS {
        chain.push(cur);
        let Some(node) = dom.get(cur) else {
            break;
        };
        if node.parent == NO_NODE {
            break;
        }
        cur = node.parent;
    }
    chain.reverse();
    chain
}

/// Return `true` if `a` and `b` share the same document and root node.
pub(crate) fn handles_same_root(vm: &Vm, a: &ElementHandle, b: &ElementHandle) -> bool {
    if a.doc_id != b.doc_id {
        return false;
    }
    with_doc_dom(vm, a.doc_id, |state| {
        root_of_slot(&state.dom, a.slot) == root_of_slot(&state.dom, b.slot)
    })
    .unwrap_or(false)
}

/// Compare two boundary points in the same `SlabDom`: `-1`, `0`, or `1`.
/// Returns `None` if they have different roots.
#[must_use]
pub(crate) fn compare_boundary_points_opt(
    dom: &SlabDom,
    a_slot: u32,
    a_off: usize,
    b_slot: u32,
    b_off: usize,
) -> Option<i8> {
    if a_slot == b_slot {
        return Some(match a_off.cmp(&b_off) {
            Ordering::Less => -1,
            Ordering::Equal => 0,
            Ordering::Greater => 1,
        });
    }
    let a_chain = ancestor_chain(dom, a_slot);
    let b_chain = ancestor_chain(dom, b_slot);
    if a_chain.first() != b_chain.first() {
        return None;
    }
    let min_len = a_chain.len().min(b_chain.len());
    let mut diverge = min_len;
    for i in 0..min_len {
        if a_chain[i] != b_chain[i] {
            diverge = i;
            break;
        }
    }
    if diverge == a_chain.len() {
        let idx = dom
            .get(a_slot)
            .and_then(|n| n.children.iter().position(|&c| c == b_chain[diverge]))?;
        return Some(if a_off <= idx { -1 } else { 1 });
    }
    if diverge == b_chain.len() {
        let idx = dom
            .get(b_slot)
            .and_then(|n| n.children.iter().position(|&c| c == a_chain[diverge]))?;
        return Some(if b_off <= idx { 1 } else { -1 });
    }
    let parent = dom.get(a_chain[diverge - 1])?;
    let pos_a = parent
        .children
        .iter()
        .position(|&c| c == a_chain[diverge])?;
    let pos_b = parent
        .children
        .iter()
        .position(|&c| c == b_chain[diverge])?;
    Some(match pos_a.cmp(&pos_b) {
        Ordering::Less => -1,
        Ordering::Equal => 0,
        Ordering::Greater => 1,
    })
}

/// Compare two handles and offsets across docs; returns `None` if different roots.
pub(crate) fn compare_points(
    vm: &Vm,
    a: &ElementHandle,
    a_off: usize,
    b: &ElementHandle,
    b_off: usize,
) -> Option<i8> {
    if a.doc_id != b.doc_id {
        return None;
    }
    with_doc_dom(vm, a.doc_id, |state| {
        compare_boundary_points_opt(&state.dom, a.slot, a_off, b.slot, b_off)
    })
    .ok()
    .flatten()
}

fn validate_boundary_node_offset(
    vm: &mut Vm,
    node: &ElementHandle,
    offset: usize,
    api: &str,
) -> EcmaResult<()> {
    let check = with_doc_dom(vm, node.doc_id, |state| {
        if is_doctype_slot(&state.dom, node.slot) {
            return Err("InvalidNodeTypeError");
        }
        let len = node_length(&state.dom, node.slot);
        if offset > len {
            return Err("IndexSizeError");
        }
        Ok(())
    })?;
    match check {
        Ok(()) => Ok(()),
        Err("InvalidNodeTypeError") => Err(throw_dom_exception(
            vm,
            "InvalidNodeTypeError",
            &format!("{api}: DocumentType node is not allowed as a boundary container"),
        )),
        Err(_) => Err(throw_dom_exception(
            vm,
            "IndexSizeError",
            &format!("{api}: offset {offset} is greater than node length"),
        )),
    }
}

/// Spec-compliant `Range.prototype.setStart(node, offset)`.
pub(crate) fn range_set_start_spec(
    vm: &mut Vm,
    this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    let node = require_non_doctype_node_handle(vm, arg(args, 0), "Range.setStart")?;
    let offset = to_unsigned_long_arg(vm, args, 1);
    validate_boundary_node_offset(vm, &node, offset, "Range.setStart")?;
    let cur = read_range(vm, this)?;
    let collapse_end = match &cur.end_container {
        None => true,
        Some(end) => !matches!(
            compare_points(vm, &node, offset, end, cur.end_offset),
            Some(-1 | 0)
        ),
    };
    let reg_doc = node.doc_id;
    let reg_slot = node.slot;
    update_range(vm, this, |r| {
        r.doc_id = node.doc_id;
        r.start_container = Some(node.clone());
        r.start_offset = offset;
        if collapse_end {
            r.end_container = Some(node);
            r.end_offset = offset;
        }
    })?;
    if let Some(range_h) = this.as_handle() {
        crate::js::ecmar_rt::register_detached_helper_if_detached(vm, reg_doc, reg_slot, range_h);
    }
    Ok(js_undef())
}

/// Spec-compliant `Range.prototype.setEnd(node, offset)`.
pub(crate) fn range_set_end_spec(
    vm: &mut Vm,
    this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    let node = require_non_doctype_node_handle(vm, arg(args, 0), "Range.setEnd")?;
    let offset = to_unsigned_long_arg(vm, args, 1);
    validate_boundary_node_offset(vm, &node, offset, "Range.setEnd")?;
    let cur = read_range(vm, this)?;
    let collapse_start = match &cur.start_container {
        None => true,
        Some(start) => !matches!(
            compare_points(vm, start, cur.start_offset, &node, offset),
            Some(-1 | 0)
        ),
    };
    let reg_doc = node.doc_id;
    let reg_slot = node.slot;
    update_range(vm, this, |r| {
        r.doc_id = node.doc_id;
        r.end_container = Some(node.clone());
        r.end_offset = offset;
        if collapse_start {
            r.start_container = Some(node);
            r.start_offset = offset;
        }
    })?;
    if let Some(range_h) = this.as_handle() {
        crate::js::ecmar_rt::register_detached_helper_if_detached(vm, reg_doc, reg_slot, range_h);
    }
    Ok(js_undef())
}

fn parent_and_index(
    vm: &mut Vm,
    node: &ElementHandle,
    api: &str,
) -> EcmaResult<(ElementHandle, usize)> {
    let found = with_doc_dom(vm, node.doc_id, |state| {
        let slot = state.dom.get_checked(node.slot, node.generation)?;
        if slot.parent == NO_NODE {
            return None;
        }
        let parent = state.dom.get(slot.parent)?;
        let idx = parent.children.iter().position(|&c| c == node.slot)?;
        Some((
            ElementHandle {
                slot: parent.slot_index,
                generation: parent.generation,
                doc_id: node.doc_id,
            },
            idx,
        ))
    })?;
    found.ok_or_else(|| {
        throw_dom_exception(
            vm,
            "InvalidNodeTypeError",
            &format!("{api}: node has no parent"),
        )
    })
}

fn set_boundary_relative(
    vm: &mut Vm,
    this: JsValue,
    args: &[JsValue],
    is_start: bool,
    after: bool,
    api: &str,
) -> EcmaResult<JsValue> {
    let node = require_node_handle(vm, arg(args, 0), api)?;
    let (parent, idx) = parent_and_index(vm, &node, api)?;
    let offset = if after { idx.saturating_add(1) } else { idx };
    let cur = read_range(vm, this)?;
    let reg_doc = parent.doc_id;
    let reg_slot = parent.slot;
    if is_start {
        let collapse_end = match &cur.end_container {
            None => true,
            Some(end) => !matches!(
                compare_points(vm, &parent, offset, end, cur.end_offset),
                Some(-1 | 0)
            ),
        };
        update_range(vm, this, |r| {
            r.doc_id = parent.doc_id;
            r.start_container = Some(parent.clone());
            r.start_offset = offset;
            if collapse_end {
                r.end_container = Some(parent);
                r.end_offset = offset;
            }
        })?;
    } else {
        let collapse_start = match &cur.start_container {
            None => true,
            Some(start) => !matches!(
                compare_points(vm, start, cur.start_offset, &parent, offset),
                Some(-1 | 0)
            ),
        };
        update_range(vm, this, |r| {
            r.doc_id = parent.doc_id;
            r.end_container = Some(parent.clone());
            r.end_offset = offset;
            if collapse_start {
                r.start_container = Some(parent);
                r.start_offset = offset;
            }
        })?;
    }
    if let Some(range_h) = this.as_handle() {
        crate::js::ecmar_rt::register_detached_helper_if_detached(vm, reg_doc, reg_slot, range_h);
    }
    Ok(js_undef())
}

pub(crate) fn range_set_start_before(
    vm: &mut Vm,
    this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    set_boundary_relative(vm, this, args, true, false, "Range.setStartBefore")
}
pub(crate) fn range_set_start_after(
    vm: &mut Vm,
    this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    set_boundary_relative(vm, this, args, true, true, "Range.setStartAfter")
}
pub(crate) fn range_set_end_before(
    vm: &mut Vm,
    this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    set_boundary_relative(vm, this, args, false, false, "Range.setEndBefore")
}
pub(crate) fn range_set_end_after(
    vm: &mut Vm,
    this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    set_boundary_relative(vm, this, args, false, true, "Range.setEndAfter")
}

/// Spec-compliant `Range.prototype.selectNode(node)`.
pub(crate) fn range_select_node_spec(
    vm: &mut Vm,
    this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    let node = require_node_handle(vm, arg(args, 0), "Range.selectNode")?;
    let (parent, idx) = parent_and_index(vm, &node, "Range.selectNode")?;
    let reg_doc = parent.doc_id;
    let reg_slot = parent.slot;
    update_range(vm, this, |r| {
        r.doc_id = parent.doc_id;
        r.start_container = Some(parent.clone());
        r.start_offset = idx;
        r.end_container = Some(parent);
        r.end_offset = idx.saturating_add(1);
    })?;
    if let Some(range_h) = this.as_handle() {
        crate::js::ecmar_rt::register_detached_helper_if_detached(vm, reg_doc, reg_slot, range_h);
    }
    Ok(js_undef())
}

/// Spec-compliant `Range.prototype.selectNodeContents(node)`.
pub(crate) fn range_select_node_contents_spec(
    vm: &mut Vm,
    this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    let node = require_non_doctype_node_handle(vm, arg(args, 0), "Range.selectNodeContents")?;
    let len = with_doc_dom(vm, node.doc_id, |state| {
        if is_doctype_slot(&state.dom, node.slot) {
            return Err("InvalidNodeTypeError");
        }
        Ok(node_length(&state.dom, node.slot))
    })?
    .map_err(|_| {
        throw_dom_exception(
            vm,
            "InvalidNodeTypeError",
            "Range.selectNodeContents: DocumentType node is not allowed",
        )
    })?;
    let reg_doc = node.doc_id;
    let reg_slot = node.slot;
    update_range(vm, this, |r| {
        r.doc_id = node.doc_id;
        r.start_container = Some(node.clone());
        r.start_offset = 0;
        r.end_container = Some(node);
        r.end_offset = len;
    })?;
    if let Some(range_h) = this.as_handle() {
        crate::js::ecmar_rt::register_detached_helper_if_detached(vm, reg_doc, reg_slot, range_h);
    }
    Ok(js_undef())
}

/// DOM Standard `Range.prototype.detach()` (no-op).
pub(crate) fn range_detach(_vm: &mut Vm, _this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    Ok(js_undef())
}

/// DOM Standard `Range.prototype.comparePoint(node, offset)`.
pub(crate) fn range_compare_point(
    vm: &mut Vm,
    this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    let node = require_node_handle(vm, arg(args, 0), "Range.comparePoint")?;
    let offset = to_unsigned_long_arg(vm, args, 1);
    let r = read_range(vm, this)?;
    let (Some(start), Some(end)) = (&r.start_container, &r.end_container) else {
        return Err(throw_dom_exception(
            vm,
            "WrongDocumentError",
            "Range.comparePoint: range has no container",
        ));
    };
    if !handles_same_root(vm, &node, start) {
        return Err(throw_dom_exception(
            vm,
            "WrongDocumentError",
            "Range.comparePoint: node is in a different tree",
        ));
    }
    validate_boundary_node_offset(vm, &node, offset, "Range.comparePoint")?;
    if compare_points(vm, &node, offset, start, r.start_offset) == Some(-1) {
        return Ok(js_num(-1.0));
    }
    if compare_points(vm, &node, offset, end, r.end_offset) == Some(1) {
        return Ok(js_num(1.0));
    }
    Ok(js_num(0.0))
}

/// DOM Standard `Range.prototype.isPointInRange(node, offset)`.
pub(crate) fn range_is_point_in_range(
    vm: &mut Vm,
    this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    let node = require_node_handle(vm, arg(args, 0), "Range.isPointInRange")?;
    let offset = to_unsigned_long_arg(vm, args, 1);
    let r = read_range(vm, this)?;
    let (Some(start), Some(end)) = (&r.start_container, &r.end_container) else {
        return Ok(js_bool(false));
    };
    if !handles_same_root(vm, &node, start) {
        return Ok(js_bool(false));
    }
    validate_boundary_node_offset(vm, &node, offset, "Range.isPointInRange")?;
    let ge_start = !matches!(
        compare_points(vm, &node, offset, start, r.start_offset),
        Some(-1)
    );
    let le_end = !matches!(
        compare_points(vm, &node, offset, end, r.end_offset),
        Some(1)
    );
    Ok(js_bool(ge_start && le_end))
}

/// DOM Standard `Range.prototype.intersectsNode(node)`.
pub(crate) fn range_intersects_node(
    vm: &mut Vm,
    this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    let node = require_node_handle(vm, arg(args, 0), "Range.intersectsNode")?;
    let r = read_range(vm, this)?;
    let (Some(start), Some(end)) = (&r.start_container, &r.end_container) else {
        return Ok(js_bool(false));
    };
    if !handles_same_root(vm, &node, start) {
        return Ok(js_bool(false));
    }
    let parent_idx = with_doc_dom(vm, node.doc_id, |state| {
        let slot = state.dom.get_checked(node.slot, node.generation)?;
        if slot.parent == NO_NODE {
            return None;
        }
        let parent = state.dom.get(slot.parent)?;
        let idx = parent.children.iter().position(|&c| c == node.slot)?;
        Some((
            ElementHandle {
                slot: parent.slot_index,
                generation: parent.generation,
                doc_id: node.doc_id,
            },
            idx,
        ))
    })?;
    let Some((parent, idx)) = parent_idx else {
        return Ok(js_bool(true));
    };
    let start_before_end = compare_points(vm, &parent, idx, end, r.end_offset) == Some(-1);
    let end_after_start =
        compare_points(vm, &parent, idx.saturating_add(1), start, r.start_offset) == Some(1);
    Ok(js_bool(start_before_end && end_after_start))
}

/// DOM Standard `Range.prototype.surroundContents(newParent)`.
pub(crate) fn range_surround_contents(
    vm: &mut Vm,
    this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    let new_parent_val = arg(args, 0);
    let new_parent = require_node_handle(vm, new_parent_val, "Range.surroundContents")?;
    let r = read_range(vm, this)?;
    let (Some(start), Some(end)) = (&r.start_container, &r.end_container) else {
        return Err(throw_dom_exception(
            vm,
            "InvalidStateError",
            "Range.surroundContents: range has no container",
        ));
    };
    if !handles_same_root(vm, start, end) {
        return Err(throw_dom_exception(
            vm,
            "InvalidStateError",
            "Range.surroundContents: range boundaries are in different trees",
        ));
    }
    let invalid_partial = with_doc_dom(vm, start.doc_id, |state| {
        let s_chain = ancestor_chain(&state.dom, start.slot);
        let e_chain = ancestor_chain(&state.dom, end.slot);
        let partially_selected = s_chain
            .iter()
            .filter(|id| !e_chain.contains(id))
            .chain(e_chain.iter().filter(|id| !s_chain.contains(id)));
        for &slot in partially_selected {
            if !is_text_slot(&state.dom, slot) {
                return true;
            }
        }
        false
    })?;
    if invalid_partial {
        return Err(throw_dom_exception(
            vm,
            "InvalidStateError",
            "Range.surroundContents: range partially selects a non-Text node",
        ));
    }
    let bad_parent = with_doc_dom(vm, new_parent.doc_id, |state| {
        is_doctype_slot(&state.dom, new_parent.slot)
            || is_fragment_node(&state.dom, new_parent.slot)
            || state
                .dom
                .get(new_parent.slot)
                .is_some_and(|n| matches!(n.kind, NodeKind::Document))
    })?;
    if bad_parent {
        return Err(throw_dom_exception(
            vm,
            "InvalidNodeTypeError",
            "Range.surroundContents: newParent cannot be a Document, DocumentType, or DocumentFragment",
        ));
    }
    let frag = range_extract_contents(vm, this, &[])?;
    with_doc_dom(vm, new_parent.doc_id, |state| {
        let children = state
            .dom
            .get(new_parent.slot)
            .map_or_else(Vec::new, |n| n.children.clone());
        let had_children = !children.is_empty();
        for c in children {
            state.dom.detach(c);
        }
        if had_children {
            state.dom_mutated = true;
        }
    })?;
    range_insert_node(vm, this, &[new_parent_val])?;
    let inserted_parent = resolve_node_handle(vm, new_parent_val).unwrap_or(new_parent);
    let parent_is_char_data = with_doc_dom(vm, inserted_parent.doc_id, |state| {
        state.dom.get(inserted_parent.slot).is_some_and(|n| {
            matches!(
                n.kind,
                NodeKind::Text(_)
                    | NodeKind::CDataSection(_)
                    | NodeKind::Comment(_)
                    | NodeKind::ProcessingInstruction { .. }
            )
        })
    })?;
    if parent_is_char_data {
        return Err(throw_dom_exception(
            vm,
            "HierarchyRequestError",
            "Range.surroundContents: cannot append contents to a CharacterData node",
        ));
    }
    crate::js::dom_ranges::element_append_child_impl(vm, new_parent_val, &[frag])?;
    range_select_node_spec(vm, this, &[new_parent_val])
}

fn validate_doc_insert_child(dom: &SlabDom, parent_slot: u32, node_slot: u32) -> bool {
    let doc_has_elem = |exclude: Option<u32>| {
        dom.get(parent_slot).is_some_and(|p| {
            p.children.iter().any(|&c| {
                exclude != Some(c)
                    && dom
                        .get(c)
                        .is_some_and(|cn| matches!(cn.kind, NodeKind::Element { .. }))
                    && !is_doctype_slot(dom, c)
            })
        })
    };
    let is_elem = |s: u32| {
        dom.get(s)
            .is_some_and(|n| matches!(n.kind, NodeKind::Element { .. }))
            && !is_doctype_slot(dom, s)
    };
    if is_fragment_node(dom, node_slot) {
        let kids = dom
            .get(node_slot)
            .map_or(&[][..], |n| n.children.as_slice());
        let elem_count = kids.iter().filter(|&&k| is_elem(k)).count();
        return !kids.iter().any(|&k| is_text_slot(dom, k))
            && elem_count <= 1
            && !(elem_count == 1 && doc_has_elem(None));
    }
    !is_text_slot(dom, node_slot) && !(is_elem(node_slot) && doc_has_elem(Some(node_slot)))
}

pub(super) fn validate_range_insert_node(
    dom: &SlabDom,
    start_slot: u32,
    start_off: usize,
    node_slot: u32,
) -> Result<(u32, Option<u32>, bool), &'static str> {
    let Some(start_node) = dom.get(start_slot) else {
        return Err("startContainer is detached");
    };
    if matches!(
        start_node.kind,
        NodeKind::ProcessingInstruction { .. } | NodeKind::Comment(_)
    ) {
        return Err("cannot insert into a ProcessingInstruction or Comment node");
    }
    let start_is_text = is_text_slot(dom, start_slot);
    if start_is_text && start_node.parent == NO_NODE {
        return Err("cannot insert into a parentless Text node");
    }
    if crate::js::focus_forms::range_live::is_inclusive_descendant(dom, start_slot, node_slot) {
        return Err("cannot insert an ancestor of startContainer");
    }
    if dom
        .get(node_slot)
        .is_some_and(|n| matches!(n.kind, NodeKind::Document))
    {
        return Err("cannot insert a Document node");
    }
    let ref_node = if start_is_text {
        Some(start_slot)
    } else {
        start_node.children.get(start_off).copied()
    };
    let parent_slot = ref_node.map_or(start_slot, |rf| {
        dom.get(rf).map_or(start_slot, |n| n.parent)
    });
    let parent_is_doc = dom
        .get(parent_slot)
        .is_some_and(|p| matches!(p.kind, NodeKind::Document));
    if !parent_is_doc && is_doctype_slot(dom, node_slot) {
        return Err("cannot insert a DocumentType node into a non-Document node");
    }
    if parent_is_doc && !validate_doc_insert_child(dom, parent_slot, node_slot) {
        return Err("invalid child for Document node");
    }
    Ok((parent_slot, ref_node, start_is_text))
}

#[cfg(test)]
mod tests {
    use crate::dom::parse_html_chunked;
    use crate::js::{FetchCacheMap, FrameJsRealm, JsLimits};

    #[test]
    fn range_insert_node_rejects_doctype_into_element_and_preserves_foreign_node() {
        let mut dom = parse_html_chunked(
            "<!doctype html><html><body><p id='p'>hello</p><div id='out'></div></body></html>",
        );
        let mut realm = FrameJsRealm::new(1);
        let cache = FetchCacheMap::default();
        let script = r#"
            const p = document.getElementById("p");
            const r = document.createRange();
            r.setStart(p, 0);
            r.setEnd(p, 0);
            let err1 = "";
            try {
                r.insertNode(document.doctype);
            } catch (e) {
                err1 = e.name + ":" + (e instanceof DOMException);
            }
            const foreign = document.implementation.createHTMLDocument("f");
            const fp = foreign.createElement("p");
            foreign.body.appendChild(fp);
            r.setStart(p.firstChild, 0);
            r.setEnd(p.firstChild, 0);
            let err2 = "";
            try {
                r.insertNode(p);
            } catch (e) {
                err2 = e.name + ":" + (e instanceof DOMException);
            }
            document.getElementById("out").textContent = err1 + "|" + err2;
        "#;
        realm
            .eval_script(&mut dom, script, JsLimits::default(), None, None, &cache)
            .expect("eval range insertNode test");
        let out = dom
            .iter_slots()
            .find(|n| n.attr("id") == Some("out"))
            .expect("out element");
        assert_eq!(
            dom.text_content(out.slot_index),
            "HierarchyRequestError:true|HierarchyRequestError:true"
        );
    }

    #[test]
    fn range_surround_contents_throws_dom_exceptions_for_invalid_cases() {
        let mut dom = parse_html_chunked(
            "<!doctype html><html><body><p id='a'>one</p><p id='b'>two</p><div id='out'></div></body></html>",
        );
        let mut realm = FrameJsRealm::new(1);
        let cache = FetchCacheMap::default();
        let script = r#"
            const a = document.getElementById("a");
            const b = document.getElementById("b");
            const results = [];
            const capture = (fn) => {
                try {
                    fn();
                    return "none";
                } catch (e) {
                    return e.name + ":" + (e instanceof DOMException);
                }
            };
            const r1 = document.createRange();
            r1.setStart(a.firstChild, 1);
            r1.setEnd(b.firstChild, 1);
            results.push(capture(() => r1.surroundContents(document.createElement("span"))));

            const r2 = document.createRange();
            r2.setStart(a, 0);
            r2.setEnd(a, 1);
            results.push(capture(() => r2.surroundContents(document.createDocumentFragment())));

            const r3 = document.createRange();
            r3.setStart(a, 0);
            r3.setEnd(a, 1);
            results.push(capture(() => r3.surroundContents(document.createComment("c"))));

            const r4 = document.createRange();
            r4.setStart(a, 0);
            r4.setEnd(a, 1);
            results.push(capture(() => r4.surroundContents(document.createTextNode("t"))));

            document.getElementById("out").textContent = results.join("|");
        "#;
        realm
            .eval_script(&mut dom, script, JsLimits::default(), None, None, &cache)
            .expect("eval range surroundContents test");
        let out = dom
            .iter_slots()
            .find(|n| n.attr("id") == Some("out"))
            .expect("out element");
        assert_eq!(
            dom.text_content(out.slot_index),
            "InvalidStateError:true|InvalidNodeTypeError:true|HierarchyRequestError:true|HierarchyRequestError:true"
        );
    }
}
