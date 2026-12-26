//! Unified tree-root GC lifetime groups (`TreeGroup`) for detached DOM trees.
//!
//! Invariant: only DOM node wrappers store direct `tree_group` edges pointing to a `TreeGroup`
//! on [`ElementWrapperData`]. Helper objects (`classList`, `style`, `dataset`, `attributes`,
//! `Attr`, live collections, `Range`, `TreeWalker`, `NodeIterator`) keep their target DOM node
//! wrapper(s) alive directly. When any node wrapper of a detached tree is reachable, its
//! `tree_group` edge keeps the `TreeGroup` live, which keeps all cached DOM wrappers of that
//! tree alive. When nothing in the tree is reachable, the `TreeGroup` and all its wrappers are
//! collected together.

use std::collections::HashSet;

use ecmar::{Handle, Vm};

use crate::dom::{NO_NODE, NodeKind, SlabDom};
use crate::js::dom_bridge::{MAX_CONNECT_HOPS, is_node_connected, with_bridge};
use crate::js::dom_index::FxBuildHasher;
use crate::js::ecmar_cache::{
    WrapperCacheKey, cache_weak_wrapper_with_flags, demote_cached_wrapper_in_place,
    get_cached_wrapper,
};
use crate::js::ecmar_tree_group_store::{
    TreeGroupData, TreeGroupTable, get_live_group, get_or_create_tree_group, insert_group_member,
    is_live_tree_group, merge_two_groups, move_wrapper_to_group, move_wrapper_to_group_with_key,
    remove_group_member, remove_wrapper_from_group, set_table_entry, set_wrapper_tree_group,
    set_wrapper_tree_group_no_flag, take_all_group_members,
};
use crate::js::element::ElementHandle;

type FxHashSet<T> = HashSet<T, FxBuildHasher>;

/// Result of a single upward walk classifying a node's connection state and detached root.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum DetachedRootInfo {
    /// Connected to the document root (or exceeded `MAX_CONNECT_HOPS`).
    Connected,
    /// Inside a `<template>.content` fragment whose owning `<template>` is connected.
    ConnectedTemplateContent,
    /// Detached tree rooted at `(root_slot, root_gen)`.
    Detached {
        root_slot: u32,
        root_gen: u32,
        standalone_leaf: bool,
    },
}

/// Optional precomputed DOM state passed into [`merge_detached_tree_groups_with_ctx`].
#[derive(Clone, Copy, Debug)]
pub(crate) struct MergeDetachedCtx {
    pub(crate) parent_root: (u32, u32),
    pub(crate) parent_only_has_moved: bool,
    pub(crate) parent_wrapper: Option<Handle>,
    pub(crate) single_child_wrapper: Option<Handle>,
}

/// Return `true` when `(doc_id, root_slot, root_gen)` currently has a live `TreeGroup`.
#[must_use]
pub(crate) fn has_live_tree_group(
    vm: &Vm,
    doc_id: Option<u32>,
    root_slot: u32,
    root_gen: u32,
) -> bool {
    get_live_group(vm, (doc_id, root_slot, root_gen)).is_some()
}

/// Remove dead `TreeGroup` entries from the untraced table.
pub(crate) fn sweep_dead_tree_groups(vm: &mut Vm) {
    let dead_keys: Vec<WrapperCacheKey> = {
        let Some(table) = vm.host_state::<TreeGroupTable>() else {
            return;
        };
        if table.groups.is_empty() {
            return;
        }
        table
            .groups
            .iter()
            .filter_map(|(&k, &h)| (!is_live_tree_group(vm, h)).then_some(k))
            .collect()
    };
    if dead_keys.is_empty() {
        return;
    }
    if let Some(table) = vm.host_state_mut::<TreeGroupTable>() {
        for key in dead_keys {
            table.groups.remove(&key);
        }
    }
}

/// Drop the untraced table entry for `(doc_id, root_slot, root_gen)`.
pub(crate) fn remove_tree_group_entry(
    vm: &mut Vm,
    doc_id: Option<u32>,
    root_slot: u32,
    root_gen: u32,
) {
    if let Some(table) = vm.host_state_mut::<TreeGroupTable>() {
        table.groups.remove(&(doc_id, root_slot, root_gen));
    }
}

/// Remove a single promoted wrapper from its old detached `TreeGroup` and `WeakMap` edge.
pub(crate) fn detach_wrapper_from_tree_group(vm: &mut Vm, wrapper: Handle) {
    remove_wrapper_from_group(vm, wrapper);
}

