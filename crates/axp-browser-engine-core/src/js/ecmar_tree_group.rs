//! Unified tree-root GC lifetime groups (`TreeGroup` + `WeakMap`) for detached DOM trees.
//!
//! Invariant: only DOM node wrappers have `WeakMap` edges pointing to a `TreeGroup`.
//! Helper objects (`classList`, `style`, `dataset`, `attributes`, `Attr`, live collections,
//! `Range`, `TreeWalker`, `NodeIterator`) keep their target DOM node wrapper(s) alive directly.
//! When any node wrapper of a detached tree is reachable, its `TreeGroup` stays live in the
//! `WrapperToTreeGroup` `WeakMap` and keeps all cached DOM wrappers of that tree alive. When
//! nothing in the tree is reachable, the `TreeGroup` and all its wrappers are collected together.

use std::any::Any;
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};

use ecmar::{Handle, HostData, JsValue, Vm};

use crate::dom::{NO_NODE, NodeKind, SlabDom};
use crate::js::dom_bridge::{MAX_CONNECT_HOPS, is_node_connected, with_bridge};
use crate::js::ecmar_cache::{WrapperCacheKey, demote_cached_wrapper, get_cached_wrapper};
use crate::js::element::ElementHandle;
use crate::js::internal_roots::pin_internal_gc_root;

/// GC-traced lifetime group holding all cached DOM wrappers for one detached tree.
struct TreeGroupData {
    /// All cached DOM wrapper handles belonging to this detached tree.
    members: RefCell<HashSet<Handle>>,
}

impl TreeGroupData {
    fn new() -> Self {
        Self {
            members: RefCell::new(HashSet::new()),
        }
    }

    fn insert(&self, handle: Handle) {
        self.members.borrow_mut().insert(handle);
    }

    fn remove(&self, handle: Handle) {
        self.members.borrow_mut().remove(&handle);
    }

    fn len(&self) -> usize {
        self.members.borrow().len()
    }

    fn take_all(&self) -> Vec<Handle> {
        self.members.borrow_mut().drain().collect()
    }
}

impl HostData for TreeGroupData {
    fn as_any(&self) -> &dyn Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }

    fn trace(&self, visitor: &mut dyn FnMut(JsValue)) {
        for &h in self.members.borrow().iter() {
            visitor(JsValue::from_handle(h));
        }
    }
}

/// Rooted handle pointing at the internal `WeakMap<Handle, TreeGroup>`.
#[derive(Debug, Clone, Copy)]
struct WrapperToTreeGroupRoot(Handle);

/// Untraced map from `(doc_id, root_slot, root_gen)` to its `TreeGroup` handle.
#[derive(Default)]
struct TreeGroupTable {
    groups: HashMap<WrapperCacheKey, Handle>,
}

const WEAK_MAP_ENTRY_BYTES: usize = 24;

fn ensure_wrapper_to_tree_group_map(vm: &mut Vm) -> Option<Handle> {
    if let Some(root) = vm.host_state::<WrapperToTreeGroupRoot>() {
        return Some(root.0);
    }
    let wm = vm.eval_source("new WeakMap()").ok()?.as_handle()?;
    pin_internal_gc_root(vm, wm);
    vm.set_host_state(WrapperToTreeGroupRoot(wm));
    Some(wm)
}

fn is_live_tree_group(vm: &Vm, handle: Handle) -> bool {
    vm.heap.is_live(handle) && vm.host_data::<TreeGroupData>(handle).is_some()
}

fn get_group_for_wrapper(vm: &Vm, wrapper: Handle) -> Option<Handle> {
    let root = vm.host_state::<WrapperToTreeGroupRoot>()?;
    let wm = vm.heap.weak_map(root.0)?;
    let group = wm.entries.get(&wrapper)?.as_handle()?;
    is_live_tree_group(vm, group).then_some(group)
}

fn insert_weak_map_edge(vm: &mut Vm, key: Handle, group: Handle) {
    let Some(wm_handle) = ensure_wrapper_to_tree_group_map(vm) else {
        return;
    };
    let is_new = vm
        .heap
        .weak_map(wm_handle)
        .is_some_and(|wm| !wm.entries.contains_key(&key));
    if is_new && vm.heap.grow_accounting(WEAK_MAP_ENTRY_BYTES).is_err() {
        return;
    }
    if let Some(wm) = vm.heap.weak_map_mut(wm_handle) {
        wm.entries.insert(key, JsValue::from_handle(group));
    }
}

