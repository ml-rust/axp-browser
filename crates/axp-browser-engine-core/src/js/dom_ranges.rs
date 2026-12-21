//! `DocumentFragment`, `Range`, `TreeWalker`, `Selection`, `XMLSerializer`, and `document.elementFromPoint`.

use std::any::Any;
use std::cell::RefCell;

use ecmar::{EcmaResult, Handle, HostData, JsValue, Vm};

use crate::dom::{NO_NODE, NodeKind, SlabDom};
use crate::js::dom_bridge::{cache_element_wrapper, evict_element_wrappers};
use crate::js::dom_constructors::{
    notify_custom_elements_connected, upgrade_custom_elements_in_subtree,
};
use crate::js::ecmar_rt::{
    alloc_array, alloc_object, arg, arg_bool, arg_f64, define_accessor, define_method,
    define_readonly_prop, get_this_data, install_host_data_object, js_bool, js_null, js_num,
    js_undef, range_error, type_error,
};
use crate::js::element::{
    ElementHandle, collect_subtree_handles, is_ancestor_or_too_deep, make_element_object,
    read_handle_from_value, require_live_handle,
};
pub(crate) use crate::js::focus_forms::document_create_tree_walker;
use crate::js::focus_forms::{
    range_clone_contents, range_delete_contents, range_extract_contents, range_insert_node,
    range_to_string,
};
use crate::js::iframe::{read_doc_id, with_doc_dom};
use crate::js::observer::record_child_list_mutation;

const MAX_ANCESTOR_HOPS: usize = 512;
const MAX_IMPORT_DEPTH: usize = 64;

struct ClonedNodeSnapshot {
    kind: NodeKind,
    attrs: Vec<(String, String)>,
    value: Option<String>,
    disabled: bool,
    children: Vec<ClonedNodeSnapshot>,
}

fn snapshot_node_subtree(
    dom: &SlabDom,
    slot: u32,
    deep: bool,
    depth: usize,
    remaining: &mut usize,
) -> Option<ClonedNodeSnapshot> {
    if depth > MAX_IMPORT_DEPTH || *remaining == 0 {
        return None;
    }
    let node = dom.get(slot)?;
    let kind = match &node.kind {
        NodeKind::Element { tag } => NodeKind::Element { tag: tag.clone() },
        NodeKind::Text(t) => NodeKind::Text(t.clone()),
        NodeKind::Comment(c) => NodeKind::Comment(c.clone()),
        NodeKind::Document | NodeKind::ShadowRoot(_) => return None,
    };
    *remaining = remaining.saturating_sub(1);
    let children = if deep {
        let mut out = Vec::with_capacity(node.children.len());
        for &child_slot in &node.children {
            if let Some(snap) =
                snapshot_node_subtree(dom, child_slot, true, depth.saturating_add(1), remaining)
            {
                out.push(snap);
            }
        }
        out
    } else {
        Vec::new()
    };
    Some(ClonedNodeSnapshot {
        kind,
        attrs: node.attrs.clone(),
        value: node.value.clone(),
        disabled: node.disabled,
        children,
    })
}

fn insert_snapshot_into_dom(dom: &mut SlabDom, snap: ClonedNodeSnapshot) -> u32 {
    let slot = dom.alloc_slot(snap.kind, snap.attrs);
    if let Some(node) = dom.get_mut(slot) {
        node.value = snap.value;
        node.disabled = snap.disabled;
    }
    for child in snap.children {
        let child_slot = insert_snapshot_into_dom(dom, child);
        dom.append_child(slot, child_slot);
    }
    slot
}

