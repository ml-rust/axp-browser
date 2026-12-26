//! GC-traced DOM wrapper identity cache for `ecmar` VMs.

#![allow(dead_code)]

use std::any::Any;
use std::collections::HashMap;

use ecmar::{EcmaResult, Handle, HostData, JsValue, Vm};

use crate::js::internal_roots::pin_internal_gc_root;

/// Key identifying a cached JS wrapper object: `(doc_id, slot_index, generation)`.
pub type WrapperCacheKey = (Option<u32>, u32, u32);

/// Maximum number of entries retained in [`EcmarWrapperCache`].
pub const MAX_ELEMENT_WRAPPERS: usize = 65_536;

/// Rooted handle pointing at the VM's [`EcmarWrapperCache`] object.
#[derive(Debug, Clone, Copy)]
struct WrapperCacheRoot(Handle);

/// Rooted handle pointing at an internal `WeakMap` linking detached parent wrappers to children.
#[derive(Debug, Clone, Copy)]
struct DetachedEdgesRoot(Handle);

type SlotTable = Vec<Option<(u32, Handle)>>;

/// GC-traced cache mapping DOM wrapper keys to live `ecmar` object handles.
///
/// Entries in the strong tables (`main_slots`, `child_docs`, `overflow`) are visited during
/// [`HostData::trace`] so mark-sweep GC keeps connected wrapper objects and their attached user
/// properties alive. Entries in the weak tables (`weak_*`) are NOT traced, allowing unreachable
/// detached wrappers to be collected and their DOM slots reclaimed.
#[derive(Default)]
pub struct EcmarWrapperCache {
    main_slots: SlotTable,
    pub(super) child_docs: Vec<(u32, SlotTable)>,
    overflow: HashMap<WrapperCacheKey, Handle>,
    len: usize,
    weak_main_slots: SlotTable,
    weak_child_docs: Vec<(u32, SlotTable)>,
    weak_overflow: HashMap<WrapperCacheKey, Handle>,
    weak_len: usize,
    weak_reclaim_threshold: usize,
}

fn slot_evict(
    slots: &mut [Option<(u32, Handle)>],
    doc_id: Option<u32>,
    pred: &mut dyn FnMut(&WrapperCacheKey) -> bool,
) -> (usize, bool) {
    let (mut removed, mut live) = (0usize, false);
    for (idx, entry) in slots.iter_mut().enumerate() {
        let Some((g, _)) = *entry else { continue };
        if pred(&(doc_id, idx as u32, g)) {
            *entry = None;
            removed += 1;
        } else {
            live = true;
        }
    }
    (removed, live)
}

