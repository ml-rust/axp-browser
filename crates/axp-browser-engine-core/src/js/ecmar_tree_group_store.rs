//! Low-level `ElementWrapperData`, `TreeGroupData`, and `TreeGroupTable` storage for detached DOM trees.

use std::any::Any;
use std::collections::HashSet;

use ecmar::{Handle, HostData, JsValue, Vm};

use crate::js::dom_index::{FxBuildHasher, FxHashMap};
use crate::js::ecmar_cache::WrapperCacheKey;
use crate::js::element::ElementHandle;

type FxHashSet<T> = HashSet<T, FxBuildHasher>;

/// GC-traced wrapper metadata attached as [`HostData`] on cached DOM node wrappers.
#[derive(Clone, Debug)]
pub(crate) struct ElementWrapperData {
    pub(crate) handle: ElementHandle,
    pub(crate) tree_group: Option<Handle>,
}

impl ElementWrapperData {
    #[inline]
    pub(crate) fn new(handle: ElementHandle) -> Self {
        Self {
            handle,
            tree_group: None,
        }
    }
}

impl HostData for ElementWrapperData {
    fn as_any(&self) -> &dyn Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }

    fn trace(&self, visitor: &mut dyn FnMut(JsValue)) {
        if let Some(group) = self.tree_group {
            visitor(JsValue::from_handle(group));
        }
    }
}

/// GC-traced lifetime group holding all cached DOM wrappers for one detached tree.
pub(super) struct TreeGroupData {
    /// All cached DOM wrapper handles belonging to this detached tree.
    members: FxHashSet<Handle>,
}

impl TreeGroupData {
    pub(super) fn new() -> Self {
        Self {
            members: FxHashSet::default(),
        }
    }

    pub(super) fn len(&self) -> usize {
        self.members.len()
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
        for &h in &self.members {
            visitor(JsValue::from_handle(h));
        }
    }
}

/// Untraced map from `(doc_id, root_slot, root_gen)` to its `TreeGroup` handle.
#[derive(Default)]
pub(super) struct TreeGroupTable {
    pub(super) groups: FxHashMap<WrapperCacheKey, Handle>,
}

const TREE_GROUP_SWEEP_THRESHOLD: usize = 4_096;

/// Resolve the underlying target handle holding [`ElementWrapperData`] for `wrapper`.
#[inline]
pub(super) fn element_host_data_target(vm: &Vm, wrapper: Handle) -> Handle {
    crate::js::element::unwrap_proxy_target(vm, wrapper)
}

pub(super) fn is_live_tree_group(vm: &Vm, handle: Handle) -> bool {
    vm.heap.is_live(handle) && vm.host_data::<TreeGroupData>(handle).is_some()
}

pub(super) fn get_group_for_wrapper(vm: &Vm, wrapper: Handle) -> Option<Handle> {
    let target = element_host_data_target(vm, wrapper);
    let group = vm.host_data::<ElementWrapperData>(target)?.tree_group?;
    is_live_tree_group(vm, group).then_some(group)
}

/// Set `wrapper`'s direct `tree_group` edge without updating `EcmarWrapperCache`'s `FLAG_IN_GROUP`.
#[inline]
pub(super) fn set_wrapper_tree_group_no_flag(
    vm: &mut Vm,
    wrapper: Handle,
    group: Option<Handle>,
) -> bool {
    let target = element_host_data_target(vm, wrapper);
    let Some(data) = vm.host_data_mut::<ElementWrapperData>(target) else {
        return false;
    };
    data.tree_group = group;
    true
}

/// Set `wrapper`'s direct `tree_group` edge and fire the generational write barrier via `host_data_mut`.
pub(super) fn set_wrapper_tree_group(
    vm: &mut Vm,
    wrapper: Handle,
    group: Option<Handle>,
) -> Option<Handle> {
    let target = element_host_data_target(vm, wrapper);
    let prev = {
        let data = vm.host_data_mut::<ElementWrapperData>(target)?;
        std::mem::replace(&mut data.tree_group, group)
    };
    if prev.is_some() != group.is_some() {
        crate::js::ecmar_cache::set_wrapper_in_group(vm, wrapper, group.is_some());
    }
    prev
}

pub(super) fn insert_group_member(vm: &mut Vm, group: Handle, wrapper: Handle) {
    if let Some(data) = vm.host_data_mut::<TreeGroupData>(group) {
        data.members.insert(wrapper);
    }
}

pub(super) fn remove_group_member(vm: &mut Vm, group: Handle, wrapper: Handle) {
    if let Some(data) = vm.host_data_mut::<TreeGroupData>(group) {
        data.members.remove(&wrapper);
    }
}

pub(super) fn take_all_group_members(vm: &mut Vm, group: Handle) -> Vec<Handle> {
    vm.host_data_mut::<TreeGroupData>(group)
        .map_or_else(Vec::new, |data| data.members.drain().collect())
}

pub(super) fn remove_wrapper_from_group(vm: &mut Vm, wrapper: Handle) {
    if let Some(group) = set_wrapper_tree_group(vm, wrapper, None)
        && is_live_tree_group(vm, group)
    {
        remove_group_member(vm, group, wrapper);
    }
}

pub(super) fn move_wrapper_to_group(vm: &mut Vm, wrapper: Handle, target_group: Handle) {
    if let Some(old_group) = get_group_for_wrapper(vm, wrapper) {
        if old_group == target_group {
            return;
        }
        remove_group_member(vm, old_group, wrapper);
    }
    set_wrapper_tree_group(vm, wrapper, Some(target_group));
    insert_group_member(vm, target_group, wrapper);
}

/// Move `wrapper` into `target_group` using a single `ElementWrapperData` lookup and known `key`.
pub(super) fn move_wrapper_to_group_with_key(
    vm: &mut Vm,
    wrapper: Handle,
    key: WrapperCacheKey,
    target_group: Handle,
) {
    let target = element_host_data_target(vm, wrapper);
    let prev = {
        let Some(data) = vm.host_data_mut::<ElementWrapperData>(target) else {
            return;
        };
        if data.tree_group == Some(target_group) {
            return;
        }
        data.tree_group.replace(target_group)
    };
    if let Some(old_group) = prev {
        if is_live_tree_group(vm, old_group) {
            remove_group_member(vm, old_group, wrapper);
        }
    } else {
        crate::js::ecmar_cache::set_cache_in_group(vm, key, true);
    }
    insert_group_member(vm, target_group, wrapper);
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

fn maybe_sweep_dead_entries(vm: &mut Vm) {
    let len = vm
        .host_state::<TreeGroupTable>()
        .map_or(0, |t| t.groups.len());
    if len >= TREE_GROUP_SWEEP_THRESHOLD && len.is_multiple_of(1_024) {
        crate::js::ecmar_tree_group::sweep_dead_tree_groups(vm);
    }
}

pub(super) fn get_or_create_tree_group(
    vm: &mut Vm,
    key: WrapperCacheKey,
) -> Option<(Handle, bool)> {
    if let Some(existing) = get_live_group(vm, key) {
        return Some((existing, false));
    }
    maybe_sweep_dead_entries(vm);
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
    let drained = take_all_group_members(vm, small);
    for h in drained {
        set_wrapper_tree_group(vm, h, Some(big));
        insert_group_member(vm, big, h);
    }
    set_table_entry(vm, keep_root_key, big);
    big
}
