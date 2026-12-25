//! Same-origin `<iframe>` child browsing contexts for `ecmar`.
//!
//! Each child iframe owns an isolated [`SlabDom`] tree and URL inside [`DomBridgeState`]
//! and a dedicated child `window`/`document` JS object pair inside the parent VM (preserving
//! cross-frame identity for `window.parent`, `window.top`, `contentWindow`, and
//! `contentDocument`). Cross-origin and opaque-origin frames run in separate VM agents.

use ecmar::{EcmaResult, Handle, JsValue, Vm};

use crate::dom::{SlabDom, parse_html_chunked};
use crate::js::backend::JsLimits;
use crate::js::dom_bridge::{DomBridgeState, build_document_object_for, with_bridge};
use crate::js::ecmar_rt::{
    arg_str, define_accessor, define_method, define_stateless_accessor, define_stateless_method,
    get_prop, get_this_data, install_host_data_object, js_null, js_str, js_undef, set_prop,
    type_error,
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
pub(crate) use crate::js::iframe_store::{
    ABOUT_BLANK_HTML, ChildFrameDoc, ChildListener, ChildWindowHandle, DocumentHandle,
    NESTED_DOC_ID_BASE, child_window_store, child_window_store_mut, ensure_child_frame_doc,
    ensure_child_window_store_root, lookup_frame_origin, resolve_child_doc_id, swap_active_doc,
};

/// Parse `<iframe sandbox="...">` attribute into `(opaque_origin, allow_scripts)`.
///
/// When `sandbox` is absent, returns `(false, true)`.
/// When `sandbox` is present, `opaque_origin` is `true` unless `allow-same-origin` is listed,
/// and `allow_scripts` is `false` unless `allow-scripts` is listed.
#[must_use]
pub(crate) fn parse_iframe_sandbox_flags(sandbox_attr: Option<&str>) -> (bool, bool) {
    let Some(val) = sandbox_attr else {
        return (false, true);
    };
    let mut allow_same_origin = false;
    let mut allow_scripts = false;
    for tok in val.split_ascii_whitespace() {
        if tok.eq_ignore_ascii_case("allow-same-origin") {
            allow_same_origin = true;
        } else if tok.eq_ignore_ascii_case("allow-scripts") {
            allow_scripts = true;
        }
    }
    (!allow_same_origin, allow_scripts)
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

/// Read the `doc_id` from a JS `document` receiver (`None` for the main document).
#[must_use]
pub(crate) fn read_doc_id(vm: &Vm, this: JsValue) -> Option<u32> {
    get_this_data::<DocumentHandle>(vm, this).and_then(|h| h.doc_id)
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
    Range StaticRange AbstractRange Selection NodeIterator TreeWalker NodeFilter \
    CharacterData CDATASection ProcessingInstruction DocumentType XMLSerializer \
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
        install_child_window_members(
            vm,
            win_obj,
            root_window,
            parent_window,
            parent_doc_id,
            doc_obj,
        )?;

        if let Some(store) = child_window_store_mut(vm) {
            store.windows.insert(doc_id, (generation, win_obj));
        }
        Ok(win_obj)
    })();
    restore_gc_roots(vm, mark);
    build_res
}

fn install_child_window_members(
    vm: &mut Vm,
    win_obj: Handle,
    root_window: Handle,
    parent_window: Handle,
    parent_doc_id: Option<u32>,
    doc_obj: Handle,
) -> EcmaResult<()> {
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
    let self_doc_id = vm.host_data::<ChildWindowHandle>(win_obj).map(|h| h.doc_id);
    let (self_parent_fid, parent_is_local, top_is_local, root_fid) = with_bridge(vm, |st| {
        let self_fid = st.frame_tree.frame_id_for_doc(self_doc_id);
        let p_fid = self_fid.and_then(|id| st.frame_tree.parent_of(id));
        let p_local = p_fid.is_some_and(|id| st.frame_tree.is_local_frame(id));
        let r_fid = st.frame_tree.root_frame_id();
        let t_local = st.frame_tree.is_local_frame(r_fid);
        (p_fid, p_local, t_local, r_fid)
    })?;
    let parent_proxy = match (self_parent_fid, parent_is_local, parent_doc_id) {
        (Some(pfid), false, _) => crate::js::remote_window::get_or_create_remote_window(vm, pfid)?,
        (_, true, Some(pid)) => wrap_frame_window_proxy(vm, parent_window, Some(pid))?,
        (_, true, None) => wrap_frame_window_proxy(vm, parent_window, None)?,
        (None, _, _) => {
            if top_is_local {
                wrap_frame_window_proxy(vm, parent_window, parent_doc_id)?
            } else {
                crate::js::remote_window::get_or_create_remote_window(vm, root_fid)?
            }
        }
    };
    push_gc_root(vm, parent_proxy);
    let top_proxy = if top_is_local {
        wrap_frame_window_proxy(vm, root_window, None)?
    } else {
        crate::js::remote_window::get_or_create_remote_window(vm, root_fid)?
    };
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
    define_stateless_accessor(vm, win_obj, "origin", Some(child_window_get_origin), None)?;
    define_stateless_accessor(
        vm,
        win_obj,
        "frameElement",
        Some(child_window_get_frame_element),
        None,
    )
}

