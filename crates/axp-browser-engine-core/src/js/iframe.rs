//! Same-origin `<iframe>` child browsing contexts for `ecmar`.
//!
//! Each child iframe owns an isolated [`SlabDom`] tree and URL inside [`DomBridgeState`],
//! a dedicated child `window`/`document` JS object pair inside the parent VM (preserving
//! cross-frame identity for `window.parent`, `window.top`, `contentWindow`, and
//! `contentDocument`), and an optional isolated [`ecmar::Realm`] stored inside
//! [`ChildRealmStore`] for sandboxed or realm-isolated evaluation.

use std::any::Any;
use std::collections::HashMap;

use ecmar::{EcmaResult, Handle, HostData, JsValue, Realm, Vm, VmConfig};

use crate::dom::{SlabDom, parse_html_chunked};
use crate::js::backend::JsLimits;
use crate::js::dom_bridge::{DomBridgeState, build_document_object_for, with_bridge};
use crate::js::ecmar_rt::{
    arg_str, define_accessor, define_method, define_stateless_accessor, define_stateless_method,
    get_prop, get_this_data, get_vm_data, install_host_data_object, js_str, js_undef, set_prop,
    set_vm_data, type_error,
};
use crate::js::element::{ElementHandle, make_element_object, require_live_handle};
use crate::js::gc_roots::{push_gc_root, restore_gc_roots, save_gc_roots};
use crate::js::iframe_lifecycle::{
    child_doc_close, child_doc_open, child_doc_write, child_doc_writeln,
    child_window_add_event_listener, child_window_dispatch_event, child_window_eval,
    child_window_remove_event_listener,
};
pub(crate) use crate::js::iframe_lifecycle::{
    dispatch_iframe_lifecycle_and_load, eval_child_script_in_context, record_child_listener,
};
use crate::js::iframe_nav::{build_child_location, reset_iframe_for_src, wrap_frame_window_proxy};

/// Minimal HTML document created synchronously for `about:blank` / src-less `<iframe>`s.
pub(crate) const ABOUT_BLANK_HTML: &str = "<!doctype html><html><head></head><body></body></html>";

/// Base offset for synthetic `doc_id`s assigned to nested `<iframe>` documents
/// so they never collide with top-level `SlabDom` slot indices.
pub(crate) const NESTED_DOC_ID_BASE: u32 = 0x8000_0000;