/// Batch-remove `keys` from `TreeGroupTable` and detach `handles` from any `TreeGroup`
/// in a single pass.
pub(crate) fn detach_wrappers_from_tree_groups(
    vm: &mut Vm,
    doc_id: Option<u32>,
    keys: &[(u32, u32)],
    handles: &[Handle],
) {
    if !keys.is_empty()
        && let Some(table) = vm.host_state_mut::<TreeGroupTable>()
        && !table.groups.is_empty()
    {
        for &(slot, generation) in keys {
            table.groups.remove(&(doc_id, slot, generation));
        }
    }
    for &wrapper in handles {
        if let Some(group) = set_wrapper_tree_group(vm, wrapper, None)
            && is_live_tree_group(vm, group)
        {
            remove_group_member(vm, group, wrapper);
        }
    }
}

/// Clear a promoted detached root's `TreeGroup` (clearing all its members' `tree_group` edges)
/// and drop its `TreeGroupTable` entry. Returns `true` if a live group existed.
pub(crate) fn clear_root_tree_group(
    vm: &mut Vm,
    doc_id: Option<u32>,
    root_slot: u32,
    root_gen: u32,
) -> bool {
    let key = (doc_id, root_slot, root_gen);
    let Some(group) = get_live_group(vm, key) else {
        return false;
    };
    remove_tree_group_entry(vm, doc_id, root_slot, root_gen);
    let members = take_all_group_members(vm, group);
    for wrapper in members {
        set_wrapper_tree_group(vm, wrapper, None);
    }
    true
}

/// Classify `slot` as connected, inside a connected `<template>.content`, or detached with its
/// tree root `(root_slot, root_gen)` in a single upward walk.
#[must_use]
pub(crate) fn detached_tree_root_for_wrapper(
    vm: &Vm,
    dom: &SlabDom,
    doc_id: Option<u32>,
    slot: u32,
) -> DetachedRootInfo {
    let doc_slot = dom.document_slot();
    let mut cur = slot;
    let mut crossed_template = false;
    for _ in 0..MAX_CONNECT_HOPS {
        if cur == doc_slot {
            return if crossed_template {
                DetachedRootInfo::ConnectedTemplateContent
            } else {
                DetachedRootInfo::Connected
            };
        }
        let Some(node) = dom.get(cur) else {
            return DetachedRootInfo::Connected;
        };
        if node.parent != NO_NODE {
            cur = node.parent;
            continue;
        }
        if matches!(node.kind, NodeKind::ShadowRoot(_))
            && let Some(host) = node.shadow_host
        {
            cur = host;
            continue;
        }
        if node.tag() == Some("#fragment")
            && let Some((tpl_slot, _)) = crate::js::focus_forms::template_owner_slot(
                vm,
                doc_id,
                node.slot_index,
                node.generation,
            )
        {
            crossed_template = true;
            cur = tpl_slot;
            continue;
        }
        let standalone_leaf = cur == slot
            && node.shadow_host.is_none()
            && node.children.is_empty()
            && node.shadow_root.is_none()
            && !has_template_content(vm, doc_id, node.tag(), node.slot_index, node.generation);
        return DetachedRootInfo::Detached {
            root_slot: node.slot_index,
            root_gen: node.generation,
            standalone_leaf,
        };
    }
    DetachedRootInfo::Connected
}

/// Walk upward from `slot` across `parent`, `ShadowRoot -> host`, and
/// `<template>.content -> <template>` edges to find the detached tree root.
#[must_use]
pub(crate) fn find_detached_tree_root(
    vm: &Vm,
    dom: &SlabDom,
    doc_id: Option<u32>,
    slot: u32,
) -> Option<(u32, u32)> {
    match detached_tree_root_for_wrapper(vm, dom, doc_id, slot) {
        DetachedRootInfo::Detached {
            root_slot,
            root_gen,
            ..
        } => Some((root_slot, root_gen)),
        DetachedRootInfo::Connected | DetachedRootInfo::ConnectedTemplateContent => None,
    }
}

#[inline]
fn has_template_content(
    vm: &Vm,
    doc_id: Option<u32>,
    tag: Option<&str>,
    slot: u32,
    generation: u32,
) -> bool {
    tag.is_some_and(|t| t.eq_ignore_ascii_case("template"))
        && crate::js::focus_forms::template_content_slot(vm, doc_id, slot, generation).is_some()
}

