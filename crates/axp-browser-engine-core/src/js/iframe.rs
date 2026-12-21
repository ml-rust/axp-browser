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
use url::Url;

use crate::dom::{SlabDom, parse_html_chunked};
use crate::js::dom_bridge::{DomBridgeState, build_document_object_for, with_bridge};
use crate::js::ecmar_rt::{
    arg_str, define_accessor, define_method, get_prop, get_this_data, get_vm_data, get_vm_data_mut,
    install_host_data_object, js_str, set_prop, type_error,
};
use crate::js::element::{ElementHandle, make_element_object, require_live_handle};
use crate::js::iframe_lifecycle::{
    child_doc_close, child_doc_open, child_doc_write, child_window_add_event_listener,
    child_window_dispatch_event, child_window_eval, child_window_remove_event_listener,
    wrap_frame_window_proxy,
};
pub(crate) use crate::js::iframe_lifecycle::{
    dispatch_iframe_lifecycle_and_load, eval_child_script_in_context, record_child_listener,
};
use crate::js::location::{compute_next_hash, compute_next_href, compute_next_search};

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

/// Native object data attached to every child `window` and `location` object.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ChildWindowHandle {
    pub(crate) iframe_slot: u32,
    pub(crate) generation: u32,
    pub(crate) doc_id: u32,
    pub(crate) parent_doc_id: Option<u32>,
}

impl HostData for ChildWindowHandle {
    fn as_any(&self) -> &dyn Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }
}

/// Per-child-iframe lifecycle listener entry stored inside [`ChildWindowStore`].
#[derive(Clone)]
pub(crate) struct ChildListener {
    pub(crate) is_document: bool,
    pub(crate) event_type: String,
    pub(crate) callback: JsValue,
}

