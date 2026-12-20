//! Same-origin `<iframe>` child browsing contexts sharing the parent `boa_engine::Context`.
//!
//! Each child iframe owns an isolated [`SlabDom`] tree and URL inside [`DomBridgeState`]
//! alongside a dedicated child `window` and `document` JS object pair inside the same
//! JS realm so cross-frame references (`window.parent`, `window.top`,
//! `iframe.contentWindow`, `iframe.contentDocument`, `eval`) preserve native zero-copy
//! JS object identity.

use std::collections::HashMap;

use boa_engine::object::ObjectInitializer;
use boa_engine::property::Attribute;
use boa_engine::{
    Context, Finalize, JsArgs, JsData, JsNativeError, JsObject, JsResult, JsString, JsValue,
    NativeFunction, Trace, js_string,
};
use boa_gc::GcRefCell;
use url::Url;

use crate::dom::{SlabDom, parse_html_chunked};
use crate::js::dom_bridge::{
    DomBridgeState, build_document_object_for, make_accessor_fn, with_bridge,
};
use crate::js::element::{ElementHandle, make_element_object, require_live_handle};
use crate::js::iframe_lifecycle::{
    child_doc_close, child_doc_open, child_doc_write, child_window_add_event_listener,
    child_window_dispatch_event, child_window_eval, child_window_remove_event_listener,
};
pub(crate) use crate::js::iframe_lifecycle::{
    dispatch_iframe_lifecycle_and_load, eval_child_script_in_context, record_child_listener,
};
use crate::js::location::{compute_next_hash, compute_next_href, compute_next_search};

/// Minimal HTML document created synchronously for `about:blank` / src-less `<iframe>`s.
pub(crate) const ABOUT_BLANK_HTML: &str = "<!doctype html><html><head></head><body></body></html>";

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
#[derive(Clone, Debug, PartialEq, Eq, Trace, Finalize, JsData)]
pub(crate) struct DocumentHandle {
    #[unsafe_ignore_trace]
    pub(crate) doc_id: Option<u32>,
}

/// Base offset for synthetic `doc_id`s assigned to nested `<iframe>` documents
/// so they never collide with top-level `SlabDom` slot indices.
pub(crate) const NESTED_DOC_ID_BASE: u32 = 0x8000_0000;

/// Native object data attached to every child `window` object.
#[derive(Clone, Debug, PartialEq, Eq, Trace, Finalize, JsData)]
pub(crate) struct ChildWindowHandle {
    #[unsafe_ignore_trace]
    pub(crate) iframe_slot: u32,
    #[unsafe_ignore_trace]
    pub(crate) generation: u32,
    #[unsafe_ignore_trace]
    pub(crate) doc_id: u32,
    #[unsafe_ignore_trace]
    pub(crate) parent_doc_id: Option<u32>,
}

/// Per-child-iframe lifecycle listener entry stored inside [`ChildWindowStore`].
#[derive(Clone, Trace, Finalize)]
pub(crate) struct ChildListener {
    #[unsafe_ignore_trace]
    pub(crate) is_document: bool,
    pub(crate) event_type: String,
    pub(crate) callback: JsObject,
}

/// GC-traced registry of child `window`, `document`, `onload` handlers, and listeners.
#[derive(Default, Trace, Finalize, JsData)]
pub(crate) struct ChildWindowStore {
    pub(crate) windows: GcRefCell<HashMap<u32, (u32, JsObject)>>,
    pub(crate) documents: GcRefCell<HashMap<u32, (u32, JsObject)>>,
    pub(crate) onload_handlers: GcRefCell<HashMap<u32, (u32, JsObject)>>,
    pub(crate) listeners: GcRefCell<HashMap<(u32, u32), Vec<ChildListener>>>,
    /// Maps `(parent_doc_id, iframe_slot)` to a collision-free synthetic `doc_id`.
    pub(crate) nested_ids: GcRefCell<HashMap<(u32, u32), u32>>,
    /// Reverse map from `doc_id` to `(parent_doc_id, iframe_slot)`.
    pub(crate) frame_origins: GcRefCell<HashMap<u32, (Option<u32>, u32)>>,
    /// Count of `<script>` elements already executed per `(doc_id, generation)` via `document.write`.
    pub(crate) executed_script_counts: GcRefCell<HashMap<(u32, u32), usize>>,
}