fn is_leaf_node(vm: &Vm, dom: &SlabDom, doc_id: Option<u32>, slot: u32) -> bool {
    let Some(node) = dom.get(slot) else {
        return false;
    };
    node.children.is_empty()
        && node.shadow_root.is_none()
        && !has_template_content(vm, doc_id, node.tag(), node.slot_index, node.generation)
}

fn is_standalone_leaf(
    vm: &Vm,
    dom: &SlabDom,
    doc_id: Option<u32>,
    slot: u32,
) -> Option<(u32, u32)> {
    let node = dom.get(slot)?;
    if node.parent != NO_NODE || node.shadow_host.is_some() || !is_leaf_node(vm, dom, doc_id, slot)
    {
        return None;
    }
    if crate::js::focus_forms::template_owner_slot(vm, doc_id, node.slot_index, node.generation)
        .is_some()
    {
        return None;
    }
    Some((node.slot_index, node.generation))
}

/// Collect `(slot, generation)` pairs in `roots` and their descendants, crossing
/// `shadow_root` and `<template>.content` boundaries.
pub(crate) fn collect_detached_subtree_keys(
    vm: &Vm,
    dom: &SlabDom,
    doc_id: Option<u32>,
    roots: &[u32],
) -> Vec<(u32, u32)> {
    if roots.is_empty() {
        return Vec::new();
    }
    if roots.iter().all(|&r| is_leaf_node(vm, dom, doc_id, r)) {
        return roots
            .iter()
            .filter_map(|&r| dom.get(r).map(|n| (n.slot_index, n.generation)))
            .collect();
    }
    collect_subtree_keys_with_skip(vm, dom, doc_id, roots, None)
}

fn collect_subtree_keys_with_skip(
    vm: &Vm,
    dom: &SlabDom,
    doc_id: Option<u32>,
    roots: &[u32],
    skip: Option<&FxHashSet<u32>>,
) -> Vec<(u32, u32)> {
    let mut keys = Vec::new();
    let mut visited = FxHashSet::default();
    let mut stack = Vec::new();
    for &root in roots {
        stack.push(root);
        while let Some(idx) = stack.pop() {
            if skip.is_some_and(|s| s.contains(&idx)) || !visited.insert(idx) {
                continue;
            }
            let Some(node) = dom.get(idx) else { continue };
            keys.push((node.slot_index, node.generation));
            if let Some(sr) = node.shadow_root {
                stack.push(sr);
            }
            if node
                .tag()
                .is_some_and(|t| t.eq_ignore_ascii_case("template"))
                && let Some((frag_slot, _)) = crate::js::focus_forms::template_content_slot(
                    vm,
                    doc_id,
                    node.slot_index,
                    node.generation,
                )
            {
                stack.push(frag_slot);
            }
            stack.extend(node.children.iter().copied());
        }
    }
    keys
}

fn populate_group_from_subtree(
    vm: &mut Vm,
    doc_id: Option<u32>,
    group: Handle,
    keys: &[(u32, u32)],
) {
    let mut handles = Vec::new();
    for &(slot, generation) in keys {
        if let Some(h) = get_cached_wrapper(vm, (doc_id, slot, generation)) {
            handles.push(h);
        }
    }
    for h in handles {
        move_wrapper_to_group(vm, h, group);
    }
}

/// Cache a newly built DOM wrapper according to its precomputed [`DetachedRootInfo`].
pub(crate) fn cache_wrapper_for_root(
    vm: &mut Vm,
    key: WrapperCacheKey,
    wrapper: Handle,
    root_info: DetachedRootInfo,
) -> ecmar::EcmaResult<()> {
    match root_info {
        DetachedRootInfo::Connected => crate::js::ecmar_cache::cache_wrapper(vm, key, wrapper),
        DetachedRootInfo::ConnectedTemplateContent => {
            cache_weak_wrapper_with_flags(vm, key, wrapper, false)
        }
        DetachedRootInfo::Detached {
            root_slot,
            root_gen,
            standalone_leaf,
        } => cache_and_register_detached_wrapper(
            vm,
            key,
            wrapper,
            root_slot,
            root_gen,
            standalone_leaf,
        ),
    }
}

