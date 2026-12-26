//! Shared DOM insertion metadata, post-insert notifications, and cross-document cloning helpers.

use ecmar::{EcmaResult, JsValue, Vm};

use crate::dom::{NO_NODE, NodeKind, SlabDom};
use crate::js::dom_bridge::sync_inserted_wrapper_lifetimes;
use crate::js::dom_constructors::notify_custom_elements_connected;
use crate::js::element::ElementHandle;
use crate::js::focus_forms::{notify_ranges_insert, notify_ranges_remove};
use crate::js::iframe::with_doc_dom;
use crate::js::observer::record_child_list_mutation;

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
        NodeKind::CDataSection(t) => NodeKind::CDataSection(t.clone()),
        NodeKind::ProcessingInstruction { target, data } => NodeKind::ProcessingInstruction {
            target: target.clone(),
            data: data.clone(),
        },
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

/// Clone `source` (and optionally its descendants) into `target_doc_id`.
pub(crate) fn clone_node_across_docs(
    vm: &mut Vm,
    source: &ElementHandle,
    target_doc_id: Option<u32>,
    deep: bool,
) -> EcmaResult<Option<ElementHandle>> {
    let budget = crate::js::dom_bridge::remaining_dom_node_budget(vm, target_doc_id)?;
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
    let handle = with_doc_dom(vm, target_doc_id, |state| {
        let slot = insert_snapshot_into_dom(&mut state.dom, snap);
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

/// Inspect `slice` before mutating the DOM to detect single-leaf moves, `<script>`
/// tags, and prior parent indices for range removal notifications.
pub(crate) fn inspect_insert_handles(
    dom: &SlabDom,
    slice: &[ElementHandle],
) -> (bool, bool, Vec<(u32, u32, usize)>) {
    let mut any_script = false;
    let mut is_single_leaf = slice.len() == 1;
    let mut removed_list = Vec::new();
    for h in slice {
        if let Some(n) = dom.get(h.slot) {
            any_script |= n.tag().is_some_and(|t| t.eq_ignore_ascii_case("script"));
            if is_single_leaf
                && (!n.children.is_empty()
                    || n.shadow_root.is_some()
                    || n.tag().is_some_and(|t| t.eq_ignore_ascii_case("template")))
            {
                is_single_leaf = false;
            }
            if n.parent != NO_NODE
                && let Some(idx) = dom
                    .get(n.parent)
                    .and_then(|p| p.children.iter().position(|&c| c == h.slot))
            {
                removed_list.push((h.slot, n.parent, idx));
            }
        }
    }
    (is_single_leaf, any_script, removed_list)
}

/// Run range removal notifications for any nodes detached during an insertion.
pub(crate) fn notify_removed_ranges(
    vm: &mut Vm,
    parent: &ElementHandle,
    removed_list: Vec<(u32, u32, usize)>,
) {
    if !removed_list.is_empty() {
        let _ = with_doc_dom(vm, parent.doc_id, |state| {
            for (rem_slot, rem_parent, rem_idx) in removed_list {
                notify_ranges_remove(vm, &state.dom, parent.doc_id, rem_slot, rem_parent, rem_idx);
            }
        });
    }
}

/// Compute `(parent_connected, parent_detached_root, parent_only_has_moved)` for an insertion
/// inside the caller's existing `with_doc_dom` borrow.
pub(crate) fn compute_insert_tree_meta(
    vm: &Vm,
    dom: &SlabDom,
    parent: &ElementHandle,
    moved_len: usize,
) -> (bool, Option<(u32, u32)>, bool) {
    let parent_root =
        crate::js::ecmar_rt::detached_tree_root_for_wrapper(vm, dom, parent.doc_id, parent.slot);
    let parent_connected = matches!(
        parent_root,
        crate::js::ecmar_rt::DetachedRootInfo::Connected
    );
    let parent_detached_root = match parent_root {
        crate::js::ecmar_rt::DetachedRootInfo::Detached {
            root_slot,
            root_gen,
            ..
        } => Some((root_slot, root_gen)),
        _ => None,
    };
    let parent_only_has_moved = parent_detached_root
        .is_some_and(|(root_slot, _)| root_slot == parent.slot)
        && dom.get(parent.slot).is_some_and(|n| {
            n.children.len() == moved_len
                && n.shadow_root.is_none()
                && !n.tag().is_some_and(|t| t.eq_ignore_ascii_case("template"))
        });
    (
        parent_connected,
        parent_detached_root,
        parent_only_has_moved,
    )
}

/// Build an optional [`MergeDetachedCtx`] from precomputed insert metadata and JS wrappers.
pub(crate) fn build_merge_ctx(
    parent: &ElementHandle,
    parent_val: JsValue,
    child_val: JsValue,
    is_single_node: bool,
    parent_detached_root: Option<(u32, u32)>,
    parent_only_has_moved: bool,
) -> Option<crate::js::ecmar_rt::MergeDetachedCtx> {
    parent_detached_root.map(|parent_root| crate::js::ecmar_rt::MergeDetachedCtx {
        parent_root,
        parent_only_has_moved,
        parent_wrapper: (parent_root == (parent.slot, parent.generation))
            .then(|| parent_val.as_handle())
            .flatten(),
        single_child_wrapper: is_single_node.then(|| child_val.as_handle()).flatten(),
    })
}

/// Sync wrapper lifetimes and run post-insert notifications for `appendChild`.
#[allow(clippy::too_many_arguments)]
pub(crate) fn finish_dom_append(
    vm: &mut Vm,
    parent: ElementHandle,
    moved: &[ElementHandle],
    removed_list: Vec<(u32, u32, usize)>,
    base_idx: usize,
    any_script: bool,
    parent_has_shadow: bool,
    parent_connected: bool,
    is_single_leaf: bool,
    merge_ctx: Option<crate::js::ecmar_rt::MergeDetachedCtx>,
) -> EcmaResult<()> {
    if !moved.is_empty() {
        sync_inserted_wrapper_lifetimes(
            vm,
            &parent,
            moved,
            parent_connected,
            is_single_leaf,
            merge_ctx,
        );
    }
    notify_removed_ranges(vm, &parent, removed_list);
    if !moved.is_empty() {
        notify_ranges_insert(vm, parent.doc_id, parent.slot, base_idx, moved.len());
        notify_custom_elements_connected(vm, parent.clone(), moved)?;
        if any_script {
            for h in moved {
                crate::js::dom_extras::maybe_exec_inline_script(vm, h);
            }
        }
        if parent_has_shadow {
            crate::js::dom_extras::notify_slotchange(vm, &parent);
        }
        if crate::js::observer::has_active_child_list_observer(vm) {
            record_child_list_mutation(vm, parent, moved.to_vec(), Vec::new());
        }
    }
    Ok(())
}