/// Resolve the collision-free `doc_id` for an `<iframe>` at `(parent_doc_id, iframe_slot)`.
///
/// Top-level iframes (`parent_doc_id == None`) keep `doc_id == iframe_slot` for full
/// compatibility with host/engine callers. Nested iframes receive a monotonic ID
/// starting at [`NESTED_DOC_ID_BASE`].
pub(crate) fn resolve_child_doc_id(
    context: &Context,
    parent_doc_id: Option<u32>,
    iframe_slot: u32,
) -> u32 {
    let Some(parent_id) = parent_doc_id else {
        return iframe_slot;
    };
    let Some(store) = context.get_data::<ChildWindowStore>() else {
        return NESTED_DOC_ID_BASE | iframe_slot;
    };
    let doc_id = if let Ok(mut nested) = store.nested_ids.try_borrow_mut() {
        if let Some(&existing) = nested.get(&(parent_id, iframe_slot)) {
            existing
        } else {
            let next = NESTED_DOC_ID_BASE.wrapping_add(nested.len() as u32);
            nested.insert((parent_id, iframe_slot), next);
            next
        }
    } else {
        NESTED_DOC_ID_BASE | iframe_slot
    };
    if let Ok(mut origins) = store.frame_origins.try_borrow_mut() {
        origins.insert(doc_id, (Some(parent_id), iframe_slot));
    }
    doc_id
}

/// Look up `(parent_doc_id, iframe_slot)` for a previously resolved child `doc_id`.
pub(crate) fn lookup_frame_origin(context: &Context, doc_id: u32) -> (Option<u32>, u32) {
    context
        .get_data::<ChildWindowStore>()
        .and_then(|store| store.frame_origins.try_borrow().ok())
        .and_then(|origins| origins.get(&doc_id).copied())
        .unwrap_or((None, doc_id))
}