impl EcmarWrapperCache {
    /// Create an empty wrapper cache.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    fn doc_slots_mut(
        &mut self,
        doc_id: Option<u32>,
        create: bool,
    ) -> Option<&mut Vec<Option<(u32, Handle)>>> {
        Self::table_slots_mut(&mut self.main_slots, &mut self.child_docs, doc_id, create)
    }

    fn table_slots_mut<'a>(
        main: &'a mut SlotTable,
        children: &'a mut Vec<(u32, SlotTable)>,
        doc_id: Option<u32>,
        create: bool,
    ) -> Option<&'a mut SlotTable> {
        let Some(id) = doc_id else {
            return Some(main);
        };
        if let Some(pos) = children.iter().position(|(d, _)| *d == id) {
            return Some(&mut children[pos].1);
        }
        if !create {
            return None;
        }
        children.push((id, Vec::new()));
        children.last_mut().map(|(_, s)| s)
    }

    fn table_get(
        main: &SlotTable,
        children: &[(u32, SlotTable)],
        overflow: &HashMap<WrapperCacheKey, Handle>,
        key: &WrapperCacheKey,
    ) -> Option<Handle> {
        let &(doc_id, slot, generation) = key;
        if (slot as usize) >= MAX_ELEMENT_WRAPPERS {
            return overflow.get(key).copied();
        }
        let slots = match doc_id {
            None => main,
            Some(id) => &children.iter().find(|(d, _)| *d == id)?.1,
        };
        let (g, h) = slots.get(slot as usize)?.as_ref()?;
        (*g == generation).then_some(*h)
    }

    fn table_insert(
        main: &mut SlotTable,
        children: &mut Vec<(u32, SlotTable)>,
        overflow: &mut HashMap<WrapperCacheKey, Handle>,
        len: &mut usize,
        key: WrapperCacheKey,
        handle: Handle,
    ) {
        let (doc_id, slot, generation) = key;
        let idx = slot as usize;
        if idx >= MAX_ELEMENT_WRAPPERS {
            *len += usize::from(overflow.insert(key, handle).is_none());
            return;
        }
        let Some(slots) = Self::table_slots_mut(main, children, doc_id, true) else {
            return;
        };
        if idx >= slots.len() {
            slots.resize(idx + 1, None);
        }
        let added = if let Some(entry) = slots.get_mut(idx) {
            let is_new = usize::from(entry.is_none());
            *entry = Some((generation, handle));
            is_new
        } else {
            0
        };
        *len += added;
    }

    fn table_remove(
        main: &mut SlotTable,
        children: &mut Vec<(u32, SlotTable)>,
        overflow: &mut HashMap<WrapperCacheKey, Handle>,
        len: &mut usize,
        key: &WrapperCacheKey,
    ) -> Option<Handle> {
        let &(doc_id, slot, generation) = key;
        if (slot as usize) >= MAX_ELEMENT_WRAPPERS {
            return overflow.remove(key).inspect(|_| *len -= 1);
        }
        let entry = Self::table_slots_mut(main, children, doc_id, false)?.get_mut(slot as usize)?;
        let (_, h) = entry.take_if(|(g, _)| *g == generation)?;
        *len -= 1;
        Some(h)
    }

    /// Look up a cached wrapper handle by key in the strong table.
    #[must_use]
    pub fn get(&self, key: &WrapperCacheKey) -> Option<Handle> {
        Self::table_get(&self.main_slots, &self.child_docs, &self.overflow, key)
    }

    /// Look up a cached wrapper handle by key in the weak table.
    #[must_use]
    pub fn get_weak(&self, key: &WrapperCacheKey) -> Option<Handle> {
        Self::table_get(
            &self.weak_main_slots,
            &self.weak_child_docs,
            &self.weak_overflow,
            key,
        )
    }

    /// Store or overwrite a strongly-rooted wrapper handle.
    pub fn insert(&mut self, key: WrapperCacheKey, handle: Handle) {
        let _ = Self::table_remove(
            &mut self.weak_main_slots,
            &mut self.weak_child_docs,
            &mut self.weak_overflow,
            &mut self.weak_len,
            &key,
        );
        Self::table_insert(
            &mut self.main_slots,
            &mut self.child_docs,
            &mut self.overflow,
            &mut self.len,
            key,
            handle,
        );
    }

    /// Store or overwrite a weakly-tracked wrapper handle (not visited by `HostData::trace`).
    pub fn insert_weak(&mut self, key: WrapperCacheKey, handle: Handle) {
        let _ = Self::table_remove(
            &mut self.main_slots,
            &mut self.child_docs,
            &mut self.overflow,
            &mut self.len,
            &key,
        );
        Self::table_insert(
            &mut self.weak_main_slots,
            &mut self.weak_child_docs,
            &mut self.weak_overflow,
            &mut self.weak_len,
            key,
            handle,
        );
    }

    /// Remove a cached wrapper handle by exact key from strong or weak tables.
    pub fn remove(&mut self, key: &WrapperCacheKey) -> Option<Handle> {
        let strong = Self::table_remove(
            &mut self.main_slots,
            &mut self.child_docs,
            &mut self.overflow,
            &mut self.len,
            key,
        );
        let weak = Self::table_remove(
            &mut self.weak_main_slots,
            &mut self.weak_child_docs,
            &mut self.weak_overflow,
            &mut self.weak_len,
            key,
        );
        strong.or(weak)
    }

    /// Remove a cached wrapper handle from the weak table only.
    pub fn remove_weak(&mut self, key: &WrapperCacheKey) -> Option<Handle> {
        Self::table_remove(
            &mut self.weak_main_slots,
            &mut self.weak_child_docs,
            &mut self.weak_overflow,
            &mut self.weak_len,
            key,
        )
    }

    /// Remove all cached wrappers whose key satisfies `predicate`.
    pub fn evict<F>(&mut self, mut predicate: F)
    where
        F: FnMut(&WrapperCacheKey) -> bool,
    {
        self.len -= slot_evict(&mut self.main_slots, None, &mut predicate).0;
        let len = &mut self.len;
        self.child_docs.retain_mut(|(id, slots)| {
            let (removed, live) = slot_evict(slots, Some(*id), &mut predicate);
            *len -= removed;
            live
        });
        self.overflow.retain(|k, _| {
            let drop = predicate(k);
            *len -= usize::from(drop);
            !drop
        });
        self.weak_len -= slot_evict(&mut self.weak_main_slots, None, &mut predicate).0;
        let weak_len = &mut self.weak_len;
        self.weak_child_docs.retain_mut(|(id, slots)| {
            let (removed, live) = slot_evict(slots, Some(*id), &mut predicate);
            *weak_len -= removed;
            live
        });
        self.weak_overflow.retain(|k, _| {
            let drop = predicate(k);
            *weak_len -= usize::from(drop);
            !drop
        });
    }

    /// Remove all entries from both strong and weak caches.
    pub fn clear(&mut self) {
        self.main_slots.clear();
        self.child_docs.clear();
        self.overflow.clear();
        self.len = 0;
        self.weak_main_slots.clear();
        self.weak_child_docs.clear();
        self.weak_overflow.clear();
        self.weak_len = 0;
    }

    /// Return the number of strongly-cached wrapper entries.
    #[must_use]
    pub fn len(&self) -> usize {
        self.len
    }

    /// Return the number of weakly-tracked wrapper entries.
    #[must_use]
    pub fn weak_len(&self) -> usize {
        self.weak_len
    }

    /// Return `true` when the strong cache contains no entries.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }
}

