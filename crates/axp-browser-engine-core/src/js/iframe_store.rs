//! Child `<iframe>` document handles, GC-rooted window/listener store, and doc switching.

use std::any::Any;
use std::collections::HashMap;

use ecmar::{EcmaResult, Handle, HostData, JsValue, Realm, Vm, VmConfig};

use crate::dom::{SlabDom, parse_html_chunked};
use crate::js::dom_bridge::DomBridgeState;
use crate::js::ecmar_rt::{get_vm_data, set_vm_data, type_error};

/// Minimal HTML document created synchronously for `about:blank` / src-less `<iframe>`s.
pub(crate) const ABOUT_BLANK_HTML: &str = "<!doctype html><html><head></head><body></body></html>";

/// Base offset for synthetic `doc_id`s assigned to nested `<iframe>` documents
/// so they never collide with top-level `SlabDom` slot indices.
pub(crate) const NESTED_DOC_ID_BASE: u32 = 0x8000_0000;

/// Isolated DOM tree and metadata for one child `<iframe>`.
#[derive(Debug, Clone)]
pub(crate) struct ChildFrameDoc {
    pub(crate) dom: SlabDom,
    pub(crate) url: String,
    pub(crate) generation: u32,
    pub(crate) loaded: bool,
    pub(crate) write_buf: String,
    pub(crate) opaque_origin: bool,
    pub(crate) allow_scripts: bool,
    pub(crate) inherited_origin_url: Option<String>,
}

impl ChildFrameDoc {
    /// Construct an empty `about:blank` child document bound to `generation`.
    pub(crate) fn about_blank(generation: u32) -> Self {
        Self {
            dom: parse_html_chunked(ABOUT_BLANK_HTML),
            url: "about:blank".to_owned(),
            generation,
            loaded: false,
            write_buf: String::new(),
            opaque_origin: false,
            allow_scripts: true,
            inherited_origin_url: None,
        }
    }
}

/// Native object data attached to every JS `document` object identifying which
/// document tree (`None` = main document, `Some(slot)` = child iframe slot) it owns.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct DocumentHandle {
    pub(crate) doc_id: Option<u32>,
}

impl HostData for DocumentHandle {
    fn as_any(&self) -> &dyn Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }
}

/// Native object data attached to every child `window` and `location` object.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ChildWindowHandle {
    pub(crate) iframe_slot: u32,
    pub(crate) generation: u32,
    pub(crate) doc_id: u32,
    pub(crate) parent_doc_id: Option<u32>,
    /// GC-traced child `location` object owned by this child `window` (`None` on `location` itself).
    pub(crate) location: Option<Handle>,
}

impl HostData for ChildWindowHandle {
    fn as_any(&self) -> &dyn Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }

    fn trace(&self, visitor: &mut dyn FnMut(JsValue)) {
        if let Some(loc) = self.location {
            visitor(JsValue::from_handle(loc));
        }
    }
}

/// Per-child-iframe lifecycle listener entry stored inside [`ChildWindowStore`].
#[derive(Clone)]
pub(crate) struct ChildListener {
    pub(crate) is_document: bool,
    pub(crate) event_type: String,
    pub(crate) callback: JsValue,
}

/// Global property name keeping [`ChildWindowStore`] rooted in mark-sweep GC.
const CHILD_WINDOW_STORE_GLOBAL: &str = "__axp_child_window_store";

/// Cached heap handle pointing to the VM's GC-rooted [`ChildWindowStore`].
struct ChildWindowStoreRoot(Handle);

impl HostData for ChildWindowStore {
    fn as_any(&self) -> &dyn Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }

    fn trace(&self, visitor: &mut dyn FnMut(JsValue)) {
        for &(_, h) in self.windows.values() {
            visitor(JsValue::from_handle(h));
        }
        for &(_, h) in self.window_proxies.values() {
            visitor(JsValue::from_handle(h));
        }
        for &(_, h) in self.documents.values() {
            visitor(JsValue::from_handle(h));
        }
        for &(_, val) in self.onload_handlers.values() {
            visitor(val);
        }
        for &(_, val) in self.onerror_handlers.values() {
            visitor(val);
        }
        for entries in self.listeners.values() {
            for entry in entries {
                visitor(entry.callback);
            }
        }
        for globals in self.owned_globals.values() {
            for val in globals.values().flatten() {
                visitor(*val);
            }
        }
    }
}

/// Ensure the VM owns a GC-rooted [`ChildWindowStore`] handle and return it.
pub(crate) fn ensure_child_window_store_root(vm: &mut Vm) -> Option<Handle> {
    if let Some(root) = get_vm_data::<ChildWindowStoreRoot>(vm) {
        return Some(root.0);
    }
    let holder = vm.heap.alloc_object(None).ok()?;
    vm.set_host_data(holder, Box::new(ChildWindowStore::default()))
        .ok()?;
    vm.set_global(CHILD_WINDOW_STORE_GLOBAL, JsValue::from_handle(holder));
    set_vm_data(vm, ChildWindowStoreRoot(holder));
    Some(holder)
}

/// Borrow the GC-rooted [`ChildWindowStore`] from `vm`.
#[must_use]
pub(crate) fn child_window_store(vm: &Vm) -> Option<&ChildWindowStore> {
    let root = get_vm_data::<ChildWindowStoreRoot>(vm)?;
    vm.host_data::<ChildWindowStore>(root.0)
}

/// Mutably borrow the GC-rooted [`ChildWindowStore`] from `vm`, initializing it if absent.
#[must_use]
pub(crate) fn child_window_store_mut(vm: &mut Vm) -> Option<&mut ChildWindowStore> {
    let root = ensure_child_window_store_root(vm)?;
    vm.host_data_mut::<ChildWindowStore>(root)
}