fn clone_node_across_docs(
    vm: &Vm,
    source: &ElementHandle,
    target_doc_id: Option<u32>,
    deep: bool,
) -> EcmaResult<Option<ElementHandle>> {
    let budget = with_doc_dom(vm, target_doc_id, |state| {
        state
            .limits
            .max_created_elements
            .saturating_sub(state.created_elements)
    })?;
    if budget == 0 {
        return Ok(None);
    }
    let mut remaining = budget;
    let snapshot = with_doc_dom(vm, source.doc_id, |state| {
        state.dom.get_checked(source.slot, source.generation)?;
        snapshot_node_subtree(&state.dom, source.slot, deep, 0, &mut remaining)
    })?;
    let Some(snap) = snapshot else {
        return Ok(None);
    };
    let created = budget.saturating_sub(remaining);
    let handle = with_doc_dom(vm, target_doc_id, |state| {
        let slot = insert_snapshot_into_dom(&mut state.dom, snap);
        state.created_elements = state.created_elements.saturating_add(created);
        state.dom_mutated = true;
        let generation = state.dom.get(slot).map_or(0, |n| n.generation);
        ElementHandle {
            slot,
            generation,
            doc_id: target_doc_id,
        }
    })?;
    Ok(Some(handle))
}

fn adopt_node_into_doc(
    vm: &mut Vm,
    child_val: JsValue,
    child: ElementHandle,
    target_doc_id: Option<u32>,
) -> EcmaResult<ElementHandle> {
    if child.doc_id == target_doc_id {
        return Ok(child);
    }
    let adopted = clone_node_across_docs(vm, &child, target_doc_id, true)?
        .ok_or_else(|| range_error("adoptNode failed or limit exceeded"))?;
    let removed_old = with_doc_dom(vm, child.doc_id, |state| {
        let nodes = collect_subtree_handles(&state.dom, child.slot);
        if state.dom.remove_subtree(child.slot) > 0 {
            state.dom_mutated = true;
        }
        nodes
    })?;
    evict_element_wrappers(vm, child.doc_id, &removed_old);
    if let Some(obj) = child_val.as_handle() {
        vm.set_host_data(obj, Box::new(adopted.clone()))?;
        cache_element_wrapper(vm, adopted.doc_id, adopted.slot, adopted.generation, obj)?;
    }
    Ok(adopted)
}

/// Native `document.importNode(node, deep)` cloning a node subtree into this document.
pub(crate) fn document_import_node(
    vm: &mut Vm,
    this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    let target_doc_id = read_doc_id(vm, this);
    let source = read_handle_from_value(vm, arg(args, 0))
        .ok_or_else(|| type_error("importNode requires a DOM node"))?;
    let deep = args.get(1).is_some_and(|v| vm.is_truthy(*v));
    let cloned = clone_node_across_docs(vm, &source, target_doc_id, deep)?
        .ok_or_else(|| range_error("importNode failed or limit exceeded"))?;
    upgrade_custom_elements_in_subtree(vm, cloned.clone())?;
    Ok(JsValue::from_handle(make_element_object(cloned, vm)?))
}

/// Return `true` when `slot` is a `DocumentFragment` node (`#fragment`).
#[must_use]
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

enum InsertHandles {
    Single(ElementHandle),
    Many(Vec<ElementHandle>),
}

impl InsertHandles {
    fn as_slice(&self) -> &[ElementHandle] {
        match self {
            Self::Single(h) => std::slice::from_ref(h),
            Self::Many(v) => v.as_slice(),
        }
    }
}

