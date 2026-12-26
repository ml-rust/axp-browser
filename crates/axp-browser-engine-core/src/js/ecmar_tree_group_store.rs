//! Low-level `TreeGroupData`, `TreeGroupTable`, and `WeakMap` edge storage for detached DOM trees.

use std::any::Any;
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};

use ecmar::{Handle, HostData, JsValue, Vm};

use crate::js::ecmar_cache::WrapperCacheKey;
use crate::js::internal_roots::pin_internal_gc_root;

/// GC-traced lifetime group holding all cached DOM wrappers for one detached tree.
pub(super) struct TreeGroupData {
    /// All cached DOM wrapper handles belonging to this detached tree.
    members: RefCell<HashSet<Handle>>,
}

impl TreeGroupData {
    pub(super) fn new() -> Self {
        Self {
            members: RefCell::new(HashSet::new()),
        }
    }

    pub(super) fn insert(&self, handle: Handle) {
        self.members.borrow_mut().insert(handle);
    }

    pub(super) fn remove(&self, handle: Handle) {
        self.members.borrow_mut().remove(&handle);
    }

    pub(super) fn len(&self) -> usize {
        self.members.borrow().len()
    }

    pub(super) fn take_all(&self) -> Vec<Handle> {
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
pub(super) struct TreeGroupTable {
    pub(super) groups: HashMap<WrapperCacheKey, Handle>,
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

pub(super) fn is_live_tree_group(vm: &Vm, handle: Handle) -> bool {
    vm.heap.is_live(handle) && vm.host_data::<TreeGroupData>(handle).is_some()
}

pub(super) fn get_group_for_wrapper(vm: &Vm, wrapper: Handle) -> Option<Handle> {
    let root = vm.host_state::<WrapperToTreeGroupRoot>()?;
    let wm = vm.heap.weak_map(root.0)?;
    let group = wm.entries.get(&wrapper)?.as_handle()?;
    is_live_tree_group(vm, group).then_some(group)
}

pub(super) fn insert_weak_map_edge(vm: &mut Vm, key: Handle, group: Handle) {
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

pub(super) fn remove_weak_map_edge(vm: &mut Vm, key: Handle) {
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

pub(super) fn remove_weak_map_edges_batch(
    vm: &mut Vm,
    handles: &[Handle],
) -> Vec<(Handle, Handle)> {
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

pub(super) fn remove_wrapper_from_group(vm: &mut Vm, wrapper: Handle) {
    if let Some(group) = get_group_for_wrapper(vm, wrapper)
        && let Some(data) = vm.host_data::<TreeGroupData>(group)
    {
        data.remove(wrapper);
    }
    remove_weak_map_edge(vm, wrapper);
}

pub(super) fn move_wrapper_to_group(vm: &mut Vm, wrapper: Handle, target_group: Handle) {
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

pub(super) fn get_live_group(vm: &Vm, key: WrapperCacheKey) -> Option<Handle> {
    let handle = vm
        .host_state::<TreeGroupTable>()
        .and_then(|t| t.groups.get(&key).copied())?;
    is_live_tree_group(vm, handle).then_some(handle)
}

pub(super) fn set_table_entry(vm: &mut Vm, key: WrapperCacheKey, group: Handle) {
    if let Some(table) = vm.host_state_mut::<TreeGroupTable>() {
        table.groups.insert(key, group);
    } else {
        let mut table = TreeGroupTable::default();
        table.groups.insert(key, group);
        vm.set_host_state(table);
    }
}

pub(super) fn get_or_create_tree_group(
    vm: &mut Vm,
    key: WrapperCacheKey,
) -> Option<(Handle, bool)> {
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
pub(super) fn merge_two_groups(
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