/// Registry of child `window`, `document`, `onload` handlers, and listeners.
///
/// Stored on a GC-rooted global handle (`__axp_child_window_store`) so mark-sweep GC
/// traces all live child frame objects and listener callbacks.
#[derive(Default)]
pub(crate) struct ChildWindowStore {
    pub(crate) windows: HashMap<u32, (u32, Handle)>,
    pub(crate) window_proxies: HashMap<u32, (u32, Handle)>,
    pub(crate) documents: HashMap<u32, (u32, Handle)>,
    pub(crate) onload_handlers: HashMap<u32, (u32, JsValue)>,
    pub(crate) onerror_handlers: HashMap<u32, (u32, JsValue)>,
    pub(crate) listeners: HashMap<(u32, u32), Vec<ChildListener>>,
    /// Maps `(parent_doc_id, iframe_slot)` to a collision-free synthetic `doc_id`.
    pub(crate) nested_ids: HashMap<(u32, u32), u32>,
    /// Monotonic counter for allocating collision-free nested iframe `doc_id`s.
    pub(crate) next_nested_id: u32,
    /// Maps synthetic `createHTMLDocument()` `doc_id`s to their creator's `active_doc`.
    pub(crate) synthetic_doc_owners: HashMap<u32, Option<u32>>,
    /// Reverse map from `doc_id` to `(parent_doc_id, iframe_slot)`.
    pub(crate) frame_origins: HashMap<u32, (Option<u32>, u32)>,
    /// Count of `<script>` elements already executed per `(doc_id, generation)` via `document.write`.
    pub(crate) executed_script_counts: HashMap<(u32, u32), usize>,
    /// Parent-VM globals written by each live child iframe (`doc_id -> { key -> original parent value }`),
    /// restored or cleared when the child iframe navigates or is torn down.
    pub(crate) owned_globals: HashMap<u32, HashMap<String, Option<JsValue>>>,
}

/// Store of isolated per-iframe [`ecmar::Realm`] instances kept on the actor thread.
///
/// Lives outside `TurnState` so `TurnState` remains strictly `Send`.
#[derive(Default)]
pub(crate) struct ChildRealmStore {
    realms: HashMap<u32, (u32, Realm)>,
}

impl ChildRealmStore {
    /// Get or lazily allocate an isolated [`Realm`] for `(doc_id, generation)`.
    #[allow(dead_code)]
    pub(crate) fn get_or_create(
        &mut self,
        doc_id: u32,
        generation: u32,
        config: VmConfig,
    ) -> EcmaResult<&mut Realm> {
        let needs_new = self
            .realms
            .get(&doc_id)
            .is_none_or(|(g, _)| *g != generation);
        if needs_new {
            let realm = Realm::with_config(config)?;
            self.realms.insert(doc_id, (generation, realm));
        }
        self.realms
            .get_mut(&doc_id)
            .map(|(_, r)| r)
            .ok_or_else(|| type_error("child iframe realm missing"))
    }
}

/// Resolve the collision-free `doc_id` for an `<iframe>` at `(parent_doc_id, iframe_slot)`.
pub(crate) fn resolve_child_doc_id(
    vm: &mut Vm,
    parent_doc_id: Option<u32>,
    iframe_slot: u32,
) -> u32 {
    let Some(parent_id) = parent_doc_id else {
        return iframe_slot;
    };
    let Some(store) = child_window_store_mut(vm) else {
        return NESTED_DOC_ID_BASE | iframe_slot;
    };
    let doc_id = if let Some(&existing) = store.nested_ids.get(&(parent_id, iframe_slot)) {
        existing
    } else {
        let next = NESTED_DOC_ID_BASE.wrapping_add(store.next_nested_id);
        store.next_nested_id = store.next_nested_id.wrapping_add(1);
        store.nested_ids.insert((parent_id, iframe_slot), next);
        next
    };
    store
        .frame_origins
        .insert(doc_id, (Some(parent_id), iframe_slot));
    doc_id
}

/// Look up `(parent_doc_id, iframe_slot)` for a previously resolved child `doc_id`.
#[must_use]
pub(crate) fn lookup_frame_origin(vm: &Vm, doc_id: u32) -> (Option<u32>, u32) {
    child_window_store(vm)
        .and_then(|store| store.frame_origins.get(&doc_id).copied())
        .unwrap_or((None, doc_id))
}

/// Ensure `state.child_frames` has a live [`ChildFrameDoc`] for `(iframe_slot, generation)`.
///
/// Returns `true` when an existing entry with a different generation was replaced.
pub(crate) fn ensure_child_frame_doc(
    state: &mut DomBridgeState,
    iframe_slot: u32,
    generation: u32,
) -> bool {
    let replaced = state
        .child_frames
        .get(&iframe_slot)
        .is_some_and(|c| c.generation != generation);
    if replaced || !state.child_frames.contains_key(&iframe_slot) {
        state
            .child_frames
            .insert(iframe_slot, ChildFrameDoc::about_blank(generation));
    }
    replaced
}

/// Swap `state.active_doc` to `target`, exchanging `state.dom` with the child document slab.
pub(crate) fn swap_active_doc(state: &mut DomBridgeState, target: Option<u32>) -> Option<u32> {
    let prev = state.active_doc;
    if prev == target {
        return prev;
    }
    if let Some(prev_id) = prev
        && let Some(child) = state.child_frames.get_mut(&prev_id)
    {
        std::mem::swap(&mut state.dom, &mut child.dom);
    }
    if let Some(next_id) = target
        && let Some(child) = state.child_frames.get_mut(&next_id)
    {
        std::mem::swap(&mut state.dom, &mut child.dom);
    }
    state.active_doc = target;
    prev
}
