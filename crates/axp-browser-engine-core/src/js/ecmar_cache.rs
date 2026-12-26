//! GC-traced DOM wrapper identity cache for `ecmar` VMs.

#![allow(dead_code)]

use std::any::Any;
use std::collections::HashMap;

use ecmar::{EcmaResult, Handle, HostData, JsValue, Vm};

use crate::js::internal_roots::pin_internal_gc_root;

/// Key identifying a cached JS wrapper object: `(doc_id, slot_index, generation)`.
pub type WrapperCacheKey = (Option<u32>, u32, u32);

/// Maximum number of strongly-rooted entries retained in [`EcmarWrapperCache`].
pub const MAX_ELEMENT_WRAPPERS: usize = 65_536;

/// Entry flag indicating the wrapper handle is strongly rooted during [`HostData::trace`].
const FLAG_STRONG: u8 = 1;
/// Entry flag indicating the wrapper currently has a `TreeGroup` / `WeakMap` edge.
const FLAG_IN_GROUP: u8 = 2;

/// Rooted handle pointing at the VM's [`EcmarWrapperCache`] object.
#[derive(Debug, Clone, Copy)]
struct WrapperCacheRoot(Handle);

#[derive(Clone, Copy)]
pub(super) struct WrapperEntry {
    generation: u32,
    handle: Handle,
    flags: u8,
}

impl WrapperEntry {
    #[inline]
    const fn is_strong(self) -> bool {
        (self.flags & FLAG_STRONG) != 0
    }

    #[inline]
    const fn is_in_group(self) -> bool {
        (self.flags & FLAG_IN_GROUP) != 0
    }
}

type SlotTable = Vec<Option<WrapperEntry>>;

/// GC-traced cache mapping DOM wrapper keys to live `ecmar` object handles.
///
/// A single unified slot table stores both strong (`FLAG_STRONG`) and weak entries.
/// Entries with `FLAG_STRONG` are visited during [`HostData::trace`] so mark-sweep GC keeps
/// connected wrapper objects and their attached user properties alive. Weak entries are NOT
/// traced, allowing unreachable detached wrappers to be collected and their DOM slots reclaimed.
#[derive(Default)]
pub struct EcmarWrapperCache {
    main_slots: SlotTable,
    pub(super) child_docs: Vec<(u32, SlotTable)>,
    overflow: HashMap<WrapperCacheKey, WrapperEntry>,
    len: usize,
    weak_len: usize,
    weak_reclaim_threshold: usize,
    last_seen_full_gc: u64,
    reclaimed_since_full_gc: usize,
}

fn slot_evict(
    slots: &mut [Option<WrapperEntry>],
    doc_id: Option<u32>,
    pred: &mut dyn FnMut(&WrapperCacheKey) -> bool,
) -> (usize, usize, bool) {
    let (mut removed_strong, mut removed_weak, mut live) = (0usize, 0usize, false);
    for (idx, entry) in slots.iter_mut().enumerate() {
        let Some(e) = *entry else { continue };
        if pred(&(doc_id, idx as u32, e.generation)) {
            *entry = None;
            if e.is_strong() {
                removed_strong += 1;
            } else {
                removed_weak += 1;
            }
        } else {
            live = true;
        }
    }
    (removed_strong, removed_weak, live)
}