impl HostData for EcmarWrapperCache {
    fn as_any(&self) -> &dyn Any {
        self
    }
    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }
    fn trace(&self, visitor: &mut dyn FnMut(JsValue)) {
        let child = self.child_docs.iter().flat_map(|(_, s)| s.iter().flatten());
        for (_, h) in self.main_slots.iter().flatten().chain(child) {
            visitor(JsValue::from_handle(*h));
        }
        for &h in self.overflow.values() {
            visitor(JsValue::from_handle(h));
        }
    }
}

/// Ensure the VM owns a GC-rooted [`EcmarWrapperCache`] handle and return it.
pub fn ensure_wrapper_cache(vm: &mut Vm) -> EcmaResult<Handle> {
    if let Some(root) = vm.host_state::<WrapperCacheRoot>() {
        return Ok(root.0);
    }
    let holder = vm.heap.alloc_object(None)?;
    vm.set_host_data(holder, Box::new(EcmarWrapperCache::new()))?;
    pin_internal_gc_root(vm, holder);
    vm.set_host_state(WrapperCacheRoot(holder));
    Ok(holder)
}

fn is_weak_wrapper_live(vm: &Vm, key: WrapperCacheKey, handle: Handle) -> bool {
    if !vm.heap.is_live(handle) {
        return false;
    }
    let target = crate::js::element::unwrap_proxy_target(vm, handle);
    vm.host_data::<crate::js::element::ElementHandle>(target)
        .is_some_and(|eh| (eh.doc_id, eh.slot, eh.generation) == key)
}

/// Return a cached wrapper handle for `key`, checking strong then live weak entries.
#[must_use]
pub fn get_cached_wrapper(vm: &Vm, key: WrapperCacheKey) -> Option<Handle> {
    let root = vm.host_state::<WrapperCacheRoot>()?;
    let cache = vm.host_data::<EcmarWrapperCache>(root.0)?;
    if let Some(h) = cache.get(&key) {
        return Some(h);
    }
    let h = cache.get_weak(&key)?;
    is_weak_wrapper_live(vm, key, h).then_some(h)
}

/// Return `true` when `(doc_id, slot, generation)` has a live cached JS wrapper.
#[must_use]
pub(crate) fn has_cached_wrapper(vm: &Vm, doc_id: Option<u32>, slot: u32, generation: u32) -> bool {
    get_cached_wrapper(vm, (doc_id, slot, generation)).is_some()
}

/// Return the number of weakly-tracked detached wrapper entries on `vm`.
#[must_use]
pub(crate) fn weak_wrapper_count(vm: &Vm) -> usize {
    let Some(root) = vm.host_state::<WrapperCacheRoot>() else {
        return 0;
    };
    vm.host_data::<EcmarWrapperCache>(root.0)
        .map_or(0, EcmarWrapperCache::weak_len)
}

