//! GC-safe `WeakMap`-backed cache for live DOM collections.
//!
//! Each collection slot gets its own `ecmar` [`HeapObject::WeakMap`] keyed by
//! the owner node's JS wrapper [`Handle`]. When an owner node becomes
//! unreachable, ephemeron GC collects both the node wrapper and its cached
//! collection proxy automatically.

use std::any::Any;

use ecmar::heap::{HeapObject, JsWeakMap};
use ecmar::{EcmaResult, Handle, HostData, JsValue, Vm};

use crate::js::ecmar_rt::{
    get_vm_data, install_host_data_object, pin_internal_gc_root, set_vm_data,
};

use super::queries::LiveCollectionSlot;

struct LiveCollectionWeakCache {
    maps: [Option<Handle>; LiveCollectionSlot::COUNT],
}

impl Default for LiveCollectionWeakCache {
    fn default() -> Self {
        Self {
            maps: [None; LiveCollectionSlot::COUNT],
        }
    }
}

impl HostData for LiveCollectionWeakCache {
    fn as_any(&self) -> &dyn Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }

    fn trace(&self, visitor: &mut dyn FnMut(JsValue)) {
        for wm_handle in self.maps.into_iter().flatten() {
            visitor(JsValue::from_handle(wm_handle));
        }
    }
}

#[derive(Clone, Copy)]
struct LiveCollectionWeakCacheRoot(Handle);

fn ensure_cache_root(vm: &mut Vm) -> EcmaResult<Handle> {
    if let Some(root) = get_vm_data::<LiveCollectionWeakCacheRoot>(vm).map(|r| r.0) {
        return Ok(root);
    }
    let root = install_host_data_object(vm, None, LiveCollectionWeakCache::default())?;
    pin_internal_gc_root(vm, root);
    set_vm_data(vm, LiveCollectionWeakCacheRoot(root));
    Ok(root)
}

fn ensure_weak_map(vm: &mut Vm, slot: LiveCollectionSlot) -> EcmaResult<Handle> {
    let root = ensure_cache_root(vm)?;
    if let Some(wm) = vm
        .host_data::<LiveCollectionWeakCache>(root)
        .and_then(|c| c.maps[slot.index()])
    {
        return Ok(wm);
    }
    let wm = vm.heap.alloc(HeapObject::WeakMap(JsWeakMap::default()))?;
    if let Some(cache) = vm.host_data_mut::<LiveCollectionWeakCache>(root) {
        cache.maps[slot.index()] = Some(wm);
    }
    Ok(wm)
}

/// Look up a cached live collection proxy for `(owner, slot)` without keeping
/// `owner` alive across GC.
#[inline]
pub(super) fn get_cached(vm: &Vm, owner: Handle, slot: LiveCollectionSlot) -> Option<Handle> {
    let root = get_vm_data::<LiveCollectionWeakCacheRoot>(vm)?.0;
    let wm_handle = vm.host_data::<LiveCollectionWeakCache>(root)?.maps[slot.index()]?;
    let wm = vm.heap.weak_map(wm_handle)?;
    wm.entries.get(&owner)?.as_handle()
}

/// Matches `ecmar`'s internal `WEAK_MAP_ENTRY_BYTES` so GC weak-sweep
/// accounting stays exact when inserting directly into `JsWeakMap`.
const WEAK_MAP_ENTRY_BYTES: usize = 24;

/// Store a live collection proxy in the `WeakMap` for `slot`, keyed weakly by `owner`.
pub(super) fn insert_cached(
    vm: &mut Vm,
    owner: Handle,
    slot: LiveCollectionSlot,
    proxy: Handle,
) -> EcmaResult<()> {
    let wm_handle = ensure_weak_map(vm, slot)?;
    let is_new = vm
        .heap
        .weak_map(wm_handle)
        .is_some_and(|wm| !wm.entries.contains_key(&owner));
    if is_new {
        vm.heap.grow_accounting(WEAK_MAP_ENTRY_BYTES)?;
    }
    if let Some(wm) = vm.heap.weak_map_mut(wm_handle) {
        wm.entries.insert(owner, JsValue::from_handle(proxy));
    }
    Ok(())
}