impl EcmarWrapperCache {
    /// Create an empty wrapper cache.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    fn slots_ref(&self, doc_id: Option<u32>) -> Option<&SlotTable> {
        match doc_id {
            None => Some(&self.main_slots),
            Some(id) => self
                .child_docs
                .iter()
                .find(|(d, _)| *d == id)
                .map(|(_, s)| s),
        }
    }

    fn slots_mut(&mut self, doc_id: Option<u32>, create: bool) -> Option<&mut SlotTable> {
        let Some(id) = doc_id else {
            return Some(&mut self.main_slots);
        };
        if let Some(pos) = self.child_docs.iter().position(|(d, _)| *d == id) {
            return Some(&mut self.child_docs[pos].1);
        }
        if !create {
            return None;
        }
        self.child_docs.push((id, Vec::new()));
        self.child_docs.last_mut().map(|(_, s)| s)
    }

    fn entry_ref(&self, key: &WrapperCacheKey) -> Option<&WrapperEntry> {
        let &(doc_id, slot, generation) = key;
        if (slot as usize) >= MAX_ELEMENT_WRAPPERS {
            return self.overflow.get(key);
        }
        let e = self.slots_ref(doc_id)?.get(slot as usize)?.as_ref()?;
        (e.generation == generation).then_some(e)
    }

    fn entry_mut(&mut self, key: &WrapperCacheKey) -> Option<&mut WrapperEntry> {
        let &(doc_id, slot, generation) = key;
        if (slot as usize) >= MAX_ELEMENT_WRAPPERS {
            return self.overflow.get_mut(key);
        }
        let e = self
            .slots_mut(doc_id, false)?
            .get_mut(slot as usize)?
            .as_mut()?;
        (e.generation == generation).then_some(e)
    }

    fn adjust_counts_remove(&mut self, entry: WrapperEntry) {
        if entry.is_strong() {
            self.len -= 1;
        } else {
            self.weak_len -= 1;
        }
    }

    fn write_entry(&mut self, key: WrapperCacheKey, handle: Handle, strong: bool, in_group: bool) {
        let (doc_id, slot, generation) = key;
        let idx = slot as usize;
        let base_flags =
            (if strong { FLAG_STRONG } else { 0 }) | (if in_group { FLAG_IN_GROUP } else { 0 });
        if idx >= MAX_ELEMENT_WRAPPERS {
            let entry = WrapperEntry {
                generation,
                handle,
                flags: base_flags,
            };
            if let Some(old) = self.overflow.insert(key, entry) {
                if !in_group
                    && old.handle == handle
                    && old.is_in_group()
                    && let Some(cur) = self.overflow.get_mut(&key)
                {
                    cur.flags |= FLAG_IN_GROUP;
                }
                self.adjust_counts_remove(old);
            }
            if strong {
                self.len += 1;
            } else {
                self.weak_len += 1;
            }
            return;
        }
        let Some(slots) = self.slots_mut(doc_id, true) else {
            return;
        };
        if idx >= slots.len() {
            slots.resize(idx + 1, None);
        }
        let Some(cell) = slots.get_mut(idx) else {
            return;
        };
        let mut flags = base_flags;
        let old = cell.replace(WrapperEntry {
            generation,
            handle,
            flags,
        });
        if let Some(prev) = old {
            if !in_group
                && prev.generation == generation
                && prev.handle == handle
                && prev.is_in_group()
            {
                flags |= FLAG_IN_GROUP;
                if let Some(cur) = cell.as_mut() {
                    cur.flags = flags;
                }
            }
            self.adjust_counts_remove(prev);
        }
        if strong {
            self.len += 1;
        } else {
            self.weak_len += 1;
        }
    }

    /// Look up a cached wrapper handle by key in the strong subset.
    #[must_use]
    pub fn get(&self, key: &WrapperCacheKey) -> Option<Handle> {
        let e = self.entry_ref(key)?;
        e.is_strong().then_some(e.handle)
    }

    /// Look up a cached wrapper handle by key in the weak subset.
    #[must_use]
    pub fn get_weak(&self, key: &WrapperCacheKey) -> Option<Handle> {
        let e = self.entry_ref(key)?;
        (!e.is_strong()).then_some(e.handle)
    }

    /// Look up a cached wrapper handle by key regardless of strong/weak flag.
    #[must_use]
    pub fn get_any(&self, key: &WrapperCacheKey) -> Option<Handle> {
        self.entry_ref(key).map(|e| e.handle)
    }

    /// Store or overwrite a strongly-rooted wrapper handle.
    pub fn insert(&mut self, key: WrapperCacheKey, handle: Handle) {
        self.write_entry(key, handle, true, false);
    }

    /// Store or overwrite a weakly-tracked wrapper handle (not visited by `HostData::trace`).
    pub fn insert_weak(&mut self, key: WrapperCacheKey, handle: Handle) {
        self.write_entry(key, handle, false, false);
    }

    /// Store or overwrite a weakly-tracked wrapper handle with an explicit `FLAG_IN_GROUP` bit.
    pub(crate) fn insert_weak_with_group(
        &mut self,
        key: WrapperCacheKey,
        handle: Handle,
        in_group: bool,
    ) {
        self.write_entry(key, handle, false, in_group);
    }

    /// Update the `FLAG_IN_GROUP` bit on an existing cached entry.
    pub(crate) fn set_in_group(&mut self, key: &WrapperCacheKey, in_group: bool) {
        if let Some(entry) = self.entry_mut(key) {
            if in_group {
                entry.flags |= FLAG_IN_GROUP;
            } else {
                entry.flags &= !FLAG_IN_GROUP;
            }
        }
    }

    /// Remove a cached wrapper handle by exact key.
    pub fn remove(&mut self, key: &WrapperCacheKey) -> Option<Handle> {
        let &(doc_id, slot, generation) = key;
        let removed = if (slot as usize) >= MAX_ELEMENT_WRAPPERS {
            self.overflow.remove(key)?
        } else {
            let cell = self.slots_mut(doc_id, false)?.get_mut(slot as usize)?;
            cell.take_if(|e| e.generation == generation)?
        };
        self.adjust_counts_remove(removed);
        Some(removed.handle)
    }

    /// Remove a cached wrapper handle only if it is currently weak.
    pub fn remove_weak(&mut self, key: &WrapperCacheKey) -> Option<Handle> {
        let &(doc_id, slot, generation) = key;
        let removed = if (slot as usize) >= MAX_ELEMENT_WRAPPERS {
            let is_weak = self.overflow.get(key).is_some_and(|e| !e.is_strong());
            if !is_weak {
                return None;
            }
            self.overflow.remove(key)?
        } else {
            let cell = self.slots_mut(doc_id, false)?.get_mut(slot as usize)?;
            cell.take_if(|e| e.generation == generation && !e.is_strong())?
        };
        self.weak_len -= 1;
        Some(removed.handle)
    }

    /// Remove all cached wrappers whose key satisfies `predicate`.
    pub fn evict<F>(&mut self, mut predicate: F)
    where
        F: FnMut(&WrapperCacheKey) -> bool,
    {
        let (rs, rw, _) = slot_evict(&mut self.main_slots, None, &mut predicate);
        self.len -= rs;
        self.weak_len -= rw;
        let (len, weak_len) = (&mut self.len, &mut self.weak_len);
        self.child_docs.retain_mut(|(id, slots)| {
            let (rs, rw, live) = slot_evict(slots, Some(*id), &mut predicate);
            *len -= rs;
            *weak_len -= rw;
            live
        });
        self.overflow.retain(|k, e| {
            let drop = predicate(k);
            if drop {
                if e.is_strong() {
                    *len -= 1;
                } else {
                    *weak_len -= 1;
                }
            }
            !drop
        });
    }

    /// Remove all entries from the cache.
    pub fn clear(&mut self) {
        self.main_slots.clear();
        self.child_docs.clear();
        self.overflow.clear();
        self.len = 0;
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
        for e in self.main_slots.iter().flatten() {
            if e.is_strong() {
                visitor(JsValue::from_handle(e.handle));
            }
        }
        for (_, slots) in &self.child_docs {
            for e in slots.iter().flatten() {
                if e.is_strong() {
                    visitor(JsValue::from_handle(e.handle));
                }
            }
        }
        for e in self.overflow.values() {
            if e.is_strong() {
                visitor(JsValue::from_handle(e.handle));
            }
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
    vm.host_data::<crate::js::element::ElementWrapperData>(target)
        .is_some_and(|d| (d.handle.doc_id, d.handle.slot, d.handle.generation) == key)
}

/// Return a cached wrapper handle for `key`, checking strong then live weak entries.
#[must_use]
pub fn get_cached_wrapper(vm: &Vm, key: WrapperCacheKey) -> Option<Handle> {
    let root = vm.host_state::<WrapperCacheRoot>()?;
    let cache = vm.host_data::<EcmarWrapperCache>(root.0)?;
    let entry = cache.entry_ref(&key)?;
    if entry.is_strong() {
        return Some(entry.handle);
    }
    is_weak_wrapper_live(vm, key, entry.handle).then_some(entry.handle)
}

/// Return `true` when `(doc_id, slot, generation)` has a live cached JS wrapper.
#[must_use]
pub(crate) fn has_cached_wrapper(vm: &Vm, doc_id: Option<u32>, slot: u32, generation: u32) -> bool {
    get_cached_wrapper(vm, (doc_id, slot, generation)).is_some()
}

/// Return `true` when `key` is present in the strongly-rooted wrapper cache.
#[must_use]
pub(crate) fn is_strongly_cached(vm: &Vm, key: WrapperCacheKey) -> bool {
    let Some(root) = vm.host_state::<WrapperCacheRoot>() else {
        return false;
    };
    vm.host_data::<EcmarWrapperCache>(root.0)
        .is_some_and(|c| c.get(&key).is_some())
}

/// Update `FLAG_IN_GROUP` on the cached entry for `key`.
pub(crate) fn set_cache_in_group(vm: &mut Vm, key: WrapperCacheKey, in_group: bool) {
    let Some(root) = vm.host_state::<WrapperCacheRoot>().copied() else {
        return;
    };
    if let Some(cache) = vm.host_data_mut::<EcmarWrapperCache>(root.0) {
        cache.set_in_group(&key, in_group);
    }
}

/// Update `FLAG_IN_GROUP` on the cached entry belonging to `wrapper`.
pub(crate) fn set_wrapper_in_group(vm: &mut Vm, wrapper: Handle, in_group: bool) {
    let target = crate::js::element::unwrap_proxy_target(vm, wrapper);
    let Some(key) = vm
        .host_data::<crate::js::element::ElementWrapperData>(target)
        .map(|d| (d.handle.doc_id, d.handle.slot, d.handle.generation))
    else {
        return;
    };
    set_cache_in_group(vm, key, in_group);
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
pub(crate) const DETACHED_RECLAIM_MIN_BATCH: usize = 28_000;

/// Return the current adaptive weak-wrapper reclamation threshold.
#[must_use]
pub(crate) fn detached_reclaim_threshold(vm: &Vm) -> usize {
    let Some(root) = vm.host_state::<WrapperCacheRoot>() else {
        return DETACHED_RECLAIM_MIN_BATCH;
    };
    vm.host_data::<EcmarWrapperCache>(root.0)
        .map_or(DETACHED_RECLAIM_MIN_BATCH, |c| {
            c.weak_reclaim_threshold.max(DETACHED_RECLAIM_MIN_BATCH)
        })
}

/// Return whether weak detached wrappers reached the current adaptive reclamation threshold.
pub(crate) fn should_trigger_detached_reclaim(vm: &Vm) -> bool {
    weak_wrapper_count(vm) >= detached_reclaim_threshold(vm)
}

/// Record a detached weak-wrapper sweep and return whether a full GC is needed.
pub(crate) fn record_detached_reclaim_and_needs_full_gc(
    vm: &mut Vm,
    swept_count: usize,
    threshold: usize,
) -> bool {
    let cur_full = vm.stats().gc_full_count;
    let Some(root) = vm.host_state::<WrapperCacheRoot>().copied() else {
        return false;
    };
    let Some(cache) = vm.host_data_mut::<EcmarWrapperCache>(root.0) else {
        return false;
    };
    if cur_full != cache.last_seen_full_gc {
        cache.last_seen_full_gc = cur_full;
        cache.reclaimed_since_full_gc = 0;
    }
    cache.reclaimed_since_full_gc = cache.reclaimed_since_full_gc.saturating_add(swept_count);
    cache.weak_len >= threshold / 2 || cache.reclaimed_since_full_gc >= DETACHED_RECLAIM_MIN_BATCH
}

/// Record that a full GC just completed and reset the reclaimed counter since full GC.
pub(crate) fn mark_detached_full_gc_done(vm: &mut Vm) {
    let cur_full = vm.stats().gc_full_count;
    let Some(root) = vm.host_state::<WrapperCacheRoot>().copied() else {
        return;
    };
    if let Some(cache) = vm.host_data_mut::<EcmarWrapperCache>(root.0) {
        cache.last_seen_full_gc = cur_full;
        cache.reclaimed_since_full_gc = 0;
    }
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
    cache_weak_wrapper_with_flags(vm, key, wrapper, false)
}

/// Insert or overwrite a weakly-tracked detached wrapper handle with explicit `in_group` flag.
pub(crate) fn cache_weak_wrapper_with_flags(
    vm: &mut Vm,
    key: WrapperCacheKey,
    wrapper: Handle,
    in_group: bool,
) -> EcmaResult<()> {
    let root = ensure_wrapper_cache(vm)?;
    if let Some(cache) = vm.host_data_mut::<EcmarWrapperCache>(root) {
        cache.insert_weak_with_group(key, wrapper, in_group);
        return Ok(());
    }
    let mut cache = EcmarWrapperCache::new();
    cache.insert_weak_with_group(key, wrapper, in_group);
    vm.set_host_data(root, Box::new(cache))
}

/// Outcome of promoting a single cached wrapper in place on connected insertion.
pub(crate) enum PromoteOutcome {
    /// No live cached wrapper exists for the key.
    Missing,
    /// Wrapper was already strongly rooted (or promoted); `Some(handle)` if it had a group edge.
    Detach(Handle),
    /// Wrapper is strongly rooted and had no `TreeGroup` / `WeakMap` edge.
    Done,
}

/// Promote a single cached wrapper for `key` to `FLAG_STRONG` in place with one slot lookup.
pub(crate) fn promote_cached_wrapper_in_place(vm: &mut Vm, key: WrapperCacheKey) -> PromoteOutcome {
    let Some(root) = vm.host_state::<WrapperCacheRoot>().copied() else {
        return PromoteOutcome::Missing;
    };
    let (handle, is_strong, in_group, can_promote) = {
        let Some(cache) = vm.host_data::<EcmarWrapperCache>(root.0) else {
            return PromoteOutcome::Missing;
        };
        let Some(entry) = cache.entry_ref(&key) else {
            return PromoteOutcome::Missing;
        };
        (
            entry.handle,
            entry.is_strong(),
            entry.is_in_group(),
            cache.len < MAX_ELEMENT_WRAPPERS,
        )
    };
    if is_strong {
        return if in_group {
            PromoteOutcome::Detach(handle)
        } else {
            PromoteOutcome::Done
        };
    }
    if !can_promote || !is_weak_wrapper_live(vm, key, handle) {
        return PromoteOutcome::Missing;
    }
    if let Some(cache) = vm.host_data_mut::<EcmarWrapperCache>(root.0)
        && let Some(entry) = cache.entry_mut(&key)
        && !entry.is_strong()
    {
        entry.flags |= FLAG_STRONG;
        entry.flags &= !FLAG_IN_GROUP;
        cache.len += 1;
        cache.weak_len -= 1;
    }
    if in_group {
        PromoteOutcome::Detach(handle)
    } else {
        PromoteOutcome::Done
    }
}

/// Move a cached wrapper for `key` from weak to strong in place.
pub(crate) fn promote_cached_wrapper(vm: &mut Vm, key: WrapperCacheKey) {
    let _ = promote_cached_wrapper_in_place(vm, key);
}

/// Batch-promote cached wrappers for `(slot, generation)` pairs in `doc_id` to `FLAG_STRONG`
/// in place. Returns `(grouped_keys, grouped_handles)` for entries that had `FLAG_IN_GROUP` set.
pub(crate) fn promote_cached_wrappers(
    vm: &mut Vm,
    doc_id: Option<u32>,
    keys: &[(u32, u32)],
) -> (Vec<(u32, u32)>, Vec<Handle>) {
    if keys.is_empty() {
        return (Vec::new(), Vec::new());
    }
    let Some(root) = vm.host_state::<WrapperCacheRoot>().copied() else {
        return (Vec::new(), Vec::new());
    };
    let (to_promote, grouped_keys, grouped_handles) = {
        let Some(cache) = vm.host_data::<EcmarWrapperCache>(root.0) else {
            return (Vec::new(), Vec::new());
        };
        let mut to_promote = Vec::new();
        let mut grouped_keys = Vec::new();
        let mut grouped_handles = Vec::new();
        let mut strong_len = cache.len;
        for &(slot, generation) in keys {
            let key = (doc_id, slot, generation);
            let Some(entry) = cache.entry_ref(&key) else {
                continue;
            };
            if entry.is_strong() {
                if entry.is_in_group() {
                    grouped_keys.push((slot, generation));
                    grouped_handles.push(entry.handle);
                }
                continue;
            }
            if strong_len >= MAX_ELEMENT_WRAPPERS {
                continue;
            }
            if is_weak_wrapper_live(vm, key, entry.handle) {
                let in_group = entry.is_in_group();
                to_promote.push(key);
                if in_group {
                    grouped_keys.push((slot, generation));
                    grouped_handles.push(entry.handle);
                }
                strong_len += 1;
            }
        }
        (to_promote, grouped_keys, grouped_handles)
    };
    if !to_promote.is_empty()
        && let Some(cache) = vm.host_data_mut::<EcmarWrapperCache>(root.0)
    {
        for key in to_promote {
            if let Some(entry) = cache.entry_mut(&key)
                && !entry.is_strong()
            {
                entry.flags |= FLAG_STRONG;
                entry.flags &= !FLAG_IN_GROUP;
                cache.len += 1;
                cache.weak_len -= 1;
            }
        }
    }
    (grouped_keys, grouped_handles)
}

/// Flip `FLAG_STRONG` off in place for `key`. Returns `Some((handle, in_group))` when a live
/// cached entry existed.
pub(crate) fn demote_cached_wrapper_in_place(
    vm: &mut Vm,
    key: WrapperCacheKey,
) -> Option<(Handle, bool)> {
    let root = vm.host_state::<WrapperCacheRoot>().copied()?;
    let (handle, in_group, was_strong) = {
        let cache = vm.host_data_mut::<EcmarWrapperCache>(root.0)?;
        let entry = cache.entry_mut(&key)?;
        let was_strong = entry.is_strong();
        if was_strong {
            entry.flags &= !FLAG_STRONG;
        }
        let result = (entry.handle, entry.is_in_group(), was_strong);
        if was_strong {
            cache.len -= 1;
            cache.weak_len += 1;
        }
        result
    };
    if !was_strong && !is_weak_wrapper_live(vm, key, handle) {
        return None;
    }
    Some((handle, in_group))
}

/// Move a cached wrapper for `key` from strong to weak in place.
pub(crate) fn demote_cached_wrapper(vm: &mut Vm, key: WrapperCacheKey) {
    let _ = demote_cached_wrapper_in_place(vm, key);
}

/// Sweep all dead entries from the weak subset and return their keys.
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
        for (idx, cell) in cache.main_slots.iter().enumerate() {
            if let Some(e) = *cell
                && !e.is_strong()
            {
                out.push(((None, idx as u32, e.generation), e.handle));
            }
        }
        for (doc_id, slots) in &cache.child_docs {
            for (idx, cell) in slots.iter().enumerate() {
                if let Some(e) = *cell
                    && !e.is_strong()
                {
                    out.push(((Some(*doc_id), idx as u32, e.generation), e.handle));
                }
            }
        }
        for (&key, e) in &cache.overflow {
            if !e.is_strong() {
                out.push((key, e.handle));
            }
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
