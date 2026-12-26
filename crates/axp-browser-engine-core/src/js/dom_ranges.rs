//! `DocumentFragment`, `Range`, `TreeWalker`, `Selection`, `XMLSerializer`, and `document.elementFromPoint`.

use std::{any::Any, cell::RefCell, rc::Rc};

use ecmar::{EcmaResult, Handle, HostData, JsValue, Vm};

use crate::dom::{NO_NODE, NodeKind, SlabDom};
use crate::js::dom_bridge::sync_inserted_wrapper_lifetimes;
use crate::js::dom_bridge::{cache_element_wrapper, evict_element_wrappers};
use crate::js::dom_constructors::{
    notify_custom_elements_connected, upgrade_custom_elements_in_subtree,
};
use crate::js::dom_extras::validate_document_child_insert;
use crate::js::dom_insert_helpers::{
    build_merge_ctx, clone_node_across_docs, compute_insert_tree_meta, finish_dom_append,
    inspect_insert_handles, notify_removed_ranges,
};
use crate::js::ecmar_rt::{
    StatelessMethodFn, alloc_array, alloc_object_with_proto, arg, arg_f64,
    define_stateless_accessor, define_stateless_method, get_this_data, get_vm_data,
    install_host_data_object, js_null, pin_internal_gc_root, range_error, set_vm_data,
    throw_dom_exception, type_error,
};
use crate::js::element::{
    ElementHandle, collect_subtree_handles, is_ancestor_or_too_deep, make_element_object,
    read_handle_from_value, require_live_handle,
};
pub(crate) use crate::js::focus_forms::document_create_tree_walker;
use crate::js::focus_forms::{
    install_range_constants, notify_ranges_insert, range_clone_contents, range_clone_range,
    range_collapse, range_compare_boundary_points, range_compare_point, range_delete_contents,
    range_detach, range_extract_contents, range_insert_node, range_intersects_node,
    range_is_point_in_range, range_select_node_contents_spec, range_select_node_spec,
    range_set_end_after, range_set_end_before, range_set_end_spec, range_set_start_after,
    range_set_start_before, range_set_start_spec, range_surround_contents, range_to_string,
    register_live_range,
};
use crate::js::iframe::{read_doc_id, with_doc_dom};
use crate::js::observer::record_child_list_mutation;

const MAX_ANCESTOR_HOPS: usize = 512;

pub(crate) fn adopt_node_into_doc(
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
        let target = crate::js::element::unwrap_proxy_target(vm, obj);
        vm.set_host_data(
            target,
            Box::new(crate::js::element::ElementWrapperData::new(adopted.clone())),
        )?;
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
) -> Result<(), (&'static str, &'static str)> {
    let Some(node) = dom.get(child_slot) else {
        return Err(("NotFoundError", "target child is stale or removed"));
    };
    if parent_slot == dom.document_slot() {
        validate_document_child_insert(dom, parent_slot, child_slot)?;
    }
    let (h, err) = (
        "HierarchyRequestError",
        match &node.kind {
            NodeKind::ShadowRoot(_) => "cannot insert a ShadowRoot as a child",
            _ if parent_slot == child_slot => "cannot insert a node into itself",
            _ if child_slot == dom.document_slot() => "cannot insert the document node",
            _ if !node.children.is_empty()
                && is_ancestor_or_too_deep(dom, child_slot, parent_slot) =>
            {
                "cyclic DOM insertion rejected"
            }
            _ => return Ok(()),
        },
    );
    Err((h, err))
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
) -> Result<InsertHandles, (&'static str, &'static str)> {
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
    let child = crate::js::focus_forms::resolve_node_handle(vm, child_val)
        .ok_or_else(|| type_error("appendChild requires a DOM node"))?;
    let child = adopt_node_into_doc(vm, child_val, child, parent.doc_id)?;
    let outcome = with_doc_dom(vm, parent.doc_id, |state| {
        if state
            .dom
            .get_checked(child.slot, child.generation)
            .is_none()
        {
            return Err((
                "NotFoundError",
                "appendChild target child is stale or removed",
            ));
        }
        let handles = collect_insert_handles(&state.dom, parent.slot, child)?;
        let slice = handles.as_slice();
        let (base_idx, parent_has_shadow) = state
            .dom
            .get(parent.slot)
            .map_or((0, false), |n| (n.children.len(), n.shadow_root.is_some()));
        let (is_single_leaf, any_script, removed_list) = inspect_insert_handles(&state.dom, slice);
        for h in slice {
            state.dom.append_child(parent.slot, h.slot);
        }
        state.dom_mutated |= !slice.is_empty();
        let (parent_connected, parent_detached_root, parent_only_has_moved) =
            compute_insert_tree_meta(vm, &state.dom, &parent, slice.len());
        Ok((
            handles,
            removed_list,
            base_idx,
            any_script,
            parent_has_shadow,
            parent_connected,
            is_single_leaf,
            parent_detached_root,
            parent_only_has_moved,
        ))
    })?;
    let (
        moved,
        removed_list,
        base_idx,
        any_script,
        parent_has_shadow,
        parent_connected,
        is_single_leaf,
        parent_detached_root,
        parent_only_has_moved,
    ) = outcome.map_err(|(name, msg)| throw_dom_exception(vm, name, msg))?;
    let merge_ctx = build_merge_ctx(
        &parent,
        this,
        child_val,
        matches!(&moved, InsertHandles::Single(_)),
        parent_detached_root,
        parent_only_has_moved,
    );
    finish_dom_append(
        vm,
        parent,
        moved.as_slice(),
        removed_list,
        base_idx,
        any_script,
        parent_has_shadow,
        parent_connected,
        is_single_leaf,
        merge_ctx,
    )?;
    Ok(child_val)
}