fn collect_insert_handles(
    dom: &SlabDom,
    parent_slot: u32,
    child: ElementHandle,
) -> Result<InsertHandles, &'static str> {
    if !is_fragment_node(dom, child.slot) {
        validate_child_insert(dom, parent_slot, child.slot)?;
        return Ok(InsertHandles::Single(child));
    }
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
    Ok(InsertHandles::Many(handles))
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
    vm: &mut Vm,
    this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    let parent = require_live_handle(vm, this)?;
    let child_val = arg(args, 0);
    let child = read_handle_from_value(vm, child_val)
        .ok_or_else(|| type_error("appendChild requires a DOM element"))?;
    let child = adopt_node_into_doc(vm, child_val, child, parent.doc_id)?;
    let outcome = with_doc_dom(vm, parent.doc_id, |state| {
        if state
            .dom
            .get_checked(child.slot, child.generation)
            .is_none()
        {
            return Err("appendChild target child is stale or removed");
        }
        let handles = collect_insert_handles(&state.dom, parent.slot, child)?;
        let slice = handles.as_slice();
        for h in slice {
            state.dom.append_child(parent.slot, h.slot);
        }
        if !slice.is_empty() {
            state.dom_mutated = true;
        }
        Ok(handles)
    })?;
    let moved = outcome.map_err(|msg| ecmar::EcmaError::Thrown(msg.to_owned()))?;
    if !moved.as_slice().is_empty() {
        notify_custom_elements_connected(vm, parent.clone(), moved.as_slice())?;
        if crate::js::observer::has_active_child_list_observer(vm) {
            record_child_list_mutation(vm, parent, moved.as_slice().to_vec(), Vec::new());
        }
    }
    Ok(child_val)
}

/// Fragment-aware `Node.prototype.insertBefore(newChild, refChild)` scoped to `parent.doc_id`.
pub(crate) fn element_insert_before_impl(
    vm: &mut Vm,
    this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    let parent = require_live_handle(vm, this)?;
    let new_child_val = arg(args, 0);
    let new_child = read_handle_from_value(vm, new_child_val)
        .ok_or_else(|| type_error("insertBefore requires a DOM node"))?;
    let ref_val = arg(args, 1);
    let ref_child = if ref_val.is_nullish() {
        None
    } else {
        Some(require_live_handle(vm, ref_val)?)
    };

    let new_child = adopt_node_into_doc(vm, new_child_val, new_child, parent.doc_id)?;
    let outcome = with_doc_dom(vm, parent.doc_id, |state| {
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
        let slice = handles.as_slice();
        let mutated = if let Some(before) = &ref_child {
            for h in slice {
                state.dom.insert_before(parent.slot, h.slot, before.slot);
            }
            !slice.is_empty() && !(slice.len() == 1 && slice[0].slot == before.slot)
        } else {
            for h in slice {
                state.dom.append_child(parent.slot, h.slot);
            }
            !slice.is_empty()
        };
        if mutated {
            state.dom_mutated = true;
        }
        Ok((mutated, handles))
    })?;
    let (mutated, moved) = outcome.map_err(|msg| ecmar::EcmaError::Thrown(msg.to_owned()))?;
    if mutated {
        notify_custom_elements_connected(vm, parent.clone(), moved.as_slice())?;
        if crate::js::observer::has_active_child_list_observer(vm) {
            record_child_list_mutation(vm, parent, moved.as_slice().to_vec(), Vec::new());
        }
    }
    Ok(new_child_val)
}