/// Minimum weak detached wrapper count before triggering periodic reclamation.
pub(crate) const DETACHED_RECLAIM_MIN_BATCH: usize = 16_384;

/// Return whether weak detached wrappers reached the current adaptive reclamation threshold.
pub(crate) fn should_trigger_detached_reclaim(vm: &Vm) -> bool {
    let Some(root) = vm.host_state::<WrapperCacheRoot>() else {
        return false;
    };
    vm.host_data::<EcmarWrapperCache>(root.0).is_some_and(|c| {
        let threshold = c.weak_reclaim_threshold.max(DETACHED_RECLAIM_MIN_BATCH);
        c.weak_len >= threshold
    })
}

/// Update the adaptive reclamation threshold to `max(weak_len * 2, DETACHED_RECLAIM_MIN_BATCH)`.
pub(crate) fn update_detached_reclaim_threshold(vm: &mut Vm) {
    let Some(root) = vm.host_state::<WrapperCacheRoot>().copied() else {
        return;
    };
    if let Some(cache) = vm.host_data_mut::<EcmarWrapperCache>(root.0) {
        cache.weak_reclaim_threshold = cache
            .weak_len
            .saturating_mul(2)
            .max(DETACHED_RECLAIM_MIN_BATCH);
    }
}

/// Insert or overwrite a strongly-rooted wrapper handle for `key`.
pub fn cache_wrapper(vm: &mut Vm, key: WrapperCacheKey, wrapper: Handle) -> EcmaResult<()> {
    let root = ensure_wrapper_cache(vm)?;
    if let Some(cache) = vm.host_data_mut::<EcmarWrapperCache>(root) {
        if cache.len() >= MAX_ELEMENT_WRAPPERS && cache.get(&key).is_none() {
            return Ok(());
        }
        cache.insert(key, wrapper);
        return Ok(());
    }
    let mut cache = EcmarWrapperCache::new();
    cache.insert(key, wrapper);
    vm.set_host_data(root, Box::new(cache))
}

/// Insert or overwrite a weakly-tracked detached wrapper handle for `key`.
pub(crate) fn cache_weak_wrapper(
    vm: &mut Vm,
    key: WrapperCacheKey,
    wrapper: Handle,
) -> EcmaResult<()> {
    let root = ensure_wrapper_cache(vm)?;
    if let Some(cache) = vm.host_data_mut::<EcmarWrapperCache>(root) {
        cache.insert_weak(key, wrapper);
        return Ok(());
    }
    let mut cache = EcmarWrapperCache::new();
    cache.insert_weak(key, wrapper);
    vm.set_host_data(root, Box::new(cache))
}

/// Move a cached wrapper for `key` from the weak table into the strongly-rooted table.
pub(crate) fn promote_cached_wrapper(vm: &mut Vm, key: WrapperCacheKey) {
    let Some(root) = vm.host_state::<WrapperCacheRoot>().copied() else {
        return;
    };
    let live_weak = {
        let Some(cache) = vm.host_data::<EcmarWrapperCache>(root.0) else {
            return;
        };
        if cache.get(&key).is_some() || cache.len() >= MAX_ELEMENT_WRAPPERS {
            return;
        }
        cache
            .get_weak(&key)
            .filter(|&h| is_weak_wrapper_live(vm, key, h))
    };
    if let Some(handle) = live_weak
        && let Some(cache) = vm.host_data_mut::<EcmarWrapperCache>(root.0)
    {
        cache.insert(key, handle);
    }
}

/// Move a cached wrapper for `key` from the strongly-rooted table into the weak table.
pub(crate) fn demote_cached_wrapper(vm: &mut Vm, key: WrapperCacheKey) {
    let Some(root) = vm.host_state::<WrapperCacheRoot>().copied() else {
        return;
    };
    if let Some(cache) = vm.host_data_mut::<EcmarWrapperCache>(root.0)
        && let Some(handle) = cache.remove(&key)
    {
        cache.insert_weak(key, handle);
    }
}