fn remove_weak_map_edge(vm: &mut Vm, key: Handle) {
    let Some(root) = vm.host_state::<WrapperToTreeGroupRoot>().copied() else {
        return;
    };
    let removed = vm
        .heap
        .weak_map_mut(root.0)
        .is_some_and(|wm| wm.entries.remove(&key).is_some());
    if removed {
        vm.heap.shrink_accounting(WEAK_MAP_ENTRY_BYTES);
    }
}

fn remove_wrapper_from_group(vm: &mut Vm, wrapper: Handle) {
    if let Some(group) = get_group_for_wrapper(vm, wrapper)
        && let Some(data) = vm.host_data::<TreeGroupData>(group)
    {
        data.remove(wrapper);
    }
    remove_weak_map_edge(vm, wrapper);
}

fn move_wrapper_to_group(vm: &mut Vm, wrapper: Handle, target_group: Handle) {
    if let Some(old_group) = get_group_for_wrapper(vm, wrapper) {
        if old_group == target_group {
            return;
        }
        if let Some(old_data) = vm.host_data::<TreeGroupData>(old_group) {
            old_data.remove(wrapper);
        }
    }
    insert_weak_map_edge(vm, wrapper, target_group);
    if let Some(target_data) = vm.host_data::<TreeGroupData>(target_group) {
        target_data.insert(wrapper);
    }
}

fn get_live_group(vm: &Vm, key: WrapperCacheKey) -> Option<Handle> {
    let handle = vm
        .host_state::<TreeGroupTable>()
        .and_then(|t| t.groups.get(&key).copied())?;
    is_live_tree_group(vm, handle).then_some(handle)
}

fn set_table_entry(vm: &mut Vm, key: WrapperCacheKey, group: Handle) {
    if let Some(table) = vm.host_state_mut::<TreeGroupTable>() {
        table.groups.insert(key, group);
    } else {
        let mut table = TreeGroupTable::default();
        table.groups.insert(key, group);
        vm.set_host_state(table);
    }
}

fn get_or_create_tree_group(vm: &mut Vm, key: WrapperCacheKey) -> Option<(Handle, bool)> {
    if let Some(existing) = get_live_group(vm, key) {
        return Some((existing, false));
    }
    let group = vm.heap.alloc_object(None).ok()?;
    if vm
        .set_host_data(group, Box::new(TreeGroupData::new()))
        .is_err()
    {
        return None;
    }
    set_table_entry(vm, key, group);
    Some((group, true))
}

/// Small-to-large merge of two live `TreeGroup`s, keeping `keep_root_key` mapped to the survivor.
fn merge_two_groups(
    vm: &mut Vm,
    keep_root_key: WrapperCacheKey,
    group_a: Handle,
    group_b: Handle,
) -> Handle {
    if group_a == group_b {
        set_table_entry(vm, keep_root_key, group_a);
        return group_a;
    }
    let len_a = vm
        .host_data::<TreeGroupData>(group_a)
        .map_or(0, TreeGroupData::len);
    let len_b = vm
        .host_data::<TreeGroupData>(group_b)
        .map_or(0, TreeGroupData::len);
    let (big, small) = if len_a >= len_b {
        (group_a, group_b)
    } else {
        (group_b, group_a)
    };
    let drained = vm
        .host_data::<TreeGroupData>(small)
        .map_or_else(Vec::new, TreeGroupData::take_all);
    for h in drained {
        insert_weak_map_edge(vm, h, big);
        if let Some(big_data) = vm.host_data::<TreeGroupData>(big) {
            big_data.insert(h);
        }
    }
    set_table_entry(vm, keep_root_key, big);
    big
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

fn remove_weak_map_edges_batch(vm: &mut Vm, handles: &[Handle]) -> Vec<(Handle, Handle)> {
    if handles.is_empty() {
        return Vec::new();
    }
    let Some(root) = vm.host_state::<WrapperToTreeGroupRoot>().copied() else {
        return Vec::new();
    };
    let detached: Vec<(Handle, Handle)> = {
        let Some(wm) = vm.heap.weak_map_mut(root.0) else {
            return Vec::new();
        };
        if wm.entries.is_empty() {
            return Vec::new();
        }
        handles
            .iter()
            .filter_map(|&h| wm.entries.remove(&h)?.as_handle().map(|g| (h, g)))
            .collect()
    };
    if !detached.is_empty() {
        vm.heap
            .shrink_accounting(WEAK_MAP_ENTRY_BYTES.saturating_mul(detached.len()));
    }
    detached
}

/// Batch-remove `keys` from `TreeGroupTable` and detach `handles` from any `TreeGroup`
/// and `WeakMap` edges in a single pass.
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
    for (wrapper, group) in remove_weak_map_edges_batch(vm, handles) {
        if is_live_tree_group(vm, group)
            && let Some(data) = vm.host_data::<TreeGroupData>(group)
        {
            data.remove(wrapper);
        }
    }
}