/// Cache a newly built detached wrapper and register it with its precomputed tree root
/// `(root_slot, root_gen)` in a single pass with zero redundant parent walks or flag lookups.
pub(crate) fn cache_and_register_detached_wrapper(
    vm: &mut Vm,
    cache_key: WrapperCacheKey,
    wrapper: Handle,
    root_slot: u32,
    root_gen: u32,
    standalone_leaf: bool,
) -> ecmar::EcmaResult<()> {
    let doc_id = cache_key.0;
    let root_key = (doc_id, root_slot, root_gen);
    if standalone_leaf {
        let Some(group) = get_live_group(vm, root_key) else {
            return cache_weak_wrapper_with_flags(vm, cache_key, wrapper, false);
        };
        if set_wrapper_tree_group_no_flag(vm, wrapper, Some(group)) {
            insert_group_member(vm, group, wrapper);
        }
        return cache_weak_wrapper_with_flags(vm, cache_key, wrapper, true);
    }
    let Some((group, created)) = get_or_create_tree_group(vm, root_key) else {
        return cache_weak_wrapper_with_flags(vm, cache_key, wrapper, false);
    };
    if created {
        let keys = with_bridge(vm, |state| {
            state.dom_for(doc_id).map_or_else(Vec::new, |dom| {
                collect_detached_subtree_keys(vm, dom, doc_id, &[root_slot])
            })
        })
        .unwrap_or_default();
        populate_group_from_subtree(vm, doc_id, group, &keys);
    }
    let in_group = if set_wrapper_tree_group_no_flag(vm, wrapper, Some(group)) {
        insert_group_member(vm, group, wrapper);
        true
    } else {
        false
    };
    cache_weak_wrapper_with_flags(vm, cache_key, wrapper, in_group)
}

/// Register a DOM node wrapper with its detached tree's unified `TreeGroup`.
///
/// Fast path: a standalone leaf node wrapper with no existing `TreeGroup` skips allocation so
/// creating and dropping millions of unused elements keeps O(1) cost and flat RSS.
pub(crate) fn register_detached_tree_member(
    vm: &mut Vm,
    doc_id: Option<u32>,
    node_slot: u32,
    member_handle: Handle,
) {
    let leaf_key = with_bridge(vm, |state| {
        let dom = state.dom_for(doc_id)?;
        is_standalone_leaf(vm, dom, doc_id, node_slot)
    })
    .ok()
    .flatten();
    if let Some((slot, generation)) = leaf_key
        && !has_live_tree_group(vm, doc_id, slot, generation)
    {
        return;
    }

    let Ok(info) = with_bridge(vm, |state| {
        let dom = state.dom_for(doc_id)?;
        let (root_slot, root_gen) = find_detached_tree_root(vm, dom, doc_id, node_slot)?;
        if is_node_connected(dom, root_slot) {
            return None;
        }
        Some((root_slot, root_gen))
    }) else {
        return;
    };
    let Some((root_slot, root_gen)) = info else {
        return;
    };

    let root_key = (doc_id, root_slot, root_gen);
    let Some((group, created)) = get_or_create_tree_group(vm, root_key) else {
        return;
    };
    if created {
        let keys = with_bridge(vm, |state| {
            state.dom_for(doc_id).map_or_else(Vec::new, |dom| {
                collect_detached_subtree_keys(vm, dom, doc_id, &[root_slot])
            })
        })
        .unwrap_or_default();
        populate_group_from_subtree(vm, doc_id, group, &keys);
    }
    move_wrapper_to_group(vm, member_handle, group);
}

fn find_largest_moved_group(
    vm: &Vm,
    doc_id: Option<u32>,
    moved: &[ElementHandle],
) -> Option<(usize, Handle)> {
    let mut best: Option<(usize, Handle, usize)> = None;
    for (idx, child) in moved.iter().enumerate() {
        let Some(group) = get_live_group(vm, (doc_id, child.slot, child.generation)) else {
            continue;
        };
        let len = vm
            .host_data::<TreeGroupData>(group)
            .map_or(0, TreeGroupData::len);
        if best.is_none_or(|(_, _, best_len)| len > best_len) {
            best = Some((idx, group, len));
        }
    }
    best.map(|(idx, group, _)| (idx, group))
}