/// Sweep all dead entries from the weak wrapper tables and return their keys.
pub(crate) fn sweep_dead_weak_wrappers(vm: &mut Vm) -> Vec<WrapperCacheKey> {
    let Some(root) = vm.host_state::<WrapperCacheRoot>().copied() else {
        return Vec::new();
    };
    let candidates: Vec<(WrapperCacheKey, Handle)> = {
        let Some(cache) = vm.host_data::<EcmarWrapperCache>(root.0) else {
            return Vec::new();
        };
        if cache.weak_len == 0 {
            return Vec::new();
        }
        let mut out = Vec::with_capacity(cache.weak_len);
        for (idx, entry) in cache.weak_main_slots.iter().enumerate() {
            if let Some((g, h)) = *entry {
                out.push(((None, idx as u32, g), h));
            }
        }
        for (doc_id, slots) in &cache.weak_child_docs {
            for (idx, entry) in slots.iter().enumerate() {
                if let Some((g, h)) = *entry {
                    out.push(((Some(*doc_id), idx as u32, g), h));
                }
            }
        }
        for (&key, &h) in &cache.weak_overflow {
            out.push((key, h));
        }
        out
    };
    let mut dead = Vec::new();
    for (key, handle) in candidates {
        if !is_weak_wrapper_live(vm, key, handle) {
            dead.push(key);
        }
    }
    if !dead.is_empty()
        && let Some(cache) = vm.host_data_mut::<EcmarWrapperCache>(root.0)
    {
        for &key in &dead {
            let _ = cache.remove_weak(&key);
        }
    }
    dead
}

/// Traced child-handle list stored inside the internal detached-edge `WeakMap`.
struct DetachedChildList(Vec<Handle>);

impl HostData for DetachedChildList {
    fn as_any(&self) -> &dyn Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }

    fn trace(&self, visitor: &mut dyn FnMut(JsValue)) {
        for &h in &self.0 {
            visitor(JsValue::from_handle(h));
        }
    }
}

fn ensure_detached_edges_map(vm: &mut Vm) -> Option<Handle> {
    if let Some(root) = vm.host_state::<DetachedEdgesRoot>() {
        return Some(root.0);
    }
    let wm = vm.eval_source("new WeakMap()").ok()?.as_handle()?;
    pin_internal_gc_root(vm, wm);
    vm.set_host_state(DetachedEdgesRoot(wm));
    Some(wm)
}

/// Add an ephemeron edge `parent -> child` so `child`'s JS wrapper survives GC while `parent` is live.
pub(crate) fn link_detached_child_wrapper(vm: &mut Vm, parent: Handle, child: Handle) {
    let Some(wm_handle) = ensure_detached_edges_map(vm) else {
        return;
    };
    let existing = vm
        .heap
        .weak_map(wm_handle)
        .and_then(|wm| wm.entries.get(&parent).copied());
    match existing {
        None => {
            if let Some(wm) = vm.heap.weak_map_mut(wm_handle) {
                wm.entries.insert(parent, JsValue::from_handle(child));
            }
        }
        Some(val) => {
            if let Some(holder) = val.as_handle() {
                if holder == child {
                    return;
                }
                if let Some(list) = vm.host_data_mut::<DetachedChildList>(holder) {
                    if !list.0.contains(&child) {
                        list.0.push(child);
                    }
                    return;
                }
                if let Ok(list_obj) = vm.heap.alloc_object(None)
                    && vm
                        .set_host_data(list_obj, Box::new(DetachedChildList(vec![holder, child])))
                        .is_ok()
                    && let Some(wm) = vm.heap.weak_map_mut(wm_handle)
                {
                    wm.entries.insert(parent, JsValue::from_handle(list_obj));
                }
            }
        }
    }
}

/// Remove cached wrappers matching `predicate`.
pub fn evict_wrappers_where<F>(vm: &mut Vm, predicate: F)
where
    F: FnMut(&WrapperCacheKey) -> bool,
{
    let Some(root) = vm.host_state::<WrapperCacheRoot>().copied() else {
        return;
    };
    if let Some(cache) = vm.host_data_mut::<EcmarWrapperCache>(root.0) {
        cache.evict(predicate);
    }
}

/// Remove cached wrappers for removed `(slot, generation)` pairs belonging to `doc_id`.
pub fn evict_wrappers(vm: &mut Vm, doc_id: Option<u32>, nodes: &[(u32, u32)]) {
    let Some(root) = vm.host_state::<WrapperCacheRoot>().copied() else {
        return;
    };
    if let Some(cache) = vm.host_data_mut::<EcmarWrapperCache>(root.0) {
        for &(slot, generation) in nodes {
            cache.remove(&(doc_id, slot, generation));
        }
    }
}