struct InsertBeforeOutcome {
    mutated: bool,
    handles: InsertHandles,
    removed_list: Vec<(u32, u32, usize)>,
    insert_idx: usize,
    connected: bool,
    single_leaf: bool,
    root: Option<(u32, u32)>,
    only_moved: bool,
}

fn insert_before_in_dom(
    vm: &Vm,
    state: &mut crate::js::dom_bridge::DomBridgeState,
    parent: &ElementHandle,
    new_child: ElementHandle,
    ref_child: Option<&ElementHandle>,
) -> Result<InsertBeforeOutcome, (&'static str, &'static str)> {
    if let Some(before) = ref_child {
        let is_child = before.doc_id == parent.doc_id
            && state
                .dom
                .get_checked(parent.slot, parent.generation)
                .is_some()
            && state
                .dom
                .get(before.slot)
                .is_some_and(|n| n.parent == parent.slot);
        if !is_child {
            return Err(("NotFoundError", "refChild is not a child of this node"));
        }
    }
    if state
        .dom
        .get_checked(new_child.slot, new_child.generation)
        .is_none()
    {
        return Err((
            "NotFoundError",
            "insertBefore target child is stale or removed",
        ));
    }
    let handles = collect_insert_handles(&state.dom, parent.slot, new_child)?;
    let slice = handles.as_slice();
    let (is_single_leaf, _any_script, removed_list) = inspect_insert_handles(&state.dom, slice);
    let insert_idx = if let Some(before) = ref_child {
        state
            .dom
            .get(parent.slot)
            .and_then(|p| p.children.iter().position(|&c| c == before.slot))
            .unwrap_or(0)
    } else {
        state.dom.get(parent.slot).map_or(0, |p| p.children.len())
    };
    let mutated = if let Some(before) = ref_child {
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
    let (connected, root, only_moved) =
        compute_insert_tree_meta(vm, &state.dom, parent, slice.len());
    Ok(InsertBeforeOutcome {
        mutated,
        handles,
        removed_list,
        insert_idx,
        connected,
        single_leaf: is_single_leaf,
        root,
        only_moved,
    })
}

/// Fragment-aware `Node.prototype.insertBefore(newChild, refChild)` scoped to `parent.doc_id`.
pub(crate) fn element_insert_before_impl(
    vm: &mut Vm,
    this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    let parent = require_live_handle(vm, this)?;
    let new_child_val = arg(args, 0);
    let new_child = crate::js::focus_forms::resolve_node_handle(vm, new_child_val)
        .ok_or_else(|| type_error("insertBefore requires a DOM node"))?;
    let ref_val = arg(args, 1);
    let ref_child = if ref_val.is_nullish() {
        None
    } else {
        Some(
            crate::js::focus_forms::resolve_node_handle(vm, ref_val)
                .ok_or_else(|| type_error("insertBefore refChild requires a DOM node"))?,
        )
    };
    let new_child = adopt_node_into_doc(vm, new_child_val, new_child, parent.doc_id)?;
    let outcome = with_doc_dom(vm, parent.doc_id, |state| {
        insert_before_in_dom(vm, state, &parent, new_child, ref_child.as_ref())
    })?
    .map_err(|(name, msg)| throw_dom_exception(vm, name, msg))?;
    if outcome.mutated {
        let single_node = matches!(&outcome.handles, InsertHandles::Single(_));
        let merge_ctx = build_merge_ctx(
            &parent,
            this,
            new_child_val,
            single_node,
            outcome.root,
            outcome.only_moved,
        );
        let moved = outcome.handles.as_slice();
        sync_inserted_wrapper_lifetimes(
            vm,
            &parent,
            moved,
            outcome.connected,
            outcome.single_leaf,
            merge_ctx,
        );
        notify_insert_before(vm, parent, moved, outcome.removed_list, outcome.insert_idx)?;
    }
    Ok(new_child_val)
}

fn notify_insert_before(
    vm: &mut Vm,
    parent: ElementHandle,
    moved: &[ElementHandle],
    removed_list: Vec<(u32, u32, usize)>,
    insert_idx: usize,
) -> EcmaResult<()> {
    notify_removed_ranges(vm, &parent, removed_list);
    notify_ranges_insert(vm, parent.doc_id, parent.slot, insert_idx, moved.len());
    notify_custom_elements_connected(vm, parent.clone(), moved)?;
    if crate::js::observer::has_active_child_list_observer(vm) {
        record_child_list_mutation(vm, parent, moved.to_vec(), Vec::new());
    }
    Ok(())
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

/// Allocate a `DOMRect`-shaped object inheriting from `DOMRect.prototype`.
pub(crate) fn build_dom_rect(vm: &mut Vm, x: f64, y: f64, w: f64, h: f64) -> EcmaResult<Handle> {
    crate::js::dom_extras::build_dom_rect_obj(vm, x, y, w, h)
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

/// Shared live `Range` boundary state and GC-traced wrapper handles.
pub(crate) struct LiveRangeState {
    pub(crate) inner: RefCell<RangeInner>,
    pub(crate) start_wrapper: RefCell<Option<Handle>>,
    pub(crate) end_wrapper: RefCell<Option<Handle>>,
}

struct RangeState(Rc<LiveRangeState>);

impl HostData for RangeState {
    fn as_any(&self) -> &dyn Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }

    fn trace(&self, visitor: &mut dyn FnMut(JsValue)) {
        if let Ok(h) = self.0.start_wrapper.try_borrow()
            && let Some(handle) = *h
        {
            visitor(JsValue::from_handle(handle));
        }
        if let Ok(h) = self.0.end_wrapper.try_borrow()
            && let Some(handle) = *h
        {
            visitor(JsValue::from_handle(handle));
        }
    }
}

pub(crate) fn cached_wrapper_for_opt(vm: &Vm, opt: &Option<ElementHandle>) -> Option<Handle> {
    let h = opt.as_ref()?;
    crate::js::ecmar_rt::get_cached_wrapper(vm, (h.doc_id, h.slot, h.generation))
}

fn node_max_offset(dom: &SlabDom, slot: u32) -> usize {
    match dom.get(slot).map(|n| &n.kind) {
        Some(
            NodeKind::Text(t)
            | NodeKind::CDataSection(t)
            | NodeKind::Comment(t)
            | NodeKind::ProcessingInstruction { data: t, .. },
        ) => t.encode_utf16().count(),
        Some(NodeKind::Element { .. } | NodeKind::Document | NodeKind::ShadowRoot(_)) => {
            dom.get(slot).map_or(0, |n| n.children.len())
        }
        None => 0,
    }
}

pub(crate) fn utf16_offset_to_byte(s: &str, utf16_idx: usize) -> usize {
    crate::dom::utf16_to_utf8_offset(s, utf16_idx).unwrap_or(s.len())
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

fn node_depth(dom: &SlabDom, start: u32) -> usize {
    let mut depth = 0usize;
    let mut cur = start;
    for _ in 0..MAX_ANCESTOR_HOPS {
        let Some(node) = dom.get(cur) else {
            break;
        };
        if node.parent == NO_NODE {
            break;
        }
        cur = node.parent;
        depth = depth.saturating_add(1);
    }
    depth
}

pub(crate) fn common_ancestor(dom: &SlabDom, a: u32, b: u32) -> Option<ElementHandle> {
    let (mut cur_a, mut cur_b) = (a, b);
    let (mut depth_a, mut depth_b) = (node_depth(dom, a), node_depth(dom, b));
    while depth_a > depth_b {
        cur_a = dom.get(cur_a)?.parent;
        depth_a -= 1;
    }
    while depth_b > depth_a {
        cur_b = dom.get(cur_b)?.parent;
        depth_b -= 1;
    }
    for _ in 0..MAX_ANCESTOR_HOPS {
        if cur_a == NO_NODE || cur_b == NO_NODE {
            return None;
        }
        if cur_a == cur_b {
            let slot = dom.get(cur_a)?;
            return Some(ElementHandle {
                slot: cur_a,
                generation: slot.generation,
                doc_id: None,
            });
        }
        cur_a = dom.get(cur_a)?.parent;
        cur_b = dom.get(cur_b)?.parent;
    }
    None
}

#[derive(Clone, Copy)]
struct RangeProto(Handle);

/// Install `Range.prototype` accessors, methods, and constants onto `proto` and cache it.
pub(crate) fn install_range_proto(vm: &mut Vm, proto: Handle) -> EcmaResult<()> {
    pin_internal_gc_root(vm, proto);
    set_vm_data(vm, RangeProto(proto));
    define_stateless_accessor(
        vm,
        proto,
        "commonAncestorContainer",
        Some(range_get_common_ancestor),
        None,
    )?;
    let methods: &[(&str, StatelessMethodFn)] = &[
        ("setStart", range_set_start_spec),
        ("setEnd", range_set_end_spec),
        ("setStartBefore", range_set_start_before),
        ("setStartAfter", range_set_start_after),
        ("setEndBefore", range_set_end_before),
        ("setEndAfter", range_set_end_after),
        ("selectNode", range_select_node_spec),
        ("selectNodeContents", range_select_node_contents_spec),
        ("collapse", range_collapse),
        ("detach", range_detach),
        ("cloneContents", range_clone_contents),
        ("extractContents", range_extract_contents),
        ("deleteContents", range_delete_contents),
        ("insertNode", range_insert_node),
        ("surroundContents", range_surround_contents),
        ("cloneRange", range_clone_range),
        ("compareBoundaryPoints", range_compare_boundary_points),
        ("comparePoint", range_compare_point),
        ("isPointInRange", range_is_point_in_range),
        ("intersectsNode", range_intersects_node),
        ("getBoundingClientRect", range_get_client_rect),
        ("getClientRects", range_get_client_rects),
        (
            "createContextualFragment",
            crate::js::dom_html_insert::range_create_contextual_fragment,
        ),
        ("toString", range_to_string),
    ];
    for &(name, method) in methods {
        define_stateless_method(vm, proto, name, method)?;
    }
    install_range_constants(vm, proto)?;
    Ok(())
}

fn ensure_range_proto(vm: &mut Vm) -> EcmaResult<Handle> {
    if let Some(proto) = get_vm_data::<RangeProto>(vm) {
        return Ok(proto.0);
    }
    let proto = alloc_object_with_proto(vm, vm.object_proto())?;
    install_range_proto(vm, proto)?;
    Ok(proto)
}

/// Allocate a JS `Range` object backed by `inner`.
pub(crate) fn make_range_object(vm: &mut Vm, inner: RangeInner) -> EcmaResult<Handle> {
    let proto = ensure_range_proto(vm)?;
    let start_wrapper = cached_wrapper_for_opt(vm, &inner.start_container);
    let end_wrapper = cached_wrapper_for_opt(vm, &inner.end_container);
    let rc = Rc::new(LiveRangeState {
        inner: RefCell::new(inner),
        start_wrapper: RefCell::new(start_wrapper),
        end_wrapper: RefCell::new(end_wrapper),
    });
    register_live_range(vm, &rc);
    install_host_data_object(vm, Some(proto), RangeState(rc))
}

pub(crate) fn read_range(vm: &Vm, this: JsValue) -> EcmaResult<RangeInner> {
    let state =
        get_this_data::<RangeState>(vm, this).ok_or_else(|| type_error("invalid Range handle"))?;
    Ok(state.0.inner.borrow().clone())
}

pub(crate) fn update_range(
    vm: &mut Vm,
    this: JsValue,
    f: impl FnOnce(&mut RangeInner),
) -> EcmaResult<()> {
    let (start_opt, end_opt) = {
        let state = get_this_data::<RangeState>(vm, this)
            .ok_or_else(|| type_error("invalid Range handle"))?;
        let mut inner = state.0.inner.borrow_mut();
        f(&mut inner);
        (inner.start_container.clone(), inner.end_container.clone())
    };
    let start_wrapper = cached_wrapper_for_opt(vm, &start_opt);
    let end_wrapper = cached_wrapper_for_opt(vm, &end_opt);
    let state = crate::js::ecmar_rt::get_this_data_mut::<RangeState>(vm, this)
        .ok_or_else(|| type_error("invalid Range handle"))?;
    *state.0.start_wrapper.borrow_mut() = start_wrapper;
    *state.0.end_wrapper.borrow_mut() = end_wrapper;
    Ok(())
}

fn is_range_collapsed(r: &RangeInner) -> bool {
    match (&r.start_container, &r.end_container) {
        (None, None) => true,
        (Some(s), Some(e)) => s == e && r.start_offset == r.end_offset,
        _ => false,
    }
}

/// Convert an [`ElementHandle`] to JS, returning the live `document` object for document slots.
pub(crate) fn node_handle_to_js(vm: &mut Vm, h: ElementHandle) -> EcmaResult<JsValue> {
    let is_doc = with_doc_dom(vm, h.doc_id, |s| h.slot == s.dom.document_slot()).unwrap_or(false);
    if is_doc {
        if h.doc_id.is_none()
            && let Some(doc) = vm.get_global("document")
        {
            return Ok(doc);
        }
        if let Some(doc_id) = h.doc_id {
            let frame_gen = crate::js::dom_bridge::with_bridge(vm, |s| {
                s.child_frames.get(&doc_id).map(|c| c.generation)
            })
            .ok()
            .flatten()
            .unwrap_or(0);
            if let Ok(doc) = crate::js::iframe::get_or_create_child_document(vm, doc_id, frame_gen)
            {
                return Ok(JsValue::from_handle(doc));
            }
        }
    }
    Ok(JsValue::from_handle(make_element_object(h, vm)?))
}

fn range_get_common_ancestor(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let r = read_range(vm, this)?;
    let (Some(start), Some(end)) = (r.start_container, r.end_container) else {
        return Ok(js_null());
    };
    if start == end {
        return node_handle_to_js(vm, start);
    }
    let found = with_doc_dom(vm, start.doc_id, |state| {
        common_ancestor(&state.dom, start.slot, end.slot).map(|mut h| {
            h.doc_id = start.doc_id;
            h
        })
    })?;
    found.map_or_else(|| Ok(js_null()), |h| node_handle_to_js(vm, h))
}

fn range_get_client_rect(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let (w, h) = if read_range(vm, this).is_ok_and(|r| is_range_collapsed(&r)) {
        (0.0, 0.0)
    } else {
        (100.0, 16.0)
    };
    Ok(JsValue::from_handle(build_dom_rect(vm, 0.0, 0.0, w, h)?))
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
    let doc_handle = with_doc_dom(vm, doc_id, |s| {
        let slot = s.dom.document_slot();
        let generation = s.dom.get(slot).map_or(0, |n| n.generation);
        ElementHandle {
            slot,
            generation,
            doc_id,
        }
    })?;
    let inner = RangeInner {
        start_container: Some(doc_handle.clone()),
        start_offset: 0,
        end_container: Some(doc_handle),
        end_offset: 0,
        doc_id,
    };
    Ok(JsValue::from_handle(make_range_object(vm, inner)?))
}

#[cfg(test)]
mod tests {
    use crate::dom::parse_html_chunked;
    use crate::js::{FetchCacheMap, FrameJsRealm, JsLimits};

    fn eval_out(html: &str, script: &str) -> String {
        let mut dom = parse_html_chunked(html);
        let mut realm = FrameJsRealm::new(1);
        let cache = FetchCacheMap::default();
        realm
            .eval_script(
                &mut dom,
                script,
                JsLimits::default(),
                Some("https://example.test/"),
                None,
                &cache,
            )
            .expect("eval range/position script");
        let out_slot = dom
            .iter_slots()
            .find(|s| s.attr("id") == Some("out"))
            .expect("out div");
        dom.text_content(out_slot.slot_index)
    }

    #[test]
    fn compare_document_position_constants_documents_and_disconnected_antisymmetry() {
        let got = eval_out(
            r#"<!doctype html><html><body><div id="a"><span id="b">hi</span></div><p id="c"></p><div id="out"></div></body></html>"#,
            r#"
            var consts = Node.DOCUMENT_POSITION_DISCONNECTED === 1 &&
                Node.DOCUMENT_POSITION_PRECEDING === 2 &&
                Node.DOCUMENT_POSITION_FOLLOWING === 4 &&
                Node.DOCUMENT_POSITION_CONTAINS === 8 &&
                Node.DOCUMENT_POSITION_CONTAINED_BY === 16 &&
                Node.DOCUMENT_POSITION_IMPLEMENTATION_SPECIFIC === 32 &&
                Node.prototype.DOCUMENT_POSITION_IMPLEMENTATION_SPECIFIC === 32;
            var a = document.getElementById("a");
            var b = document.getElementById("b");
            var c = document.getElementById("c");
            var det = document.createElement("div");
            var subDoc = document.implementation.createHTMLDocument("Sub");
            var dt = document.implementation.createDocumentType("html", "", "");
            var p1 = a.compareDocumentPosition(det);
            var p2 = det.compareDocumentPosition(a);
            var discOk = (p1 & 33) === 33 && (p2 & 33) === 33 && ((p1 & 6) !== (p2 & 6));
            var d1 = document.compareDocumentPosition(subDoc);
            var d2 = subDoc.compareDocumentPosition(document);
            var crossDocOk = (d1 & 33) === 33 && (d2 & 33) === 33 && ((d1 & 6) !== (d2 & 6));
            var docSelf = document.compareDocumentPosition(document) === 0;
            var docBody = document.compareDocumentPosition(document.body) === 20 &&
                document.body.compareDocumentPosition(document) === 10;
            var dtOk = dt.parentNode === null && ((dt.compareDocumentPosition(document) & 33) === 33);
            var treeOk = a.compareDocumentPosition(a) === 0 &&
                a.compareDocumentPosition(b) === 20 &&
                b.compareDocumentPosition(a) === 10 &&
                a.compareDocumentPosition(c) === 4 &&
                c.compareDocumentPosition(a) === 2;
            document.getElementById("out").textContent =
                [consts, discOk, crossDocOk, docSelf, docBody, dtOk, treeOk].join("|");
            "#,
        );
        assert_eq!(got, "true|true|true|true|true|true|true");
    }

    #[test]
    fn range_spec_boundary_exceptions_and_queries() {
        let got = eval_out(
            r#"<!doctype html><html><body><div id="p"><span id="s1">hello</span><span id="s2">world</span></div><div id="out"></div></body></html>"#,
            r#"
            var p = document.getElementById("p");
            var s1 = document.getElementById("s1");
            var s2 = document.getElementById("s2");
            var t1 = s1.firstChild;
            var dt = document.implementation.createDocumentType("html", "", "");
            var r = document.createRange();
            var protoOk = (r instanceof Range) && (r instanceof AbstractRange);

            var catchName = function(fn) {
                try { fn(); return "ok"; } catch (e) { return e.name; }
            };
            var dtStart = catchName(function() { r.setStart(dt, 0); });
            var dtContents = catchName(function() { r.selectNodeContents(dt); });
            var oob = catchName(function() { r.setStart(t1, 99); });
            var neg = catchName(function() { r.setStart(t1, -1); });
            var noParent = catchName(function() { r.setStartBefore(document.createElement("div")); });

            r.setStart(t1, 2);
            r.setEnd(t1, 5);
            var cmpOk = r.comparePoint(t1, 1) === -1 &&
                r.comparePoint(t1, 3) === 0 &&
                r.comparePoint(t1, 5) === 0 &&
                r.comparePoint(s2, 0) === 1;
            var inRangeOk = r.isPointInRange(t1, 3) && !r.isPointInRange(t1, 0);
            var interOk = r.intersectsNode(s1) && !r.intersectsNode(s2) && !r.intersectsNode(document.createElement("div")) && r.intersectsNode(document);
            r.detach();

            r.setStart(s2, 0);
            var collapseOk = r.collapsed && r.endContainer === s2 && r.endOffset === 0;
            var det = document.createElement("div");
            r.setEnd(det, 0);
            var crossRootCollapse = r.collapsed && r.startContainer === det && r.endContainer === det;

            var docRange = document.createRange();
            docRange.setStart(document, 0);
            var docStartOk = docRange.startContainer === document;

            document.getElementById("out").textContent = [
                protoOk, dtStart, dtContents, oob, neg, noParent,
                cmpOk, inRangeOk, interOk, collapseOk, crossRootCollapse, docStartOk
            ].join("|");
            "#,
        );
        assert_eq!(
            got,
            "true|InvalidNodeTypeError|InvalidNodeTypeError|IndexSizeError|IndexSizeError|InvalidNodeTypeError|true|true|true|true|true|true"
        );
    }

    #[test]
    fn range_insert_node_surround_contents_and_live_updates() {
        let got = eval_out(
            r#"<!doctype html><html><body><div id="box">abcdef</div><div id="wrap"><span id="w1">one</span><span id="w2">two</span></div><div id="out"></div></body></html>"#,
            r#"
            var catchName = function(fn) {
                try { fn(); return "ok"; } catch (e) { return e.name; }
            };
            var box = document.getElementById("box");
            var txt = box.firstChild;
            var r = document.createRange();
            r.setStart(txt, 2);
            r.setEnd(txt, 2);
            var b = document.createElement("b");
            b.textContent = "X";
            r.insertNode(b);
            var insertOk = box.childNodes.length === 3 &&
                box.childNodes[0].data === "ab" &&
                box.childNodes[1].tagName === "B" &&
                box.childNodes[2].data === "cdef" &&
                r.endOffset === 2;

            var rBad = document.createRange();
            var comment = document.createComment("c");
            rBad.setStart(comment, 0);
            var commentErr = catchName(function() { rBad.insertNode(document.createElement("i")); });
            var parentlessText = document.createTextNode("solo");
            rBad.setStart(parentlessText, 0);
            var textErr = catchName(function() { rBad.insertNode(document.createElement("i")); });

            var live = document.createRange();
            var holder = document.createElement("div");
            var t = document.createTextNode("0123456789");
            holder.appendChild(t);
            live.setStart(t, 3);
            live.setEnd(t, 7);
            t.insertData(1, "AA");
            var liveInsert = live.startOffset === 5 && live.endOffset === 9;
            t.deleteData(0, 2);
            var liveDelete = live.startOffset === 3 && live.endOffset === 7;
            t.replaceData(2, 3, "Z");
            var liveReplace = live.startOffset === 2 && live.endOffset === 5;

            var elemRange = document.createRange();
            var p = document.createElement("div");
            var c1 = document.createElement("span");
            var c2 = document.createElement("span");
            p.appendChild(c1);
            p.appendChild(c2);
            elemRange.setStart(p, 1);
            elemRange.setEnd(p, 2);
            p.insertBefore(document.createElement("em"), c1);
            var liveChildShift = elemRange.startOffset === 2 && elemRange.endOffset === 3;

            var wrap = document.getElementById("wrap");
            var sr = document.createRange();
            sr.setStart(wrap, 0);
            sr.setEnd(document.getElementById("w1").firstChild, 1);
            var partialErr = catchName(function() { sr.surroundContents(document.createElement("div")); });
            var sr2 = document.createRange();
            sr2.selectNode(document.getElementById("w1"));
            var fragErr = catchName(function() { sr2.surroundContents(document.createDocumentFragment()); });
            var em = document.createElement("em");
            sr2.surroundContents(em);
            var surroundOk = em.parentNode === wrap && em.textContent === "one";

            document.getElementById("out").textContent = [
                insertOk, commentErr, textErr, liveInsert, liveDelete, liveReplace,
                liveChildShift, partialErr, fragErr, surroundOk
            ].join("|");
            "#,
        );
        assert_eq!(
            got,
            "true|HierarchyRequestError|HierarchyRequestError|true|true|true|true|InvalidStateError|InvalidNodeTypeError|true"
        );
    }

    #[test]
    fn static_range_and_iframe_range_constructor() {
        let got = eval_out(
            r#"<!doctype html><html><body><div id="d">hello</div><iframe id="f"></iframe><div id="out"></div></body></html>"#,
            r#"
            var d = document.getElementById("d");
            var t = d.firstChild;
            var sr = new StaticRange({
                startContainer: t,
                startOffset: 1,
                endContainer: t,
                endOffset: 4
            });
            var staticOk = (sr instanceof StaticRange) &&
                (sr instanceof AbstractRange) &&
                !(sr instanceof Range) &&
                sr.startContainer === t &&
                sr.startOffset === 1 &&
                sr.endContainer === t &&
                sr.endOffset === 4 &&
                sr.collapsed === false;
            var dt = document.implementation.createDocumentType("html", "", "");
            var dtErr = "";
            try {
                new StaticRange({ startContainer: dt, startOffset: 0, endContainer: dt, endOffset: 0 });
            } catch (e) { dtErr = e.name; }
            var attrErr = "";
            try {
                new StaticRange({ startContainer: { nodeType: 2 }, startOffset: 0, endContainer: t, endOffset: 0 });
            } catch (e) { attrErr = e.name; }

            var f = document.getElementById("f");
            var iframeRange = new f.contentWindow.Range();
            var iframeDocRange = f.contentDocument.createRange();
            var iframeOk = (typeof iframeRange === "object") &&
                (typeof f.contentWindow.StaticRange === "function") &&
                (iframeDocRange instanceof Range) &&
                (iframeDocRange.startContainer === f.contentDocument);

            document.getElementById("out").textContent = [staticOk, dtErr, attrErr, iframeOk].join("|");
            "#,
        );
        assert_eq!(got, "true|InvalidNodeTypeError|InvalidNodeTypeError|true");
    }

    #[test]
    fn range_compare_boundary_points_order_and_to_uint16() {
        let got = eval_out(
            r#"<!doctype html><html><body><div id="d">0123456789</div><div id="out"></div></body></html>"#,
            r#"
            var t = document.getElementById("d").firstChild;
            var a = document.createRange();
            var b = document.createRange();
            a.setStart(t, 1); a.setEnd(t, 4);
            b.setStart(t, 6); b.setEnd(t, 9);
            var s2s = a.compareBoundaryPoints(Range.START_TO_START, b);
            var s2e = a.compareBoundaryPoints(Range.START_TO_END, b);
            var e2e = a.compareBoundaryPoints(Range.END_TO_END, b);
            var e2s = a.compareBoundaryPoints(Range.END_TO_START, b);
            var nanHow = a.compareBoundaryPoints(NaN, b);
            var infHow = a.compareBoundaryPoints(Infinity, b);
            var wrapHow = a.compareBoundaryPoints(65536, b);
            var badErr = "";
            try { a.compareBoundaryPoints(4, b); } catch (e) { badErr = e.name; }
            var negErr = "";
            try { a.compareBoundaryPoints(-1, b); } catch (e) { negErr = e.name; }
            document.getElementById("out").textContent = [
                s2s, s2e, e2e, e2s, nanHow, infHow, wrapHow, badErr, negErr
            ].join("|");
            "#,
        );
        assert_eq!(
            got,
            "-1|-1|-1|-1|-1|-1|-1|NotSupportedError|NotSupportedError"
        );
    }

    #[test]
    fn range_create_contextual_fragment_parses_html_into_fragment() {
        let got = eval_out(
            r#"<!doctype html><html><body><div id="box">hi</div><div id="out"></div></body></html>"#,
            r#"
            var box = document.getElementById("box");
            var r = document.createRange();
            r.selectNodeContents(box);
            var frag = r.createContextualFragment("<b>one</b><span>two</span>");
            var isFrag = (frag instanceof DocumentFragment) && frag.childNodes.length === 2;
            var txtOk = frag.childNodes[0].textContent === "one" && frag.childNodes[1].textContent === "two";
            box.appendChild(frag);
            document.getElementById("out").textContent = [isFrag, txtOk, box.textContent].join("|");
            "#,
        );
        assert_eq!(got, "true|true|hionetwo");
    }

    #[test]
    fn range_insert_node_text_split_cross_doc_and_errors() {
        let got = eval_out(
            r#"<!doctype html><html><body><p id="p">abcdef</p><div id="out"></div></body></html>"#,
            r#"
            var p = document.getElementById("p");
            var t = p.firstChild;
            var r = document.createRange();
            r.setStart(t, 3);
            r.collapse(true);
            var b = document.createElement("b");
            b.textContent = "X";
            r.insertNode(b);
            var splitOk = p.childNodes.length === 3 &&
                p.childNodes[0].textContent === "abc" &&
                p.childNodes[1] === b &&
                p.childNodes[2].textContent === "def" &&
                r.startContainer === t && r.startOffset === 3 &&
                r.endContainer === p && r.endOffset === 2;

            var otherDoc = document.implementation.createHTMLDocument("other");
            var foreign = otherDoc.createElement("i");
            foreign.textContent = "Y";
            r.setStart(p, 1);
            r.collapse(true);
            r.insertNode(foreign);
            var adoptOk = p.childNodes[1] === foreign && foreign.ownerDocument === document;

            var ancErr = "";
            r.setStart(p, 0);
            try { r.insertNode(document.body); } catch (e) { ancErr = e.name; }

            var docErr = "";
            try { r.insertNode(otherDoc); } catch (e) { docErr = e.name; }

            var orphanText = document.createTextNode("solo");
            r.setStart(orphanText, 1);
            var orphanErr = "";
            try { r.insertNode(document.createElement("u")); } catch (e) { orphanErr = e.name; }

            var cmt = document.createComment("note");
            p.appendChild(cmt);
            r.setStart(cmt, 1);
            var cmtErr = "";
            try { r.insertNode(document.createElement("u")); } catch (e) { cmtErr = e.name; }

            document.getElementById("out").textContent = [splitOk, adoptOk, ancErr, docErr, orphanErr, cmtErr].join("|");
            "#,
        );
        assert_eq!(
            got,
            "true|true|HierarchyRequestError|HierarchyRequestError|HierarchyRequestError|HierarchyRequestError"
        );
    }

    #[test]
    fn range_surround_contents_spec() {
        let got = eval_out(
            r#"<!doctype html><html><body><p id="p">hello <b id="b">world</b>!</p><div id="out"></div></body></html>"#,
            r#"
            var p = document.getElementById("p");
            var r = document.createRange();
            r.setStart(p.firstChild, 2);
            r.setEnd(p.firstChild, 5);
            var wrap = document.createElement("em");
            r.surroundContents(wrap);
            var wrapOk = wrap.textContent === "llo" && p.textContent === "hello world!";

            var partialErr = "";
            r.setStart(p.firstChild, 0);
            r.setEnd(document.getElementById("b").firstChild, 2);
            try { r.surroundContents(document.createElement("span")); } catch (e) { partialErr = e.name; }

            var docErr = "";
            r.selectNodeContents(p);
            try { r.surroundContents(document); } catch (e) { docErr = e.name; }

            var fragErr = "";
            try { r.surroundContents(document.createDocumentFragment()); } catch (e) { fragErr = e.name; }

            var otherDoc = document.implementation.createHTMLDocument("o");
            var foreignWrap = otherDoc.createElement("section");
            r.selectNodeContents(document.getElementById("b"));
            r.surroundContents(foreignWrap);
            var crossOk = foreignWrap.parentNode === document.getElementById("b") &&
                foreignWrap.textContent === "world" &&
                foreignWrap.ownerDocument === document;

            document.getElementById("out").textContent = [wrapOk, partialErr, docErr, fragErr, crossOk].join("|");
            "#,
        );
        assert_eq!(
            got,
            "true|InvalidStateError|InvalidNodeTypeError|InvalidNodeTypeError|true"
        );
    }

    #[test]
    fn live_range_character_data_mutation_offsets() {
        let got = eval_out(
            r#"<!doctype html><html><body><p id="p">abcdefghij</p><div id="out"></div></body></html>"#,
            r#"
            var t = document.getElementById("p").firstChild;
            var r = document.createRange();

            r.setStart(t, 2);
            r.setEnd(t, 6);
            t.replaceData(1, 3, "ZZ");
            var rep = r.startOffset + "," + r.endOffset;

            t.appendData("!!");
            var app = r.startOffset + "," + r.endOffset;

            t.insertData(0, "12");
            var ins = r.startOffset + "," + r.endOffset;

            t.deleteData(0, 2);
            var del = r.startOffset + "," + r.endOffset;

            t.data = "newval";
            var dataSet = r.startOffset + "," + r.endOffset;

            t.data = "abcdefghij";
            r.setStart(t, 3);
            r.setEnd(t, 7);
            t.nodeValue = "xy";
            var nvSet = r.startOffset + "," + r.endOffset;

            t.data = "abcdefghij";
            r.setStart(t, 3);
            r.setEnd(t, 7);
            t.textContent = "z";
            var tcSet = r.startOffset + "," + r.endOffset;

            var cmt = document.createComment("abcdef");
            document.getElementById("p").appendChild(cmt);
            r.setStart(cmt, 2);
            r.setEnd(cmt, 5);
            cmt.textContent = "ok";
            var cmtSet = r.startOffset + "," + r.endOffset;

            document.getElementById("out").textContent = [rep, app, ins, del, dataSet, nvSet, tcSet, cmtSet].join("|");
            "#,
        );
        assert_eq!(got, "1,5|1,5|3,7|1,5|0,0|0,0|0,0|0,0");
    }

    #[test]
    fn live_range_updates_on_node_removal_paths() {
        let got = eval_out(
            r#"<!doctype html><html><body><div id="host"></div><div id="out"></div></body></html>"#,
            r#"
            var host = document.getElementById("host");
            var out = [];
            function one(name, parent, act, expOffset) {
                var e = document.createElement("div");
                e.innerHTML = "<b></b>";
                parent.appendChild(document.createElement("i"));
                parent.appendChild(e);
                var r = document.createRange();
                r.selectNodeContents(e);
                act(parent, e);
                var ok = r.startContainer === parent && r.startOffset === expOffset &&
                    r.endContainer === parent && r.endOffset === expOffset;
                out.push((ok ? "ok " : "BAD ") + name);
            }
            function D() { return document.createElement("section"); }
            function C() { var s = D(); host.appendChild(s); return s; }
            [["detached", D], ["connected", C]].forEach(function(x) {
                one(x[0] + " removeChild", x[1](), function(p, e) { p.removeChild(e); }, 1);
                one(x[0] + " remove()", x[1](), function(p, e) { e.remove(); }, 1);
                one(x[0] + " appendChild elsewhere", x[1](), function(p, e) { D().appendChild(e); }, 1);
                one(x[0] + " replaceChild", x[1](), function(p, e) { p.replaceChild(D(), e); }, 1);
                one(x[0] + " replaceChildren()", x[1](), function(p, e) { p.replaceChildren(); }, 0);
                one(x[0] + " innerHTML empty", x[1](), function(p, e) { p.innerHTML = ""; }, 0);
                one(x[0] + " textContent empty", x[1](), function(p, e) { p.textContent = ""; }, 0);
                one(x[0] + " innerText empty", x[1](), function(p, e) { p.innerText = ""; }, 0);
                one(x[0] + " replaceWith()", x[1](), function(p, e) { e.replaceWith(D()); }, 1);
                one(x[0] + " outerHTML empty", x[1](), function(p, e) { e.outerHTML = ""; }, 1);
            });
            var sp = C();
            var t = document.createTextNode("hi");
            sp.appendChild(document.createElement("i"));
            sp.appendChild(t);
            var rt = document.createRange();
            rt.setStart(t, 0);
            rt.setEnd(t, 2);
            t.remove();
            out.push((rt.startContainer === sp && rt.startOffset === 1 && rt.endContainer === sp && rt.endOffset === 1) ? "ok charData.remove()" : "BAD charData.remove()");
            document.getElementById("out").textContent = out.join("|");
            "#,
        );
        let bad: Vec<&str> = got.split('|').filter(|s| !s.starts_with("ok ")).collect();
        assert!(bad.is_empty(), "failing cases: {bad:?} (full: {got})");
    }
}