/// Native `document.createDocumentFragment()` returning an element-backed fragment handle.
pub(crate) fn document_create_document_fragment(
    vm: &mut Vm,
    this: JsValue,
    _args: &[JsValue],
) -> EcmaResult<JsValue> {
    let doc_id = read_doc_id(vm, this);
    let handle = with_doc_dom(vm, doc_id, |state| {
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
    Ok(JsValue::from_handle(make_element_object(handle, vm)?))
}

/// Allocate a `DOMRect`-shaped object with `x`, `y`, `left`, `top`, `right`, `bottom`, `width`, `height`.
pub(crate) fn build_dom_rect(vm: &mut Vm, x: f64, y: f64, w: f64, h: f64) -> EcmaResult<Handle> {
    let rect = alloc_object(vm)?;
    for (k, v) in [
        ("x", x),
        ("y", y),
        ("left", x),
        ("top", y),
        ("right", x + w),
        ("bottom", y + h),
        ("width", w),
        ("height", h),
    ] {
        define_readonly_prop(vm, rect, k, js_num(v))?;
    }
    Ok(rect)
}

/// Internal range boundary state shared between `Range` and `Selection`.
#[derive(Clone, Debug, Default)]
pub(crate) struct RangeInner {
    pub(crate) start_container: Option<ElementHandle>,
    pub(crate) start_offset: usize,
    pub(crate) end_container: Option<ElementHandle>,
    pub(crate) end_offset: usize,
    pub(crate) doc_id: Option<u32>,
}

struct RangeState(RefCell<RangeInner>);

impl HostData for RangeState {
    fn as_any(&self) -> &dyn Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }
}

fn node_max_offset(dom: &SlabDom, slot: u32) -> usize {
    match dom.get(slot).map(|n| &n.kind) {
        Some(NodeKind::Text(t) | NodeKind::Comment(t)) => t.encode_utf16().count(),
        Some(NodeKind::Element { .. } | NodeKind::Document | NodeKind::ShadowRoot(_)) => {
            dom.get(slot).map_or(0, |n| n.children.len())
        }
        None => 0,
    }
}

pub(crate) fn utf16_offset_to_byte(s: &str, utf16_idx: usize) -> usize {
    let mut units = 0usize;
    for (byte_idx, ch) in s.char_indices() {
        if units >= utf16_idx {
            return byte_idx;
        }
        units = units.saturating_add(ch.len_utf16());
    }
    s.len()
}

pub(crate) fn clamp_node_offset(vm: &Vm, handle: &ElementHandle, raw: usize) -> usize {
    with_doc_dom(vm, handle.doc_id, |state| {
        node_max_offset(&state.dom, handle.slot)
    })
    .map_or(0, |max| raw.min(max))
}

pub(crate) fn parse_offset_arg(vm: &Vm, args: &[JsValue], idx: usize) -> usize {
    let n = arg_f64(vm, args, idx).unwrap_or(0.0);
    if !n.is_finite() || n <= 0.0 {
        0
    } else {
        n as usize
    }
}

fn ancestor_chain(dom: &SlabDom, start: u32) -> Vec<u32> {
    let mut chain = Vec::new();
    let mut cur = start;
    for _ in 0..MAX_ANCESTOR_HOPS {
        if cur == NO_NODE {
            break;
        }
        chain.push(cur);
        cur = dom.get(cur).map_or(NO_NODE, |n| n.parent);
    }
    chain
}

pub(crate) fn common_ancestor(dom: &SlabDom, a: u32, b: u32) -> Option<ElementHandle> {
    let chain_a = ancestor_chain(dom, a);
    let mut cur = b;
    for _ in 0..MAX_ANCESTOR_HOPS {
        if cur == NO_NODE {
            break;
        }
        if chain_a.contains(&cur) {
            let slot = dom.get(cur)?;
            return Some(ElementHandle {
                slot: cur,
                generation: slot.generation,
                doc_id: None,
            });
        }
        cur = dom.get(cur).map_or(NO_NODE, |n| n.parent);
    }
    None
}

/// Allocate a JS `Range` object backed by `inner`.
pub(crate) fn make_range_object(vm: &mut Vm, inner: RangeInner) -> EcmaResult<Handle> {
    let obj = install_host_data_object(vm, vm.object_proto(), RangeState(RefCell::new(inner)))?;
    define_accessor(
        vm,
        obj,
        "collapsed",
        Some(Box::new(range_get_collapsed)),
        None,
    )?;
    define_accessor(
        vm,
        obj,
        "startContainer",
        Some(Box::new(range_get_start_container)),
        None,
    )?;
    define_accessor(
        vm,
        obj,
        "startOffset",
        Some(Box::new(range_get_start_offset)),
        None,
    )?;
    define_accessor(
        vm,
        obj,
        "endContainer",
        Some(Box::new(range_get_end_container)),
        None,
    )?;
    define_accessor(
        vm,
        obj,
        "endOffset",
        Some(Box::new(range_get_end_offset)),
        None,
    )?;
    define_accessor(
        vm,
        obj,
        "commonAncestorContainer",
        Some(Box::new(range_get_common_ancestor)),
        None,
    )?;
    define_method(vm, obj, "setStart", Box::new(range_set_start))?;
    define_method(vm, obj, "setEnd", Box::new(range_set_end))?;
    define_method(vm, obj, "selectNode", Box::new(range_select_node))?;
    define_method(
        vm,
        obj,
        "selectNodeContents",
        Box::new(range_select_node_contents),
    )?;
    define_method(vm, obj, "collapse", Box::new(range_collapse))?;
    define_method(vm, obj, "cloneContents", Box::new(range_clone_contents))?;
    define_method(vm, obj, "extractContents", Box::new(range_extract_contents))?;
    define_method(vm, obj, "deleteContents", Box::new(range_delete_contents))?;
    define_method(vm, obj, "insertNode", Box::new(range_insert_node))?;
    define_method(vm, obj, "cloneRange", Box::new(range_clone_range))?;
    define_method(
        vm,
        obj,
        "getBoundingClientRect",
        Box::new(range_get_client_rect),
    )?;
    define_method(vm, obj, "getClientRects", Box::new(range_get_client_rects))?;
    define_method(vm, obj, "toString", Box::new(range_to_string))?;
    Ok(obj)
}

pub(crate) fn read_range(vm: &Vm, this: JsValue) -> EcmaResult<RangeInner> {
    let state =
        get_this_data::<RangeState>(vm, this).ok_or_else(|| type_error("invalid Range handle"))?;
    Ok(state.0.borrow().clone())
}

pub(crate) fn update_range(
    vm: &Vm,
    this: JsValue,
    f: impl FnOnce(&mut RangeInner),
) -> EcmaResult<()> {
    let state =
        get_this_data::<RangeState>(vm, this).ok_or_else(|| type_error("invalid Range handle"))?;
    f(&mut state.0.borrow_mut());
    Ok(())
}

fn is_range_collapsed(r: &RangeInner) -> bool {
    match (&r.start_container, &r.end_container) {
        (None, None) => true,
        (Some(s), Some(e)) => s == e && r.start_offset == r.end_offset,
        _ => false,
    }
}

fn range_get_collapsed(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    Ok(js_bool(is_range_collapsed(&read_range(vm, this)?)))
}

fn range_get_start_container(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    match read_range(vm, this)?.start_container {
        Some(h) => Ok(JsValue::from_handle(make_element_object(h, vm)?)),
        None => Ok(js_null()),
    }
}

fn range_get_start_offset(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    Ok(js_num(read_range(vm, this)?.start_offset as f64))
}

fn range_get_end_container(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    match read_range(vm, this)?.end_container {
        Some(h) => Ok(JsValue::from_handle(make_element_object(h, vm)?)),
        None => Ok(js_null()),
    }
}

fn range_get_end_offset(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    Ok(js_num(read_range(vm, this)?.end_offset as f64))
}

fn range_get_common_ancestor(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let r = read_range(vm, this)?;
    let (Some(start), Some(end)) = (r.start_container, r.end_container) else {
        return Ok(js_null());
    };
    if start == end {
        return Ok(JsValue::from_handle(make_element_object(start, vm)?));
    }
    let found = with_doc_dom(vm, start.doc_id, |state| {
        common_ancestor(&state.dom, start.slot, end.slot).map(|mut h| {
            h.doc_id = start.doc_id;
            h
        })
    })?;
    match found {
        Some(h) => Ok(JsValue::from_handle(make_element_object(h, vm)?)),
        None => Ok(js_null()),
    }
}

fn range_set_start(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let node = require_live_handle(vm, arg(args, 0))?;
    let offset = clamp_node_offset(vm, &node, parse_offset_arg(vm, args, 1));
    update_range(vm, this, |r| {
        r.doc_id = node.doc_id;
        r.start_container = Some(node.clone());
        r.start_offset = offset;
        if r.end_container.is_none() {
            r.end_container = Some(node);
            r.end_offset = offset;
        }
    })?;
    Ok(js_undef())
}

fn range_set_end(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let node = require_live_handle(vm, arg(args, 0))?;
    let offset = clamp_node_offset(vm, &node, parse_offset_arg(vm, args, 1));
    update_range(vm, this, |r| {
        r.doc_id = node.doc_id;
        r.end_container = Some(node.clone());
        r.end_offset = offset;
        if r.start_container.is_none() {
            r.start_container = Some(node);
            r.start_offset = offset;
        }
    })?;
    Ok(js_undef())
}

fn range_select_node(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let node = require_live_handle(vm, arg(args, 0))?;
    let bounds = with_doc_dom(vm, node.doc_id, |state| {
        let slot = state.dom.get_checked(node.slot, node.generation)?;
        if slot.parent != NO_NODE
            && let Some(parent) = state.dom.get(slot.parent)
            && let Some(idx) = parent.children.iter().position(|&c| c == node.slot)
        {
            let ph = ElementHandle {
                slot: parent.slot_index,
                generation: parent.generation,
                doc_id: node.doc_id,
            };
            return Some((ph, idx, idx.saturating_add(1)));
        }
        let len = node_max_offset(&state.dom, node.slot);
        Some((node.clone(), 0, len))
    })?;
    if let Some((container, start_off, end_off)) = bounds {
        update_range(vm, this, |r| {
            r.doc_id = node.doc_id;
            r.start_container = Some(container.clone());
            r.start_offset = start_off;
            r.end_container = Some(container);
            r.end_offset = end_off;
        })?;
    }
    Ok(js_undef())
}

fn range_select_node_contents(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let node = require_live_handle(vm, arg(args, 0))?;
    let len = with_doc_dom(vm, node.doc_id, |state| {
        node_max_offset(&state.dom, node.slot)
    })?;
    update_range(vm, this, |r| {
        r.doc_id = node.doc_id;
        r.start_container = Some(node.clone());
        r.start_offset = 0;
        r.end_container = Some(node);
        r.end_offset = len;
    })?;
    Ok(js_undef())
}

fn range_collapse(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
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

fn range_clone_range(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let inner = read_range(vm, this)?;
    Ok(JsValue::from_handle(make_range_object(vm, inner)?))
}

fn range_get_client_rect(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let collapsed = read_range(vm, this).is_ok_and(|r| is_range_collapsed(&r));
    let rect = if collapsed {
        build_dom_rect(vm, 0.0, 0.0, 0.0, 0.0)?
    } else {
        build_dom_rect(vm, 0.0, 0.0, 100.0, 16.0)?
    };
    Ok(JsValue::from_handle(rect))
}

fn range_get_client_rects(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let rect = range_get_client_rect(vm, this, args)?;
    Ok(JsValue::from_handle(alloc_array(vm, vec![rect])?))
}

/// Native `document.createRange()` returning a Range backed by live DOM state.
pub(crate) fn document_create_range(
    vm: &mut Vm,
    this: JsValue,
    _args: &[JsValue],
) -> EcmaResult<JsValue> {
    let doc_id = read_doc_id(vm, this);
    let inner = RangeInner {
        doc_id,
        ..RangeInner::default()
    };
    Ok(JsValue::from_handle(make_range_object(vm, inner)?))
}

/// Native `document.elementFromPoint(x, y)`.
pub(crate) fn document_element_from_point(
    vm: &mut Vm,
    this: JsValue,
    _args: &[JsValue],
) -> EcmaResult<JsValue> {
    let doc_id = read_doc_id(vm, this);
    let found = with_doc_dom(vm, doc_id, |state| {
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
    match found {
        Some(h) => Ok(JsValue::from_handle(make_element_object(h, vm)?)),
        None => Ok(js_null()),
    }
}