/// Read the `doc_id` from a JS `document` receiver (`None` for the main document).
pub(crate) fn read_doc_id(this: &JsValue) -> Option<u32> {
    this.as_object()
        .and_then(|obj| obj.downcast_ref::<DocumentHandle>().map(|h| h.doc_id))
        .flatten()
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
    context: &Context,
    doc_id: Option<u32>,
    f: impl FnOnce(&mut DomBridgeState) -> R,
) -> JsResult<R> {
    with_bridge(context, |state| {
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
    .ok_or_else(|| {
        JsNativeError::typ()
            .with_message("detached iframe document")
            .into()
    })
}

/// Return `true` when `tag` is `"iframe"` (ASCII case-insensitive).
pub(crate) fn is_iframe_tag(tag: &str) -> bool {
    tag.eq_ignore_ascii_case("iframe")
}

/// Return the cached child `Document` JS object for `(iframe_slot, generation)`.
pub(crate) fn get_or_create_child_document(
    context: &mut Context,
    iframe_slot: u32,
    generation: u32,
) -> JsResult<JsObject> {
    with_bridge(context, |state| {
        ensure_child_frame_doc(state, iframe_slot, generation);
    })?;
    if let Some(store) = context.get_data::<ChildWindowStore>()
        && let Ok(docs) = store.documents.try_borrow()
        && let Some((existing_gen, obj)) = docs.get(&iframe_slot)
        && *existing_gen == generation
    {
        return Ok(obj.clone());
    }
    let doc_obj = build_document_object_for(context, Some(iframe_slot));
    type DocFn = fn(&JsValue, &[JsValue], &mut Context) -> JsResult<JsValue>;
    for (name, func, len) in [
        ("open", child_doc_open as DocFn, 0),
        ("write", child_doc_write, 1),
        ("close", child_doc_close, 0),
    ] {
        let f = make_accessor_fn(context, name, len, func);
        let _ = doc_obj.set(JsString::from(name), f, false, context);
    }
    if let Some(store) = context.get_data::<ChildWindowStore>()
        && let Ok(mut docs) = store.documents.try_borrow_mut()
    {
        docs.insert(iframe_slot, (generation, doc_obj.clone()));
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
    "HTMLInputElement",
    "HTMLTextAreaElement",
    "HTMLSelectElement",
    "HTMLOptionElement",
    "HTMLButtonElement",
    "HTMLFormElement",
    "HTMLAnchorElement",
    "HTMLIFrameElement",
    "HTMLCanvasElement",
    "HTMLImageElement",
    "HTMLScriptElement",
    "HTMLStyleElement",
    "HTMLDivElement",
    "HTMLSpanElement",
    "HTMLTemplateElement",
    "HTMLTableElement",
    "HTMLTableSectionElement",
    "HTMLTableRowElement",
    "HTMLTableCellElement",
    "HTMLUListElement",
    "HTMLLIElement",
    "HTMLLabelElement",
    "HTMLParagraphElement",
    "HTMLHeadingElement",
    "HTMLBodyElement",
    "HTMLHtmlElement",
    "HTMLHeadElement",
    "HTMLLinkElement",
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
    context: &mut Context,
    doc_id: u32,
    generation: u32,
) -> JsResult<JsObject> {
    let doc_obj = get_or_create_child_document(context, doc_id, generation)?;
    if let Some(store) = context.get_data::<ChildWindowStore>()
        && let Ok(wins) = store.windows.try_borrow()
        && let Some((existing_gen, obj)) = wins.get(&doc_id)
        && *existing_gen == generation
    {
        return Ok(obj.clone());
    }

    let (parent_doc_id, iframe_slot) = lookup_frame_origin(context, doc_id);
    let root_window = context.global_object();
    let parent_window = if let Some(pid) = parent_doc_id {
        let pgen = with_bridge(context, |st| {
            st.child_frames.get(&pid).map(|c| c.generation)
        })?
        .unwrap_or(0);
        get_or_create_child_window(context, pid, pgen).unwrap_or_else(|_| root_window.clone())
    } else {
        root_window.clone()
    };
    let frame_el = make_element_object(
        ElementHandle {
            slot: iframe_slot,
            generation,
            doc_id: parent_doc_id,
        },
        context,
    );
    let location_obj =
        build_child_location(context, doc_id, iframe_slot, generation, parent_doc_id);

    let win_obj = ObjectInitializer::with_native_data(
        ChildWindowHandle {
            iframe_slot,
            generation,
            doc_id,
            parent_doc_id,
        },
        context,
    )
    .function(
        NativeFunction::from_fn_ptr(child_window_eval),
        js_string!("eval"),
        1,
    )
    .function(
        NativeFunction::from_fn_ptr(child_window_add_event_listener),
        js_string!("addEventListener"),
        2,
    )
    .function(
        NativeFunction::from_fn_ptr(child_window_remove_event_listener),
        js_string!("removeEventListener"),
        2,
    )
    .function(
        NativeFunction::from_fn_ptr(child_window_dispatch_event),
        js_string!("dispatchEvent"),
        1,
    )
    .build();

    for name in SHARED_WINDOW_PROPS {
        let key = js_string!(*name);
        if let Ok(val) = root_window.get(key.clone(), context)
            && !val.is_undefined()
        {
            let _ = win_obj.set(key, val, false, context);
        }
    }

    win_obj.set(js_string!("window"), win_obj.clone(), false, context)?;
    win_obj.set(js_string!("self"), win_obj.clone(), false, context)?;
    win_obj.set(js_string!("globalThis"), win_obj.clone(), false, context)?;
    win_obj.set(js_string!("parent"), parent_window, false, context)?;
    win_obj.set(js_string!("top"), root_window, false, context)?;
    win_obj.set(js_string!("document"), doc_obj, false, context)?;
    win_obj.set(js_string!("location"), location_obj, false, context)?;
    win_obj.set(js_string!("frameElement"), frame_el, false, context)?;

    if let Some(store) = context.get_data::<ChildWindowStore>()
        && let Ok(mut wins) = store.windows.try_borrow_mut()
    {
        wins.insert(doc_id, (generation, win_obj.clone()));
    }
    Ok(win_obj)
}

fn build_child_location(
    context: &mut Context,
    doc_id: u32,
    iframe_slot: u32,
    generation: u32,
    parent_doc_id: Option<u32>,
) -> JsObject {
    type LocFn = fn(&JsValue, &[JsValue], &mut Context) -> JsResult<JsValue>;
    let attrs = Attribute::CONFIGURABLE | Attribute::ENUMERABLE;
    let accessors: &[(&str, LocFn, Option<LocFn>)] = &[
        ("href", child_loc_href, Some(child_loc_set_href)),
        ("protocol", child_loc_protocol, None),
        ("host", child_loc_host, None),
        ("hostname", child_loc_hostname, None),
        ("port", child_loc_port, None),
        ("pathname", child_loc_pathname, None),
        ("search", child_loc_search, Some(child_loc_set_search)),
        ("hash", child_loc_hash, Some(child_loc_set_hash)),
        ("origin", child_loc_origin, None),
    ];
    let fns: Vec<_> = accessors
        .iter()
        .map(|(n, g, s)| {
            let getter = make_accessor_fn(context, &format!("get {n}"), 0, *g);
            let setter = s.map(|sf| make_accessor_fn(context, &format!("set {n}"), 1, sf));
            (*n, getter, setter)
        })
        .collect();
    let mut init = ObjectInitializer::with_native_data(
        ChildWindowHandle {
            iframe_slot,
            generation,
            doc_id,
            parent_doc_id,
        },
        context,
    );
    for (name, g, s) in fns {
        init.accessor(JsString::from(name), Some(g), s, attrs);
    }
    init.function(
        NativeFunction::from_fn_ptr(child_loc_href),
        js_string!("toString"),
        0,
    )
    .function(
        NativeFunction::from_fn_ptr(child_loc_set_href),
        js_string!("assign"),
        1,
    )
    .function(
        NativeFunction::from_fn_ptr(child_loc_set_href),
        js_string!("replace"),
        1,
    )
    .function(
        NativeFunction::from_fn_ptr(child_loc_reload),
        js_string!("reload"),
        0,
    )
    .build()
}

fn read_child_loc_doc_id(this: &JsValue) -> Option<u32> {
    this.as_object()
        .and_then(|o| o.downcast_ref::<ChildWindowHandle>().map(|h| h.doc_id))
}

fn read_child_loc_url(this: &JsValue, ctx: &Context) -> String {
    read_child_loc_doc_id(this)
        .and_then(|id| {
            with_bridge(ctx, |st| st.child_frames.get(&id).map(|c| c.url.clone()))
                .ok()
                .flatten()
        })
        .unwrap_or_else(|| "about:blank".to_owned())
}

fn write_child_loc_url(this: &JsValue, ctx: &Context, next: String) {
    if let Some(id) = read_child_loc_doc_id(this) {
        let _ = with_bridge(ctx, |st| {
            if let Some(frame) = st.child_frames.get_mut(&id) {
                frame.url = next;
            }
        });
    }
}

fn child_loc_part(this: &JsValue, ctx: &Context, f: impl FnOnce(Url) -> String) -> JsValue {
    let u = read_child_loc_url(this, ctx);
    JsString::from(Url::parse(&u).map_or_else(|_| String::new(), f)).into()
}

fn child_loc_href(this: &JsValue, _: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let u = read_child_loc_url(this, ctx);
    Ok(JsString::from(Url::parse(&u).map_or(u, |p| p.to_string())).into())
}

fn child_loc_set_href(this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let raw = args.first().map_or(Ok(String::new()), |v| {
        v.to_string(ctx).map(|s| s.to_std_string_escaped())
    })?;
    let next = compute_next_href(&read_child_loc_url(this, ctx), raw);
    write_child_loc_url(this, ctx, next);
    Ok(JsValue::undefined())
}

fn child_loc_set_search(this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let raw = args.first().map_or(Ok(String::new()), |v| {
        v.to_string(ctx).map(|s| s.to_std_string_escaped())
    })?;
    let next = compute_next_search(&read_child_loc_url(this, ctx), &raw);
    write_child_loc_url(this, ctx, next);
    Ok(JsValue::undefined())
}

fn child_loc_set_hash(this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let raw = args.first().map_or(Ok(String::new()), |v| {
        v.to_string(ctx).map(|s| s.to_std_string_escaped())
    })?;
    let next = compute_next_hash(&read_child_loc_url(this, ctx), &raw);
    write_child_loc_url(this, ctx, next);
    Ok(JsValue::undefined())
}

fn child_loc_reload(_this: &JsValue, _args: &[JsValue], _ctx: &mut Context) -> JsResult<JsValue> {
    Ok(JsValue::undefined())
}

fn child_loc_protocol(this: &JsValue, _: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    Ok(child_loc_part(this, ctx, |p| format!("{}:", p.scheme())))
}

fn child_loc_host(this: &JsValue, _: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    Ok(child_loc_part(this, ctx, |p| {
        let Some(h) = p.host_str() else {
            return String::new();
        };
        p.port()
            .map_or_else(|| h.to_owned(), |pt| format!("{h}:{pt}"))
    }))
}

fn child_loc_hostname(this: &JsValue, _: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    Ok(child_loc_part(this, ctx, |p| {
        p.host_str().unwrap_or_default().to_owned()
    }))
}

fn child_loc_port(this: &JsValue, _: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    Ok(child_loc_part(this, ctx, |p| {
        p.port().map(|v| v.to_string()).unwrap_or_default()
    }))
}

fn child_loc_pathname(this: &JsValue, _: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    Ok(child_loc_part(this, ctx, |p| p.path().to_owned()))
}

fn child_loc_search(this: &JsValue, _: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    Ok(child_loc_part(this, ctx, |p| {
        p.query()
            .filter(|q| !q.is_empty())
            .map(|q| format!("?{q}"))
            .unwrap_or_default()
    }))
}

fn child_loc_hash(this: &JsValue, _: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    Ok(child_loc_part(this, ctx, |p| {
        p.fragment()
            .filter(|f| !f.is_empty())
            .map(|f| format!("#{f}"))
            .unwrap_or_default()
    }))
}

fn child_loc_origin(this: &JsValue, _: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    Ok(child_loc_part(this, ctx, |p| {
        p.origin().ascii_serialization()
    }))
}

/// Property getter for `iframe.contentWindow`.
pub(crate) fn element_get_content_window(
    this: &JsValue,
    _: &[JsValue],
    ctx: &mut Context,
) -> JsResult<JsValue> {
    let h = require_live_handle(this, ctx)?;
    let doc_id = resolve_child_doc_id(ctx, h.doc_id, h.slot);
    Ok(get_or_create_child_window(ctx, doc_id, h.generation)?.into())
}

/// Property getter for `iframe.contentDocument`.
pub(crate) fn element_get_content_document(
    this: &JsValue,
    _: &[JsValue],
    ctx: &mut Context,
) -> JsResult<JsValue> {
    let h = require_live_handle(this, ctx)?;
    let doc_id = resolve_child_doc_id(ctx, h.doc_id, h.slot);
    Ok(get_or_create_child_document(ctx, doc_id, h.generation)?.into())
}

/// Property getter for `iframe.src`.
pub(crate) fn element_get_iframe_src(
    this: &JsValue,
    _: &[JsValue],
    ctx: &mut Context,
) -> JsResult<JsValue> {
    let h = require_live_handle(this, ctx)?;
    let src = with_doc_dom(ctx, h.doc_id, |st| {
        st.dom
            .get_checked(h.slot, h.generation)
            .and_then(|n| n.attr("src"))
            .unwrap_or_default()
            .to_owned()
    })?;
    Ok(JsString::from(src).into())
}

/// Property setter for `iframe.src`.
pub(crate) fn element_set_iframe_src(
    this: &JsValue,
    args: &[JsValue],
    ctx: &mut Context,
) -> JsResult<JsValue> {
    let h = require_live_handle(this, ctx)?;
    let value = args
        .get_or_undefined(0)
        .to_string(ctx)?
        .to_std_string_escaped();
    with_doc_dom(ctx, h.doc_id, |st| {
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
    this: &JsValue,
    _: &[JsValue],
    ctx: &mut Context,
) -> JsResult<JsValue> {
    let h = require_live_handle(this, ctx)?;
    let doc_id = resolve_child_doc_id(ctx, h.doc_id, h.slot);
    if let Some(store) = ctx.get_data::<ChildWindowStore>()
        && let Ok(map) = store.onload_handlers.try_borrow()
        && let Some((g, cb)) = map.get(&doc_id)
        && *g == h.generation
    {
        return Ok(cb.clone().into());
    }
    Ok(JsValue::null())
}

/// Property setter for `iframe.onload`.
pub(crate) fn element_set_iframe_onload(
    this: &JsValue,
    args: &[JsValue],
    ctx: &mut Context,
) -> JsResult<JsValue> {
    let h = require_live_handle(this, ctx)?;
    let doc_id = resolve_child_doc_id(ctx, h.doc_id, h.slot);
    let val = args.get_or_undefined(0);
    if let Some(store) = ctx.get_data::<ChildWindowStore>()
        && let Ok(mut map) = store.onload_handlers.try_borrow_mut()
    {
        if let Some(obj) = val.as_object().filter(|o| o.is_callable()) {
            map.insert(doc_id, (h.generation, obj));
        } else {
            map.remove(&doc_id);
        }
    }
    Ok(JsValue::undefined())
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use crate::dom::parse_html_chunked;
    use crate::js::backend::JsLimits;
    use crate::js::realm::FrameJsRealm;

    #[test]
    fn about_blank_iframe_exposes_live_content_window_and_document() {
        let mut dom = parse_html_chunked(
            r#"<!doctype html><html><body><iframe id="magic"></iframe><div id="out"></div></body></html>"#,
        );
        let mut realm = FrameJsRealm::new(1);
        let cache = HashMap::new();
        realm
            .eval_script(
                &mut dom,
                r#"
                var f = document.getElementById("magic");
                var cw = f.contentWindow;
                var cd = f.contentDocument;
                var checks = [];
                checks.push(cw === f.contentWindow);
                checks.push(cd === f.contentDocument);
                checks.push(cw.document === cd);
                checks.push(cw.parent === window);
                checks.push(cw.top === window);
                checks.push(cw.self === cw);
                window.gotEval = "";
                window.onEval = function(v) { window.gotEval = v; };
                cw.eval("var p = document.createElement('p'); p.id = 'inner'; p.textContent = 'hi'; document.body.appendChild(p); parent.onEval(document.getElementById('inner').textContent);");
                checks.push(window.gotEval === "hi");
                checks.push(cd.getElementById("inner").textContent === "hi");
                document.getElementById("out").textContent = checks.join(",");
                "#,
                JsLimits::default(),
                Some("http://127.0.0.1:8080/index.html"),
                None,
                &cache,
            )
            .expect("eval about:blank iframe test");
        let out_slot = dom
            .iter_slots()
            .find(|s| s.attr("id") == Some("out"))
            .expect("out div");
        assert_eq!(
            dom.text_content(out_slot.slot_index),
            "true,true,true,true,true,true,true,true"
        );
    }

    #[test]
    fn nested_iframe_document_write_executes_scripts_and_avoids_doc_id_collision() {
        let mut dom = parse_html_chunked(
            r#"<!doctype html><html><body><iframe id="magic"></iframe><div id="out"></div></body></html>"#,
        );
        let mut realm = FrameJsRealm::new(1);
        let cache = HashMap::new();
        realm
            .eval_script(
                &mut dom,
                r#"
                var results = [];
                window.currentResolve = function(v) { window.resolved = v; };
                window.currentReject = function(e) { window.rejected = String(e); };
                var magic = document.getElementById("magic");
                magic.contentDocument.body.textContent = "";
                magic.contentDocument.body.innerHTML = '<iframe id="magicframe" frameborder="0">';
                var magicFrame = magic.contentDocument.getElementById("magicframe");
                results.push(magicFrame !== null);
                results.push(magicFrame.contentDocument !== magic.contentDocument);
                results.push(magicFrame.contentWindow !== magic.contentWindow);
                results.push(magicFrame.contentWindow.parent === magic.contentWindow);
                results.push(magicFrame.contentWindow.top === window);
                magicFrame.contentDocument.open();
                magicFrame.contentDocument.write(
                    '<!DOCTYPE html><head><title>payload</title></head><body>' +
                    '<div id="marker">ok</div>' +
                    '<script>const PRELOAD_VAL = 42;</script>' +
                    '<script>top.currentResolve(PRELOAD_VAL + ":" + (document.getElementById("marker").textContent) + ":" + (window === self));</script>' +
                    '</body></html>'
                );
                results.push(window.resolved === "42:ok:true");
                results.push(magicFrame.contentDocument.body !== null);
                magicFrame.contentDocument.close();
                results.push(magicFrame.contentDocument.getElementById("marker").textContent === "ok");
                document.getElementById("out").textContent = results.join(",");
                "#,
                JsLimits::default(),
                Some("http://127.0.0.1:8080/index.html"),
                None,
                &cache,
            )
            .expect("eval nested iframe test");
        let out_slot = dom
            .iter_slots()
            .find(|s| s.attr("id") == Some("out"))
            .expect("out div");
        assert_eq!(
            dom.text_content(out_slot.slot_index),
            "true,true,true,true,true,true,true,true"
        );
    }
}