/// Clear a promoted detached root's `TreeGroup` (removing all its members' `WeakMap` edges)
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
    let members = vm
        .host_data::<TreeGroupData>(group)
        .map_or_else(Vec::new, TreeGroupData::take_all);
    let _ = remove_weak_map_edges_batch(vm, &members);
    true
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
    let doc_slot = dom.document_slot();
    let mut cur = slot;
    for _ in 0..MAX_CONNECT_HOPS {
        if cur == doc_slot {
            return None;
        }
        let node = dom.get(cur)?;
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
        if let Some((tpl_slot, _)) = crate::js::focus_forms::template_owner_slot(
            vm,
            doc_id,
            node.slot_index,
            node.generation,
        ) {
            cur = tpl_slot;
            continue;
        }
        return Some((node.slot_index, node.generation));
    }
    None
}

fn is_leaf_node(vm: &Vm, dom: &SlabDom, doc_id: Option<u32>, slot: u32) -> bool {
    let Some(node) = dom.get(slot) else {
        return false;
    };
    node.children.is_empty()
        && node.shadow_root.is_none()
        && crate::js::focus_forms::template_content_slot(
            vm,
            doc_id,
            node.slot_index,
            node.generation,
        )
        .is_none()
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
    skip: Option<&HashSet<u32>>,
) -> Vec<(u32, u32)> {
    let mut keys = Vec::new();
    let mut visited = HashSet::new();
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
            if let Some((frag_slot, _)) = crate::js::focus_forms::template_content_slot(
                vm,
                doc_id,
                node.slot_index,
                node.generation,
            ) {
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

fn parent_only_has_moved(
    vm: &Vm,
    doc_id: Option<u32>,
    root_slot: u32,
    parent_slot: u32,
    moved_len: usize,
) -> bool {
    if root_slot != parent_slot {
        return false;
    }
    with_bridge(vm, |state| {
        let Some(dom) = state.dom_for(doc_id) else {
            return false;
        };
        let Some(node) = dom.get(root_slot) else {
            return false;
        };
        node.children.len() == moved_len
            && node.shadow_root.is_none()
            && crate::js::focus_forms::template_content_slot(
                vm,
                doc_id,
                node.slot_index,
                node.generation,
            )
            .is_none()
    })
    .unwrap_or(false)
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
    let Ok(root_opt) = with_bridge(vm, |state| {
        let dom = state.dom_for(doc_id)?;
        let (root_slot, root_gen) = find_detached_tree_root(vm, dom, doc_id, parent_slot)?;
        if is_node_connected(dom, root_slot) {
            return None;
        }
        Some((root_slot, root_gen))
    }) else {
        return;
    };
    let Some((root_slot, root_gen)) = root_opt else {
        return;
    };

    let parent_key = (doc_id, root_slot, root_gen);
    if let Some(parent_group) = get_live_group(vm, parent_key) {
        if is_single_leaf && let Some(child) = moved.first() {
            if let Some(cw) = get_cached_wrapper(vm, (doc_id, child.slot, child.generation)) {
                move_wrapper_to_group(vm, cw, parent_group);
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
        if let Some(pw) = get_cached_wrapper(vm, parent_key) {
            move_wrapper_to_group(vm, pw, adopted_group);
        }
        if !parent_only_has_moved(vm, doc_id, root_slot, parent_slot, moved.len()) {
            let skip: HashSet<u32> = moved.iter().map(|c| c.slot).collect();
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
        && parent_only_has_moved(vm, doc_id, root_slot, parent_slot, 1)
    {
        if let Some(pw) = get_cached_wrapper(vm, parent_key) {
            move_wrapper_to_group(vm, pw, parent_group);
        }
        if let Some(cw) = get_cached_wrapper(vm, (doc_id, child.slot, child.generation)) {
            move_wrapper_to_group(vm, cw, parent_group);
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
        demote_cached_wrapper(vm, key);
        if let Some(h) = get_cached_wrapper(vm, key) {
            remove_wrapper_from_group(vm, h);
        }
        remove_tree_group_entry(vm, doc_id, child_slot, child_gen);
        return;
    }

    let mut child_wrappers = Vec::new();
    for &(slot, generation) in &child_keys {
        let key = (doc_id, slot, generation);
        demote_cached_wrapper(vm, key);
        if let Some(h) = get_cached_wrapper(vm, key) {
            remove_wrapper_from_group(vm, h);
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
        insert_weak_map_edge(vm, h, child_group);
        if let Some(data) = vm.host_data::<TreeGroupData>(child_group) {
            data.insert(h);
        }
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