fn merge_moved_into_group(
    vm: &mut Vm,
    doc_id: Option<u32>,
    parent_key: WrapperCacheKey,
    mut parent_group: Handle,
    moved: &[ElementHandle],
    skip_idx: Option<usize>,
) {
    let mut ungrouped_roots = Vec::new();
    for (idx, child) in moved.iter().enumerate() {
        if skip_idx == Some(idx) {
            continue;
        }
        let child_key = (doc_id, child.slot, child.generation);
        if let Some(child_group) = get_live_group(vm, child_key) {
            parent_group = merge_two_groups(vm, parent_key, parent_group, child_group);
            remove_tree_group_entry(vm, doc_id, child.slot, child.generation);
            continue;
        }
        let leaf = with_bridge(vm, |state| {
            state
                .dom_for(doc_id)
                .is_some_and(|dom| is_leaf_node(vm, dom, doc_id, child.slot))
        })
        .unwrap_or(false);
        if leaf {
            if let Some(cw) = get_cached_wrapper(vm, child_key) {
                move_wrapper_to_group(vm, cw, parent_group);
            }
        } else {
            ungrouped_roots.push(child.slot);
        }
    }
    if !ungrouped_roots.is_empty() {
        let moved_keys = with_bridge(vm, |state| {
            state.dom_for(doc_id).map_or_else(Vec::new, |dom| {
                collect_detached_subtree_keys(vm, dom, doc_id, &ungrouped_roots)
            })
        })
        .unwrap_or_default();
        populate_group_from_subtree(vm, doc_id, parent_group, &moved_keys);
    }
}

/// Merge `moved` detached subtrees into `parent_slot`'s detached `TreeGroup` using precomputed
/// root and wrapper handles to skip redundant DOM walks and cache lookups.
pub(crate) fn merge_detached_tree_groups_with_ctx(
    vm: &mut Vm,
    doc_id: Option<u32>,
    moved: &[ElementHandle],
    is_single_leaf: bool,
    ctx: MergeDetachedCtx,
) {
    let (root_slot, root_gen) = ctx.parent_root;
    let parent_key = (doc_id, root_slot, root_gen);
    if let Some(parent_group) = get_live_group(vm, parent_key) {
        if is_single_leaf && let Some(child) = moved.first() {
            let child_key = (doc_id, child.slot, child.generation);
            if let Some(cw) = ctx
                .single_child_wrapper
                .or_else(|| get_cached_wrapper(vm, child_key))
            {
                move_wrapper_to_group_with_key(vm, cw, child_key, parent_group);
            }
            return;
        }
        merge_moved_into_group(vm, doc_id, parent_key, parent_group, moved, None);
        return;
    }

    if let Some((adopted_idx, adopted_group)) = find_largest_moved_group(vm, doc_id, moved) {
        let adopted_child = &moved[adopted_idx];
        remove_tree_group_entry(vm, doc_id, adopted_child.slot, adopted_child.generation);
        set_table_entry(vm, parent_key, adopted_group);
        if let Some(pw) = ctx
            .parent_wrapper
            .or_else(|| get_cached_wrapper(vm, parent_key))
        {
            move_wrapper_to_group_with_key(vm, pw, parent_key, adopted_group);
        }
        if !ctx.parent_only_has_moved {
            let skip: FxHashSet<u32> = moved.iter().map(|c| c.slot).collect();
            let extra_keys = with_bridge(vm, |state| {
                state.dom_for(doc_id).map_or_else(Vec::new, |dom| {
                    collect_subtree_keys_with_skip(vm, dom, doc_id, &[root_slot], Some(&skip))
                })
            })
            .unwrap_or_default();
            populate_group_from_subtree(vm, doc_id, adopted_group, &extra_keys);
        }
        if moved.len() > 1 {
            merge_moved_into_group(
                vm,
                doc_id,
                parent_key,
                adopted_group,
                moved,
                Some(adopted_idx),
            );
        }
        return;
    }

    let Some((parent_group, _)) = get_or_create_tree_group(vm, parent_key) else {
        return;
    };
    if is_single_leaf
        && let Some(child) = moved.first()
        && ctx.parent_only_has_moved
    {
        if let Some(pw) = ctx
            .parent_wrapper
            .or_else(|| get_cached_wrapper(vm, parent_key))
        {
            move_wrapper_to_group_with_key(vm, pw, parent_key, parent_group);
        }
        let child_key = (doc_id, child.slot, child.generation);
        if let Some(cw) = ctx
            .single_child_wrapper
            .or_else(|| get_cached_wrapper(vm, child_key))
        {
            move_wrapper_to_group_with_key(vm, cw, child_key, parent_group);
        }
        return;
    }
    let keys = with_bridge(vm, |state| {
        state.dom_for(doc_id).map_or_else(Vec::new, |dom| {
            collect_detached_subtree_keys(vm, dom, doc_id, &[root_slot])
        })
    })
    .unwrap_or_default();
    populate_group_from_subtree(vm, doc_id, parent_group, &keys);
}

