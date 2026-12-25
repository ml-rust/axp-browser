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

type SlotTable = Vec<Option<(u32, Handle)>>;

/// GC-traced cache mapping DOM wrapper keys to live `ecmar` object handles.
///
/// Every cached [`Handle`] is visited during [`HostData::trace`] so mark-sweep GC
/// keeps wrapper objects and their attached user properties alive.
#[derive(Default)]
pub struct EcmarWrapperCache {
    main_slots: SlotTable,
    pub(super) child_docs: Vec<(u32, SlotTable)>,
    overflow: HashMap<WrapperCacheKey, Handle>,
    len: usize,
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

    /// Look up a cached wrapper handle by key.
    #[must_use]
    pub fn get(&self, key: &WrapperCacheKey) -> Option<Handle> {
        let &(doc_id, slot, generation) = key;
        if (slot as usize) >= MAX_ELEMENT_WRAPPERS {
            return self.overflow.get(key).copied();
        }
        let slots = match doc_id {
            None => &self.main_slots,
            Some(id) => &self.child_docs.iter().find(|(d, _)| *d == id)?.1,
        };
        let (g, h) = slots.get(slot as usize)?.as_ref()?;
        (*g == generation).then_some(*h)
    }

    /// Store or overwrite a cached wrapper handle.
    pub fn insert(&mut self, key: WrapperCacheKey, handle: Handle) {
        let (doc_id, slot, generation) = key;
        let idx = slot as usize;
        if idx >= MAX_ELEMENT_WRAPPERS {
            self.len += usize::from(self.overflow.insert(key, handle).is_none());
            return;
        }
        let Some(slots) = self.doc_slots_mut(doc_id, true) else {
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
        self.len += added;
    }

    /// Remove a cached wrapper handle by exact key.
    pub fn remove(&mut self, key: &WrapperCacheKey) -> Option<Handle> {
        let &(doc_id, slot, generation) = key;
        if (slot as usize) >= MAX_ELEMENT_WRAPPERS {
            return self.overflow.remove(key).inspect(|_| self.len -= 1);
        }
        let entry = self.doc_slots_mut(doc_id, false)?.get_mut(slot as usize)?;
        let (_, h) = entry.take_if(|(g, _)| *g == generation)?;
        self.len -= 1;
        Some(h)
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
    }

    /// Remove all entries from the cache.
    pub fn clear(&mut self) {
        self.main_slots.clear();
        self.child_docs.clear();
        self.overflow.clear();
        self.len = 0;
    }

    /// Return the number of cached wrapper entries.
    #[must_use]
    pub fn len(&self) -> usize {
        self.len
    }

    /// Return `true` when the cache contains no entries.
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

/// Return a cached wrapper handle for `key`, if present.
#[must_use]
pub fn get_cached_wrapper(vm: &Vm, key: WrapperCacheKey) -> Option<Handle> {
    let root = vm.host_state::<WrapperCacheRoot>()?;
    vm.host_data::<EcmarWrapperCache>(root.0)?.get(&key)
}

/// Return `true` when `(doc_id, slot, generation)` has a cached JS wrapper.
#[must_use]
pub(crate) fn has_cached_wrapper(vm: &Vm, doc_id: Option<u32>, slot: u32, generation: u32) -> bool {
    get_cached_wrapper(vm, (doc_id, slot, generation)).is_some()
}

/// Insert or overwrite a wrapper handle for `key` in the VM's wrapper cache.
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