fn child_window_get_origin(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let h = require_same_origin_child_win(vm, this, "origin")?;
    let origin = with_bridge(vm, |st| st.document_origin_for(Some(h.doc_id)))?;
    js_str(vm, &origin)
}

fn require_same_origin_child_win(
    vm: &mut Vm,
    this: JsValue,
    prop: &str,
) -> EcmaResult<ChildWindowHandle> {
    if let Some(target_doc_id) = crate::js::iframe_nav::is_cross_origin_frame_proxy(vm, this) {
        return Err(crate::js::cross_origin::throw_cross_origin_security_error(
            vm,
            target_doc_id,
            prop,
        ));
    }
    let Some(h) = get_this_data::<ChildWindowHandle>(vm, this).copied() else {
        return Err(type_error("Illegal invocation"));
    };
    if crate::js::cross_origin::is_cross_origin_target(vm, Some(h.doc_id)) {
        return Err(crate::js::cross_origin::throw_cross_origin_security_error(
            vm,
            Some(h.doc_id),
            prop,
        ));
    }
    Ok(h)
}

fn child_window_get_location(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let h = require_same_origin_child_win(vm, this, "location")?;
    Ok(h.location.map_or_else(js_undef, JsValue::from_handle))
}

fn child_window_set_location(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let h = require_same_origin_child_win(vm, this, "location")?;
    if let Some(loc) = h.location {
        return crate::js::iframe_nav::child_loc_set_href(vm, JsValue::from_handle(loc), args);
    }
    Ok(js_undef())
}

fn child_window_get_frame_element(
    vm: &mut Vm,
    this: JsValue,
    _args: &[JsValue],
) -> EcmaResult<JsValue> {
    let h = require_same_origin_child_win(vm, this, "frameElement")?;
    let same_origin = with_bridge(vm, |st| {
        let parent_is_local = st
            .frame_tree
            .frame_id_for_doc(Some(h.doc_id))
            .and_then(|fid| st.frame_tree.parent_of(fid))
            .is_some_and(|pfid| st.frame_tree.is_local_frame(pfid));
        parent_is_local && st.is_same_origin_docs(Some(h.doc_id), h.parent_doc_id)
    })?;
    if !same_origin {
        return Ok(js_null());
    }
    let el = make_element_object(
        ElementHandle {
            slot: h.iframe_slot,
            generation: h.generation,
            doc_id: h.parent_doc_id,
        },
        vm,
    )?;
    Ok(JsValue::from_handle(el))
}

/// Property getter for `iframe.contentWindow`.
pub(crate) fn element_get_content_window(
    vm: &mut Vm,
    this: JsValue,
    _args: &[JsValue],
) -> EcmaResult<JsValue> {
    let h = require_live_handle(vm, this)?;
    let (frame_id, doc_id, is_local) = with_bridge(vm, |st| {
        let (fid, did) = st.frame_tree.resolve_or_attach_child(h.doc_id, h.slot, "");
        let local = st.frame_tree.is_local_frame(fid);
        (fid, did, local)
    })?;
    if is_local {
        let _ = get_or_create_child_window(vm, doc_id, h.generation)?;
    }
    crate::js::remote_window::get_or_create_remote_window(vm, frame_id)
}

/// Property getter for `iframe.contentDocument`.
pub(crate) fn element_get_content_document(
    vm: &mut Vm,
    this: JsValue,
    _args: &[JsValue],
) -> EcmaResult<JsValue> {
    let h = require_live_handle(vm, this)?;
    let is_remote = with_bridge(vm, |st| {
        st.frame_tree
            .frame_id_for_parent_slot(h.doc_id, h.slot)
            .and_then(|fid| st.frame_tree.node(fid))
            .is_some_and(|n| n.remote_process || !st.frame_tree.is_local_frame(n.frame_id))
    })?;
    if is_remote {
        return Ok(js_null());
    }
    let doc_id = resolve_child_doc_id(vm, h.doc_id, h.slot);
    let same_origin = with_bridge(vm, |st| {
        st.frame_tree
            .frame_id_for_doc(Some(doc_id))
            .is_some_and(|fid| st.frame_tree.is_local_frame(fid))
            && st.is_same_origin_docs(st.active_doc, Some(doc_id))
    })?;
    if !same_origin {
        return Ok(js_null());
    }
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
    let handle = require_live_handle(vm, this)?;
    let out = with_doc_dom(vm, handle.doc_id, |state| {
        crate::js::focus_forms::resolve_url_attr(state, &handle, "src", false)
    })?;
    js_str(vm, &out)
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
    let (opaque_origin, allow_scripts) = with_target_dom(vm, h.doc_id, |dom, _, _| {
        parse_iframe_sandbox_flags(
            dom.get_checked(h.slot, h.generation)
                .and_then(|n| n.attr("sandbox")),
        )
    })?;
    crate::js::iframe_globals::cleanup_child_frame_state_for_nav(vm, doc_id);
    with_bridge(vm, |st| {
        let parent_url = st.document_base_url_for(h.doc_id).map(str::to_owned);
        let _ = ensure_child_frame_doc(st, doc_id, h.generation);
        if let Some(child) = st.child_frames.get_mut(&doc_id) {
            child.loaded = false;
            child.url = "about:srcdoc".to_owned();
            child.opaque_origin = opaque_origin;
            child.allow_scripts = allow_scripts;
            child.inherited_origin_url = parent_url;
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