/// Merge `moved` detached subtrees into `parent_slot`'s detached `TreeGroup`.
///
/// Uses O(1) insertion for single leaves, O(1) group adoption when wrapping a detached subtree
/// in a new parent, O(min(|A|, |B|)) small-to-large merge when a moved subtree root already has
/// a live `TreeGroup`, and only walks subtrees without an existing group.
pub(crate) fn merge_detached_tree_groups(
    vm: &mut Vm,
    doc_id: Option<u32>,
    parent_slot: u32,
    moved: &[ElementHandle],
    is_single_leaf: bool,
) {
    let Ok(info) = with_bridge(vm, |state| {
        let dom = state.dom_for(doc_id)?;
        let (root_slot, root_gen) = find_detached_tree_root(vm, dom, doc_id, parent_slot)?;
        if is_node_connected(dom, root_slot) {
            return None;
        }
        let only_moved = root_slot == parent_slot
            && dom.get(root_slot).is_some_and(|node| {
                node.children.len() == moved.len()
                    && node.shadow_root.is_none()
                    && !has_template_content(
                        vm,
                        doc_id,
                        node.tag(),
                        node.slot_index,
                        node.generation,
                    )
            });
        Some(((root_slot, root_gen), only_moved))
    }) else {
        return;
    };
    let Some((parent_root, only_moved)) = info else {
        return;
    };
    merge_detached_tree_groups_with_ctx(
        vm,
        doc_id,
        moved,
        is_single_leaf,
        MergeDetachedCtx {
            parent_root,
            parent_only_has_moved: only_moved,
            parent_wrapper: None,
            single_child_wrapper: None,
        },
    );
}

/// Demote a detached child subtree out of `parent_slot`, remove its wrappers from the old
/// parent's `TreeGroup`, and place multi-node subtrees into their own `TreeGroup`.
pub(crate) fn detach_subtree_tree_group(
    vm: &mut Vm,
    doc_id: Option<u32>,
    _parent_slot: u32,
    _parent_connected: bool,
    child_slot: u32,
) {
    let Ok(info) = with_bridge(vm, |state| {
        let dom = state.dom_for(doc_id)?;
        let child_node = dom.get(child_slot)?;
        let child_gen = child_node.generation;
        if is_leaf_node(vm, dom, doc_id, child_slot) {
            return Some((child_gen, true, Vec::new()));
        }
        let child_keys = collect_detached_subtree_keys(vm, dom, doc_id, &[child_slot]);
        Some((child_gen, false, child_keys))
    }) else {
        return;
    };
    let Some((child_gen, is_leaf, child_keys)) = info else {
        return;
    };

    if is_leaf {
        let key = (doc_id, child_slot, child_gen);
        if let Some((h, in_group)) = demote_cached_wrapper_in_place(vm, key)
            && in_group
        {
            remove_wrapper_from_group(vm, h);
            remove_tree_group_entry(vm, doc_id, child_slot, child_gen);
        }
        return;
    }

    let mut child_wrappers = Vec::new();
    for &(slot, generation) in &child_keys {
        let key = (doc_id, slot, generation);
        if let Some((h, in_group)) = demote_cached_wrapper_in_place(vm, key) {
            if in_group {
                remove_wrapper_from_group(vm, h);
            }
            child_wrappers.push(h);
        }
    }

    if child_wrappers.is_empty() {
        return;
    }
    let Some((child_group, _)) = get_or_create_tree_group(vm, (doc_id, child_slot, child_gen))
    else {
        return;
    };
    for h in child_wrappers {
        set_wrapper_tree_group(vm, h, Some(child_group));
        insert_group_member(vm, child_group, h);
    }
}

/// Demote a slice of detached child subtrees (e.g. from `innerHTML = ""` or `replaceChildren()`).
pub(crate) fn detach_subtrees_tree_group(
    vm: &mut Vm,
    doc_id: Option<u32>,
    parent_slot: u32,
    parent_connected: bool,
    child_slots: &[u32],
) {
    for &child_slot in child_slots {
        detach_subtree_tree_group(vm, doc_id, parent_slot, parent_connected, child_slot);
    }
}

#[cfg(test)]
#[path = "ecmar_tree_group_tests.rs"]
mod tests;