/// Registry of child `window`, `document`, `onload` handlers, and listeners.
///
/// Stored inside `Vm` host state; all handles are rooted in `vm.globals` when created
/// so mark-sweep GC keeps live child frame objects alive.
#[derive(Default)]
pub(crate) struct ChildWindowStore {
    pub(crate) windows: HashMap<u32, (u32, Handle)>,
    pub(crate) documents: HashMap<u32, (u32, Handle)>,
    pub(crate) onload_handlers: HashMap<u32, (u32, JsValue)>,
    pub(crate) listeners: HashMap<(u32, u32), Vec<ChildListener>>,
    /// Maps `(parent_doc_id, iframe_slot)` to a collision-free synthetic `doc_id`.
    pub(crate) nested_ids: HashMap<(u32, u32), u32>,
    /// Reverse map from `doc_id` to `(parent_doc_id, iframe_slot)`.
    pub(crate) frame_origins: HashMap<u32, (Option<u32>, u32)>,
    /// Count of `<script>` elements already executed per `(doc_id, generation)` via `document.write`.
    pub(crate) executed_script_counts: HashMap<(u32, u32), usize>,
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
    let Some(store) = get_vm_data_mut::<ChildWindowStore>(vm) else {
        return NESTED_DOC_ID_BASE | iframe_slot;
    };
    let doc_id = if let Some(&existing) = store.nested_ids.get(&(parent_id, iframe_slot)) {
        existing
    } else {
        let next = NESTED_DOC_ID_BASE.wrapping_add(store.nested_ids.len() as u32);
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
    get_vm_data::<ChildWindowStore>(vm)
        .and_then(|store| store.frame_origins.get(&doc_id).copied())
        .unwrap_or((None, doc_id))
}

/// Read the `doc_id` from a JS `document` receiver (`None` for the main document).
#[must_use]
pub(crate) fn read_doc_id(vm: &Vm, this: JsValue) -> Option<u32> {
    get_this_data::<DocumentHandle>(vm, this).and_then(|h| h.doc_id)
}

/// Ensure `state.child_frames` has a live [`ChildFrameDoc`] for `(iframe_slot, generation)`.
pub(crate) fn ensure_child_frame_doc(
    state: &mut DomBridgeState,
    iframe_slot: u32,
    generation: u32,
) {
    let needs_reset = state
        .child_frames
        .get(&iframe_slot)
        .is_none_or(|c| c.generation != generation);
    if needs_reset {
        state
            .child_frames
            .insert(iframe_slot, ChildFrameDoc::about_blank(generation));
    }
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

/// Attach `iframe`-specific accessors (`contentWindow`, `contentDocument`, `onload`, `src`).
pub(crate) fn attach_iframe_accessors(vm: &mut Vm, obj: Handle) -> EcmaResult<()> {
    define_accessor(
        vm,
        obj,
        "contentWindow",
        Some(Box::new(element_get_content_window)),
        None,
    )?;
    define_accessor(
        vm,
        obj,
        "contentDocument",
        Some(Box::new(element_get_content_document)),
        None,
    )?;
    define_accessor(
        vm,
        obj,
        "onload",
        Some(Box::new(element_get_iframe_onload)),
        Some(Box::new(element_set_iframe_onload)),
    )?;
    define_accessor(
        vm,
        obj,
        "src",
        Some(Box::new(element_get_iframe_src)),
        Some(Box::new(element_set_iframe_src)),
    )?;
    Ok(())
}

/// Return the cached child `Document` JS object for `(iframe_slot, generation)`.
pub(crate) fn get_or_create_child_document(
    vm: &mut Vm,
    iframe_slot: u32,
    generation: u32,
) -> EcmaResult<Handle> {
    with_bridge(vm, |state| {
        ensure_child_frame_doc(state, iframe_slot, generation);
    })?;
    if let Some(store) = get_vm_data::<ChildWindowStore>(vm)
        && let Some((existing_gen, obj)) = store.documents.get(&iframe_slot)
        && *existing_gen == generation
    {
        return Ok(*obj);
    }
    let doc_obj = build_document_object_for(vm, Some(iframe_slot))?;
    define_method(vm, doc_obj, "open", Box::new(child_doc_open))?;
    define_method(vm, doc_obj, "write", Box::new(child_doc_write))?;
    define_method(vm, doc_obj, "close", Box::new(child_doc_close))?;
    vm.set_global(
        format!("__axp_iframe_doc_{iframe_slot}_{generation}"),
        JsValue::from_handle(doc_obj),
    );
    if let Some(store) = get_vm_data_mut::<ChildWindowStore>(vm) {
        store.documents.insert(iframe_slot, (generation, doc_obj));
    }
    Ok(doc_obj)
}

/// Standard Web APIs, timers, console, storage, and constructors inherited from root window.
const SHARED_WINDOW_PROPS: &[&str] = &[
    "console",
    "performance",
    "setTimeout",
    "clearTimeout",
    "setInterval",
    "clearInterval",
    "requestAnimationFrame",
    "cancelAnimationFrame",
    "fetch",
    "XMLHttpRequest",
    "MutationObserver",
    "ResizeObserver",
    "DOMException",
    "EventTarget",
    "Window",
    "Node",
    "Document",
    "DocumentFragment",
    "ShadowRoot",
    "Text",
    "Comment",
    "Element",
    "HTMLElement",
    "SVGElement",
    "NodeList",
    "HTMLCollection",
    "DOMTokenList",
    "CSSStyleDeclaration",
    "NamedNodeMap",
    "DOMParser",
    "localStorage",
    "sessionStorage",
    "crypto",
    "URL",
    "URLSearchParams",
    "AbortController",
    "AbortSignal",
    "Headers",
    "Request",
    "Response",
    "Blob",
    "Event",
    "CustomEvent",
    "KeyboardEvent",
    "MouseEvent",
    "InputEvent",
    "WheelEvent",
    "MessageChannel",
    "WebAssembly",
    "navigator",
    "screen",
    "screenX",
    "screenY",
    "innerWidth",
    "innerHeight",
    "devicePixelRatio",
    "matchMedia",
    "getComputedStyle",
    "atob",
    "btoa",
    "TextEncoder",
    "TextDecoder",
    "queueMicrotask",
    "structuredClone",
    "scrollTo",
    "postMessage",
    "history",
    "Image",
    "Path2D",
    "customElements",
    "CSSStyleSheet",
    "Worker",
];

/// Return the cached child `window` JS object for `(doc_id, generation)`.
pub(crate) fn get_or_create_child_window(
    vm: &mut Vm,
    doc_id: u32,
    generation: u32,
) -> EcmaResult<Handle> {
    let doc_obj = get_or_create_child_document(vm, doc_id, generation)?;
    if let Some(store) = get_vm_data::<ChildWindowStore>(vm)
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
    let frame_el = make_element_object(
        ElementHandle {
            slot: iframe_slot,
            generation,
            doc_id: parent_doc_id,
        },
        vm,
    )?;
    let location_obj = build_child_location(vm, doc_id, iframe_slot, generation, parent_doc_id)?;

    let win_obj = install_host_data_object(
        vm,
        vm.object_proto(),
        ChildWindowHandle {
            iframe_slot,
            generation,
            doc_id,
            parent_doc_id,
        },
    )?;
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

    for name in SHARED_WINDOW_PROPS {
        if let Ok(val) = get_prop(vm, root_window, name)
            && !val.is_undefined()
        {
            let _ = set_prop(vm, win_obj, name, val);
        }
    }

    let win_val = JsValue::from_handle(win_obj);
    let parent_proxy = wrap_frame_window_proxy(vm, parent_window, parent_doc_id)?;
    let top_proxy = wrap_frame_window_proxy(vm, root_window, None)?;
    set_prop(vm, win_obj, "window", win_val)?;
    set_prop(vm, win_obj, "self", win_val)?;
    set_prop(vm, win_obj, "globalThis", win_val)?;
    set_prop(vm, win_obj, "parent", parent_proxy)?;
    set_prop(vm, win_obj, "top", top_proxy)?;
    set_prop(vm, win_obj, "document", JsValue::from_handle(doc_obj))?;
    set_prop(vm, win_obj, "location", JsValue::from_handle(location_obj))?;
    set_prop(vm, win_obj, "frameElement", JsValue::from_handle(frame_el))?;

    vm.set_global(format!("__axp_iframe_win_{doc_id}_{generation}"), win_val);
    if let Some(store) = get_vm_data_mut::<ChildWindowStore>(vm) {
        store.windows.insert(doc_id, (generation, win_obj));
    }
    Ok(win_obj)
}

fn build_child_location(
    vm: &mut Vm,
    doc_id: u32,
    iframe_slot: u32,
    generation: u32,
    parent_doc_id: Option<u32>,
) -> EcmaResult<Handle> {
    let loc = install_host_data_object(
        vm,
        vm.object_proto(),
        ChildWindowHandle {
            iframe_slot,
            generation,
            doc_id,
            parent_doc_id,
        },
    )?;
    define_accessor(
        vm,
        loc,
        "href",
        Some(Box::new(child_loc_href)),
        Some(Box::new(child_loc_set_href)),
    )?;
    define_accessor(
        vm,
        loc,
        "protocol",
        Some(Box::new(child_loc_protocol)),
        None,
    )?;
    define_accessor(vm, loc, "host", Some(Box::new(child_loc_host)), None)?;
    define_accessor(
        vm,
        loc,
        "hostname",
        Some(Box::new(child_loc_hostname)),
        None,
    )?;
    define_accessor(vm, loc, "port", Some(Box::new(child_loc_port)), None)?;
    define_accessor(
        vm,
        loc,
        "pathname",
        Some(Box::new(child_loc_pathname)),
        None,
    )?;
    define_accessor(
        vm,
        loc,
        "search",
        Some(Box::new(child_loc_search)),
        Some(Box::new(child_loc_set_search)),
    )?;
    define_accessor(
        vm,
        loc,
        "hash",
        Some(Box::new(child_loc_hash)),
        Some(Box::new(child_loc_set_hash)),
    )?;
    define_accessor(vm, loc, "origin", Some(Box::new(child_loc_origin)), None)?;
    define_method(vm, loc, "toString", Box::new(child_loc_href))?;
    define_method(vm, loc, "assign", Box::new(child_loc_set_href))?;
    define_method(vm, loc, "replace", Box::new(child_loc_set_href))?;
    define_method(vm, loc, "reload", Box::new(child_loc_reload))?;
    Ok(loc)
}

fn read_child_loc_url(vm: &Vm, this: JsValue) -> String {
    get_this_data::<ChildWindowHandle>(vm, this)
        .and_then(|h| {
            with_bridge(vm, |st| {
                st.child_frames.get(&h.doc_id).map(|c| c.url.clone())
            })
            .ok()
            .flatten()
        })
        .unwrap_or_else(|| "about:blank".to_owned())
}

fn write_child_loc_url(vm: &Vm, this: JsValue, next: String) {
    if let Some(id) = get_this_data::<ChildWindowHandle>(vm, this).map(|h| h.doc_id) {
        let _ = with_bridge(vm, |st| {
            if let Some(frame) = st.child_frames.get_mut(&id) {
                frame.url = next;
            }
        });
    }
}

fn child_loc_part(
    vm: &mut Vm,
    this: JsValue,
    f: impl FnOnce(Url) -> String,
) -> EcmaResult<JsValue> {
    let u = read_child_loc_url(vm, this);
    let part = Url::parse(&u).map_or_else(|_| String::new(), f);
    js_str(vm, &part)
}

fn child_loc_href(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let u = read_child_loc_url(vm, this);
    let s = Url::parse(&u).map_or(u, |p| p.to_string());
    js_str(vm, &s)
}

fn child_loc_set_href(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let raw = arg_str(vm, args, 0);
    let next = compute_next_href(&read_child_loc_url(vm, this), raw);
    write_child_loc_url(vm, this, next);
    Ok(JsValue::undefined())
}

fn child_loc_set_search(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let raw = arg_str(vm, args, 0);
    let next = compute_next_search(&read_child_loc_url(vm, this), &raw);
    write_child_loc_url(vm, this, next);
    Ok(JsValue::undefined())
}

fn child_loc_set_hash(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let raw = arg_str(vm, args, 0);
    let next = compute_next_hash(&read_child_loc_url(vm, this), &raw);
    write_child_loc_url(vm, this, next);
    Ok(JsValue::undefined())
}

fn child_loc_reload(_vm: &mut Vm, _this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    Ok(JsValue::undefined())
}

fn child_loc_protocol(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    child_loc_part(vm, this, |p| format!("{}:", p.scheme()))
}

fn child_loc_host(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    child_loc_part(vm, this, |p| {
        let Some(h) = p.host_str() else {
            return String::new();
        };
        p.port()
            .map_or_else(|| h.to_owned(), |pt| format!("{h}:{pt}"))
    })
}

fn child_loc_hostname(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    child_loc_part(vm, this, |p| p.host_str().unwrap_or_default().to_owned())
}

fn child_loc_port(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    child_loc_part(vm, this, |p| {
        p.port().map(|v| v.to_string()).unwrap_or_default()
    })
}

fn child_loc_pathname(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    child_loc_part(vm, this, |p| p.path().to_owned())
}

fn child_loc_search(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    child_loc_part(vm, this, |p| {
        p.query()
            .filter(|q| !q.is_empty())
            .map(|q| format!("?{q}"))
            .unwrap_or_default()
    })
}

fn child_loc_hash(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    child_loc_part(vm, this, |p| {
        p.fragment()
            .filter(|f| !f.is_empty())
            .map(|f| format!("#{f}"))
            .unwrap_or_default()
    })
}

fn child_loc_origin(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    child_loc_part(vm, this, |p| p.origin().ascii_serialization())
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
    Ok(JsValue::from_handle(win))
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

/// Property getter for `iframe.src`.
pub(crate) fn element_get_iframe_src(
    vm: &mut Vm,
    this: JsValue,
    _args: &[JsValue],
) -> EcmaResult<JsValue> {
    let h = require_live_handle(vm, this)?;
    let src = with_doc_dom(vm, h.doc_id, |st| {
        st.dom
            .get_checked(h.slot, h.generation)
            .and_then(|n| n.attr("src"))
            .unwrap_or_default()
            .to_owned()
    })?;
    js_str(vm, &src)
}

/// Property setter for `iframe.src`.
pub(crate) fn element_set_iframe_src(
    vm: &mut Vm,
    this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    let h = require_live_handle(vm, this)?;
    let value = arg_str(vm, args, 0);
    with_doc_dom(vm, h.doc_id, |st| {
        if let Some(n) = st.dom.get_mut(h.slot)
            && n.generation == h.generation
        {
            n.set_attr("src", value);
            st.dom_mutated = true;
        }
    })?;
    Ok(JsValue::undefined())
}

/// Property getter for `iframe.onload`.
pub(crate) fn element_get_iframe_onload(
    vm: &mut Vm,
    this: JsValue,
    _args: &[JsValue],
) -> EcmaResult<JsValue> {
    let h = require_live_handle(vm, this)?;
    let doc_id = resolve_child_doc_id(vm, h.doc_id, h.slot);
    if let Some(store) = get_vm_data::<ChildWindowStore>(vm)
        && let Some((g, cb)) = store.onload_handlers.get(&doc_id)
        && *g == h.generation
    {
        return Ok(*cb);
    }
    Ok(JsValue::null())
}

/// Property setter for `iframe.onload`.
pub(crate) fn element_set_iframe_onload(
    vm: &mut Vm,
    this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    let h = require_live_handle(vm, this)?;
    let doc_id = resolve_child_doc_id(vm, h.doc_id, h.slot);
    let val = args.first().copied().unwrap_or_else(JsValue::undefined);
    if let Some(store) = get_vm_data_mut::<ChildWindowStore>(vm) {
        if !val.is_nullish() {
            store.onload_handlers.insert(doc_id, (h.generation, val));
        } else {
            store.onload_handlers.remove(&doc_id);
        }
    }
    Ok(JsValue::undefined())
}