/// Isolated DOM tree and metadata for one same-origin child `<iframe>`.
#[derive(Debug, Clone)]
pub(crate) struct ChildFrameDoc {
    pub(crate) dom: SlabDom,
    pub(crate) url: String,
    pub(crate) generation: u32,
    pub(crate) loaded: bool,
    pub(crate) write_buf: String,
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

/// Resolve a JS `Document` (`DocumentHandle`) to the live document-root [`ElementHandle`].
#[must_use]
pub(crate) fn document_element_handle(vm: &Vm, this: JsValue) -> Option<ElementHandle> {
    let doc_id = get_this_data::<DocumentHandle>(vm, this)?.doc_id;
    with_target_dom(vm, doc_id, |dom, _, _| {
        let slot = dom.document_slot();
        dom.get(slot).map(|node| ElementHandle {
            slot,
            generation: node.generation,
            doc_id,
        })
    })
    .ok()
    .flatten()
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

/// Read the `doc_id` from a JS `document` receiver (`None` for the main document).
#[must_use]
pub(crate) fn read_doc_id(vm: &Vm, this: JsValue) -> Option<u32> {
    get_this_data::<DocumentHandle>(vm, this).and_then(|h| h.doc_id)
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

/// Execute `f` against `doc_id`'s [`SlabDom`] without swapping `state.active_doc`.
pub(crate) fn with_target_dom<R>(
    vm: &Vm,
    doc_id: Option<u32>,
    f: impl FnOnce(&SlabDom, &JsLimits, bool) -> R,
) -> EcmaResult<R> {
    with_bridge(vm, |state| {
        let dom = state.dom_for(doc_id)?;
        Some(f(dom, &state.limits, !state.child_frames.is_empty()))
    })?
    .ok_or_else(|| type_error("detached iframe document"))
}

/// Execute `f` mutably against `doc_id`'s [`SlabDom`] without swapping `state.active_doc`.
pub(crate) fn with_target_dom_mut<R>(
    vm: &Vm,
    doc_id: Option<u32>,
    f: impl FnOnce(&mut SlabDom, &mut bool, &JsLimits, bool) -> R,
) -> EcmaResult<R> {
    with_bridge(vm, |state| {
        let (dom, mutated, limits, has_frames) = state.target_dom_mut_parts(doc_id)?;
        Some(f(dom, mutated, limits, has_frames))
    })?
    .ok_or_else(|| type_error("detached iframe document"))
}

/// Execute `f` with `doc_id`'s [`SlabDom`] temporarily swapped into `state.dom`.
pub(crate) fn with_doc_dom<R>(
    vm: &Vm,
    doc_id: Option<u32>,
    f: impl FnOnce(&mut DomBridgeState) -> R,
) -> EcmaResult<R> {
    with_bridge(vm, |state| {
        if let Some(id) = doc_id
            && state.active_doc != Some(id)
            && !state.child_frames.contains_key(&id)
        {
            return None;
        }
        let prev = swap_active_doc(state, doc_id);
        let out = f(state);
        let _ = swap_active_doc(state, prev);
        Some(out)
    })?
    .ok_or_else(|| type_error("detached iframe document"))
}

/// Return `true` when `tag` is `"iframe"` (ASCII case-insensitive).
#[must_use]
pub(crate) fn is_iframe_tag(tag: &str) -> bool {
    tag.eq_ignore_ascii_case("iframe")
}

/// Attach `iframe` accessors (`contentWindow`, `contentDocument`, `onload`, `onerror`, `src`, `srcdoc`).
pub(crate) fn attach_iframe_accessors(vm: &mut Vm, obj: Handle) -> EcmaResult<()> {
    type Getter = Box<dyn FnMut(&mut Vm, JsValue, &[JsValue]) -> EcmaResult<JsValue>>;
    type Setter = Box<dyn FnMut(&mut Vm, JsValue, &[JsValue]) -> EcmaResult<JsValue>>;
    let ro: [(&str, Getter); 2] = [
        ("contentWindow", Box::new(element_get_content_window)),
        ("contentDocument", Box::new(element_get_content_document)),
    ];
    for (name, g) in ro {
        define_accessor(vm, obj, name, Some(g), None)?;
    }
    let rw: [(&str, Getter, Setter); 4] = [
        (
            "onload",
            Box::new(|vm, this, _| get_iframe_handler(vm, this, false)),
            Box::new(|vm, this, a| set_iframe_handler(vm, this, a, false)),
        ),
        (
            "onerror",
            Box::new(|vm, this, _| get_iframe_handler(vm, this, true)),
            Box::new(|vm, this, a| set_iframe_handler(vm, this, a, true)),
        ),
        (
            "src",
            Box::new(element_get_iframe_src),
            Box::new(element_set_iframe_src),
        ),
        (
            "srcdoc",
            Box::new(|vm, this, _| get_iframe_attr(vm, this, "srcdoc")),
            Box::new(element_set_iframe_srcdoc),
        ),
    ];
    for (name, g, s) in rw {
        define_accessor(vm, obj, name, Some(g), Some(s))?;
    }
    Ok(())
}

/// Return the cached child `Document` JS object for `(iframe_slot, generation)`.
pub(crate) fn get_or_create_child_document(
    vm: &mut Vm,
    iframe_slot: u32,
    generation: u32,
) -> EcmaResult<Handle> {
    let replaced = with_bridge(vm, |state| {
        ensure_child_frame_doc(state, iframe_slot, generation)
    })?;
    if replaced {
        crate::js::iframe_globals::cleanup_child_frame_state(vm, iframe_slot);
    }
    if let Some(store) = child_window_store(vm)
        && let Some((existing_gen, obj)) = store.documents.get(&iframe_slot)
        && *existing_gen == generation
    {
        return Ok(*obj);
    }
    let doc_obj = build_document_object_for(vm, Some(iframe_slot))?;
    define_stateless_method(
        vm,
        doc_obj,
        "importNode",
        crate::js::dom_ranges::document_import_node,
    )?;
    define_method(vm, doc_obj, "open", Box::new(child_doc_open))?;
    define_method(vm, doc_obj, "write", Box::new(child_doc_write))?;
    define_method(vm, doc_obj, "writeln", Box::new(child_doc_writeln))?;
    define_method(vm, doc_obj, "close", Box::new(child_doc_close))?;
    if let Some(store) = child_window_store_mut(vm) {
        store.documents.insert(iframe_slot, (generation, doc_obj));
    }
    Ok(doc_obj)
}

/// Standard Web APIs, timers, console, storage, and constructors inherited from root window.
const SHARED_WINDOW_PROPS: &str = "\
    console performance setTimeout clearTimeout setInterval clearInterval \
    requestAnimationFrame cancelAnimationFrame fetch XMLHttpRequest MutationObserver \
    ResizeObserver DOMException EventTarget Window Node Document DocumentFragment \
    ShadowRoot Text Comment Element HTMLElement SVGElement NodeList HTMLCollection \
    DOMTokenList CSSStyleDeclaration NamedNodeMap DOMParser localStorage sessionStorage \
    crypto URL URLSearchParams AbortController AbortSignal Headers Request Response Blob \
    Event CustomEvent KeyboardEvent MouseEvent InputEvent WheelEvent MessageChannel \
    WebAssembly navigator screen screenX screenY innerWidth innerHeight devicePixelRatio \
    matchMedia getComputedStyle getSelection atob btoa TextEncoder TextDecoder \
    queueMicrotask structuredClone scrollTo scrollBy scroll postMessage history Image \
    Path2D customElements CSSStyleSheet Worker alert confirm prompt IntersectionObserver \
    Object Array Function Symbol Promise Map Set WeakMap WeakSet Error TypeError \
    RangeError SyntaxError ReferenceError URIError EvalError Date RegExp Math JSON Number \
    String Boolean BigInt Proxy Reflect Uint8Array Int8Array Uint16Array Int16Array \
    Uint32Array Int32Array Float32Array Float64Array Uint8ClampedArray ArrayBuffer \
    DataView Intl parseInt parseFloat isNaN isFinite encodeURI decodeURI \
    encodeURIComponent decodeURIComponent NaN Infinity undefined";

/// Return the cached child `window` JS object for `(doc_id, generation)`.
pub(crate) fn get_or_create_child_window(
    vm: &mut Vm,
    doc_id: u32,
    generation: u32,
) -> EcmaResult<Handle> {
    let doc_obj = get_or_create_child_document(vm, doc_id, generation)?;
    if let Some(store) = child_window_store(vm)
        && let Some((existing_gen, obj)) = store.windows.get(&doc_id)
        && *existing_gen == generation
    {
        return Ok(*obj);
    }

    let (parent_doc_id, iframe_slot) = lookup_frame_origin(vm, doc_id);
    let root_window = vm
        .get_global("window")
        .and_then(|v| v.as_handle())
        .ok_or_else(|| type_error("root window missing"))?;
    let parent_window = if let Some(pid) = parent_doc_id {
        let pgen =
            with_bridge(vm, |st| st.child_frames.get(&pid).map(|c| c.generation))?.unwrap_or(0);
        get_or_create_child_window(vm, pid, pgen).unwrap_or(root_window)
    } else {
        root_window
    };
    let mark = save_gc_roots(vm);
    push_gc_root(vm, JsValue::from_handle(doc_obj));
    push_gc_root(vm, JsValue::from_handle(parent_window));
    let build_res = (|| -> EcmaResult<Handle> {
        let frame_el = make_element_object(
            ElementHandle {
                slot: iframe_slot,
                generation,
                doc_id: parent_doc_id,
            },
            vm,
        )?;
        push_gc_root(vm, JsValue::from_handle(frame_el));
        let location_obj =
            build_child_location(vm, doc_id, iframe_slot, generation, parent_doc_id)?;
        push_gc_root(vm, JsValue::from_handle(location_obj));

        let win_obj = install_host_data_object(
            vm,
            vm.object_proto(),
            ChildWindowHandle {
                iframe_slot,
                generation,
                doc_id,
                parent_doc_id,
                location: Some(location_obj),
            },
        )?;
        push_gc_root(vm, JsValue::from_handle(win_obj));
        define_method(vm, win_obj, "eval", Box::new(child_window_eval))?;
        define_method(
            vm,
            win_obj,
            "addEventListener",
            Box::new(child_window_add_event_listener),
        )?;
        define_method(
            vm,
            win_obj,
            "removeEventListener",
            Box::new(child_window_remove_event_listener),
        )?;
        define_method(
            vm,
            win_obj,
            "dispatchEvent",
            Box::new(child_window_dispatch_event),
        )?;

        for name in SHARED_WINDOW_PROPS.split_ascii_whitespace() {
            if let Ok(val) = get_prop(vm, root_window, name)
                && !val.is_undefined()
            {
                let _ = set_prop(vm, win_obj, name, val);
            }
        }

        let win_val = JsValue::from_handle(win_obj);
        let parent_proxy = wrap_frame_window_proxy(vm, parent_window, parent_doc_id)?;
        push_gc_root(vm, parent_proxy);
        let top_proxy = wrap_frame_window_proxy(vm, root_window, None)?;
        push_gc_root(vm, top_proxy);
        set_prop(vm, win_obj, "window", win_val)?;
        set_prop(vm, win_obj, "self", win_val)?;
        set_prop(vm, win_obj, "globalThis", win_val)?;
        set_prop(vm, win_obj, "parent", parent_proxy)?;
        set_prop(vm, win_obj, "top", top_proxy)?;
        set_prop(vm, win_obj, "document", JsValue::from_handle(doc_obj))?;
        define_stateless_accessor(
            vm,
            win_obj,
            "location",
            Some(child_window_get_location),
            Some(child_window_set_location),
        )?;
        set_prop(vm, win_obj, "frameElement", JsValue::from_handle(frame_el))?;

        if let Some(store) = child_window_store_mut(vm) {
            store.windows.insert(doc_id, (generation, win_obj));
        }
        Ok(win_obj)
    })();
    restore_gc_roots(vm, mark);
    build_res
}

fn child_window_get_location(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    Ok(get_this_data::<ChildWindowHandle>(vm, this)
        .and_then(|h| h.location)
        .map_or_else(js_undef, JsValue::from_handle))
}

fn child_window_set_location(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    if let Some(loc) = get_this_data::<ChildWindowHandle>(vm, this).and_then(|h| h.location) {
        return crate::js::iframe_nav::child_loc_set_href(vm, JsValue::from_handle(loc), args);
    }
    Ok(js_undef())
}

/// Property getter for `iframe.contentWindow`.
pub(crate) fn element_get_content_window(
    vm: &mut Vm,
    this: JsValue,
    _args: &[JsValue],
) -> EcmaResult<JsValue> {
    let h = require_live_handle(vm, this)?;
    let doc_id = resolve_child_doc_id(vm, h.doc_id, h.slot);
    let win = get_or_create_child_window(vm, doc_id, h.generation)?;
    wrap_frame_window_proxy(vm, win, Some(doc_id))
}

/// Property getter for `iframe.contentDocument`.
pub(crate) fn element_get_content_document(
    vm: &mut Vm,
    this: JsValue,
    _args: &[JsValue],
) -> EcmaResult<JsValue> {
    let h = require_live_handle(vm, this)?;
    let doc_id = resolve_child_doc_id(vm, h.doc_id, h.slot);
    let doc = get_or_create_child_document(vm, doc_id, h.generation)?;
    Ok(JsValue::from_handle(doc))
}

fn get_iframe_attr(vm: &mut Vm, this: JsValue, attr: &str) -> EcmaResult<JsValue> {
    let h = require_live_handle(vm, this)?;
    let val = with_target_dom(vm, h.doc_id, |dom, _, _| {
        dom.get_checked(h.slot, h.generation)
            .and_then(|n| n.attr(attr))
            .unwrap_or_default()
            .to_owned()
    })?;
    js_str(vm, &val)
}

fn get_iframe_handler(vm: &mut Vm, this: JsValue, is_error: bool) -> EcmaResult<JsValue> {
    let h = require_live_handle(vm, this)?;
    let doc_id = resolve_child_doc_id(vm, h.doc_id, h.slot);
    if let Some(store) = child_window_store(vm) {
        let map = if is_error {
            &store.onerror_handlers
        } else {
            &store.onload_handlers
        };
        if let Some((g, cb)) = map.get(&doc_id)
            && *g == h.generation
        {
            return Ok(*cb);
        }
    }
    Ok(JsValue::null())
}

fn set_iframe_handler(
    vm: &mut Vm,
    this: JsValue,
    args: &[JsValue],
    is_error: bool,
) -> EcmaResult<JsValue> {
    let h = require_live_handle(vm, this)?;
    let doc_id = resolve_child_doc_id(vm, h.doc_id, h.slot);
    let val = args.first().copied().unwrap_or_else(JsValue::undefined);
    if let Some(store) = child_window_store_mut(vm) {
        let map = if is_error {
            &mut store.onerror_handlers
        } else {
            &mut store.onload_handlers
        };
        if !val.is_nullish() {
            map.insert(doc_id, (h.generation, val));
        } else {
            map.remove(&doc_id);
        }
    }
    Ok(JsValue::undefined())
}

/// Property getter for `iframe.src`.
pub(crate) fn element_get_iframe_src(
    vm: &mut Vm,
    this: JsValue,
    _args: &[JsValue],
) -> EcmaResult<JsValue> {
    get_iframe_attr(vm, this, "src")
}

fn set_iframe_attr(vm: &mut Vm, h: &ElementHandle, attr: &str, value: &str) -> EcmaResult<()> {
    with_target_dom_mut(vm, h.doc_id, |dom, mutated, _, _| {
        if let Some(n) = dom.get_mut(h.slot)
            && n.generation == h.generation
        {
            n.set_attr(attr, value.to_owned());
            *mutated = true;
        }
    })
}

/// Property setter for `iframe.src`.
pub(crate) fn element_set_iframe_src(
    vm: &mut Vm,
    this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    let h = require_live_handle(vm, this)?;
    let value = arg_str(vm, args, 0);
    let doc_id = resolve_child_doc_id(vm, h.doc_id, h.slot);
    set_iframe_attr(vm, &h, "src", &value)?;
    reset_iframe_for_src(vm, doc_id, h.generation, &value)?;
    Ok(JsValue::undefined())
}

/// Property setter for `iframe.srcdoc`.
pub(crate) fn element_set_iframe_srcdoc(
    vm: &mut Vm,
    this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    let h = require_live_handle(vm, this)?;
    let value = arg_str(vm, args, 0);
    let doc_id = resolve_child_doc_id(vm, h.doc_id, h.slot);
    set_iframe_attr(vm, &h, "srcdoc", &value)?;
    let parsed = parse_html_chunked(&value);
    crate::js::iframe_globals::cleanup_child_frame_state(vm, doc_id);
    with_bridge(vm, |st| {
        let _ = ensure_child_frame_doc(st, doc_id, h.generation);
        if let Some(child) = st.child_frames.get_mut(&doc_id) {
            child.loaded = false;
            child.write_buf.clear();
            if st.active_doc == Some(doc_id) {
                st.dom = parsed;
            } else {
                child.dom = parsed;
            }
            st.dom_mutated = true;
        }
    })?;
    if let Some(store) = child_window_store_mut(vm) {
        store.executed_script_counts.remove(&(doc_id, h.generation));
    }
    Ok(JsValue::undefined())
}

/// Update a child `<iframe>`'s `src` attribute and reset its document for navigation.
pub(crate) fn navigate_child_iframe(vm: &mut Vm, this: JsValue, valid_url: &str) -> EcmaResult<()> {
    let Some(h) = get_this_data::<ChildWindowHandle>(vm, this).copied() else {
        return Ok(());
    };
    let _ = with_target_dom_mut(vm, h.parent_doc_id, |dom, mutated, _, _| {
        if let Some(n) = dom.get_mut(h.iframe_slot)
            && n.generation == h.generation
        {
            n.set_attr("src", valid_url.to_owned());
            *mutated = true;
        }
    });
    reset_iframe_for_src(vm, h.doc_id, h.generation, valid_url)?;
    Ok(())
}
