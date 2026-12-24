//! Bounded global DOM bridge (`console`, `document`, `window`) for `ecmar`.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use axp_browser_ipc::{WireCredentialsMode, fnv1a_64_hex};
use ecmar::heap::{HeapObject, JsProxy};
use ecmar::{EcmaError, EcmaResult, Handle, JsValue, Vm};
use url::Url;

use crate::css::selector_list_matches;
use crate::dom::{NodeKind, SlabDom};
use crate::js::backend::{JsFetchResponse, JsLimits};
use crate::js::crypto::install_crypto_api;
use crate::js::dom_constructors::{
    LifecycleListenerStore, document_add_event_listener, document_remove_event_listener,
    install_dom_constructors, window_add_event_listener, window_dispatch_event,
    window_remove_event_listener,
};
pub(crate) use crate::js::dom_constructors::{dispatch_lifecycle_event, dispatch_window_event_obj};
use crate::js::dom_extras::{
    document_close, document_create_element_ns, document_create_html_document,
    document_element_from_point, document_get_document_element,
    document_get_elements_by_class_name, document_get_elements_by_tag_name, document_get_head,
    document_get_title, document_open, document_set_title, document_write, document_writeln,
    install_console_extras, install_window_extras,
};
use crate::js::ecmar_rt::{
    alloc_object, arg_str, cache_wrapper, define_accessor, define_method, define_readonly_prop,
    define_stateless_method, evict_wrappers, get_cached_wrapper, get_vm_data,
    install_host_data_object, js_bool, js_num, js_str, js_undef, range_error, set_prop,
    set_vm_data, throw_dom_exception,
};
use crate::js::element::{ElementHandle, install_dom_prototypes, make_element_object};
use crate::js::events::{ListenerStore, document_create_event, install_event_constructors};
use crate::js::iframe::{
    ChildFrameDoc, ChildRealmStore, DocumentHandle, read_doc_id, with_doc_dom, with_target_dom,
};
use crate::js::location::{
    document_get_base_uri, document_get_default_view, document_get_location,
    document_get_ready_state, document_set_location, install_dom_parser_api,
    install_post_message_queue, window_post_message,
};
use crate::js::media_mse::install_blob_api;
use crate::js::observer::{
    document_create_document_fragment, document_create_range, document_create_tree_walker,
    install_mutation_observer, install_resize_observer,
};
use crate::js::shadow::install_custom_elements_api;
use crate::js::web_apis::{
    DomLookupIndex, SimpleSelector, arg_str_cow, classify_simple_selector,
    document_query_selector_all, find_all_matching, find_first_matching, find_first_simple,
    install_window_web_apis, parse_selector_cached, query_list_indexed, slot_to_handle,
};
use crate::js::web_std::install_web_std_apis;
use crate::js::web_storage::install_web_storage;

const MAX_SCROLL_COORD: f32 = 1_000_000.0;
const MAX_PENDING_FETCHES: usize = 16;

/// Look up a cached JS element wrapper by `(doc_id, slot, generation)`.
#[must_use]
pub(crate) fn get_cached_element_wrapper(
    vm: &Vm,
    doc_id: Option<u32>,
    slot: u32,
    generation: u32,
) -> Option<Handle> {
    get_cached_wrapper(vm, (doc_id, slot, generation))
}

/// Insert a JS element wrapper into the VM's GC-traced identity cache.
pub(crate) fn cache_element_wrapper(
    vm: &mut Vm,
    doc_id: Option<u32>,
    slot: u32,
    generation: u32,
    obj: Handle,
) -> EcmaResult<()> {
    cache_wrapper(vm, (doc_id, slot, generation), obj)
}

/// Evict removed nodes' cached JS wrappers.
pub(crate) fn evict_element_wrappers(vm: &mut Vm, doc_id: Option<u32>, nodes: &[(u32, u32)]) {
    evict_wrappers(vm, doc_id, nodes);
}

/// Cache key `(method, url, body_hash, credentials)` for `fetch()` / `XMLHttpRequest`.
pub(crate) type FetchCacheKey = (String, String, String, String);

/// Pending in-page `fetch(url, init)` request awaiting host subresource fulfillment.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JsPendingFetch {
    /// Resolved request URL.
    pub url: String,
    /// Normalized uppercase HTTP method (e.g. `GET`, `POST`).
    pub method: String,
    /// Request headers as `(name, value)` pairs.
    pub headers: Vec<(String, String)>,
    /// Optional raw request body bytes.
    pub body: Option<Vec<u8>>,
    /// Fetch credentials mode (`omit`, `same-origin`, or `include`).
    pub credentials: WireCredentialsMode,
    /// Optional request timeout in milliseconds.
    pub timeout_ms: Option<u32>,
}

/// Mutable DOM and side-effect state shared across JS host callbacks.
#[derive(Debug)]
pub(crate) struct DomBridgeState {
    pub(crate) dom: SlabDom,
    pub(crate) limits: JsLimits,
    pub(crate) dom_mutated: bool,
    pub(crate) console_logs: Vec<String>,
    pub(crate) scroll_to: Option<(f32, f32)>,
    pub(crate) base_url: Option<String>,
    pub(crate) last_url: Option<String>,
    pub(crate) history_entries: Vec<String>,
    pub(crate) next_timer_id: u64,
    pub(crate) next_observer_id: u64,
    pub(crate) created_elements: usize,
    pub(crate) event_dispatch_depth: usize,
    pub(crate) submitted_forms: Vec<String>,
    pub(crate) fetch_cache: HashMap<FetchCacheKey, JsFetchResponse>,
    pub(crate) pending_fetches: Vec<JsPendingFetch>,
    pub(crate) local_storage: HashMap<String, String>,
    pub(crate) session_storage: HashMap<String, String>,
    pub(crate) child_frames: HashMap<u32, ChildFrameDoc>,
    pub(crate) dom_indices: HashMap<Option<u32>, DomLookupIndex>,
    pub(crate) element_namespaces: HashMap<(Option<u32>, u32, u32), Option<String>>,
    pub(crate) active_doc: Option<u32>,
    origin: Instant,
    time_origin_ms: f64,
}

impl DomBridgeState {
    pub(crate) fn new(
        dom: SlabDom,
        limits: JsLimits,
        base_url: Option<String>,
        fetch_cache: HashMap<FetchCacheKey, JsFetchResponse>,
        local_storage: HashMap<String, String>,
        session_storage: HashMap<String, String>,
    ) -> Self {
        let time_origin_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0.0, |d| d.as_secs_f64() * 1000.0);
        Self {
            dom,
            limits,
            dom_mutated: false,
            console_logs: Vec::new(),
            scroll_to: None,
            base_url,
            last_url: None,
            history_entries: Vec::new(),
            next_timer_id: 1,
            next_observer_id: 1,
            created_elements: 0,
            event_dispatch_depth: 0,
            submitted_forms: Vec::new(),
            fetch_cache,
            pending_fetches: Vec::new(),
            local_storage,
            session_storage,
            child_frames: HashMap::new(),
            dom_indices: HashMap::new(),
            element_namespaces: HashMap::new(),
            active_doc: None,
            origin: Instant::now(),
            time_origin_ms,
        }
    }

    pub(crate) fn elapsed_ms(&self) -> f64 {
        self.origin.elapsed().as_secs_f64() * 1000.0
    }
    pub(crate) fn time_origin_ms(&self) -> f64 {
        self.time_origin_ms
    }

    /// Borrow the [`SlabDom`] for `doc_id` without swapping `active_doc`.
    pub(crate) fn dom_for(&self, doc_id: Option<u32>) -> Option<&SlabDom> {
        if self.active_doc == doc_id {
            Some(&self.dom)
        } else {
            self.child_frames
                .get(&doc_id.or(self.active_doc)?)
                .map(|c| &c.dom)
        }
    }

    /// Mutably borrow `(dom, dom_mutated, limits, has_child_frames)` for `doc_id` without swapping.
    pub(crate) fn target_dom_mut_parts(
        &mut self,
        doc_id: Option<u32>,
    ) -> Option<(&mut SlabDom, &mut bool, &JsLimits, bool)> {
        let has_frames = !self.child_frames.is_empty();
        let dom = if self.active_doc == doc_id {
            &mut self.dom
        } else {
            &mut self.child_frames.get_mut(&doc_id.or(self.active_doc)?)?.dom
        };
        Some((dom, &mut self.dom_mutated, &self.limits, has_frames))
    }

    pub(crate) fn with_dom_index_if_ready<R>(
        &mut self,
        doc_id: Option<u32>,
        f: impl FnOnce(&SlabDom, &DomLookupIndex) -> R,
    ) -> Option<R> {
        let doc_gen = doc_id.and_then(|id| self.child_frames.get(&id).map(|c| c.generation));
        let index = self.dom_indices.entry(doc_id).or_default();
        index
            .prepare_query(&self.dom, doc_gen)
            .then(|| f(&self.dom, index))
    }

    pub(crate) fn lookup_or_record_fetch(
        &mut self,
        raw_url: &str,
        method: &str,
        headers: Vec<(String, String)>,
        body: Option<Vec<u8>>,
        credentials: WireCredentialsMode,
        timeout_ms: Option<u32>,
    ) -> Option<JsFetchResponse> {
        let normalized_method = method.to_ascii_uppercase();
        let body_hash = body.as_deref().map_or_else(String::new, fnv1a_64_hex);
        let credentials_str = credentials.as_header_str().to_owned();
        let resolved = self
            .base_url
            .as_deref()
            .and_then(|base| Url::parse(base).ok())
            .and_then(|base| base.join(raw_url).ok())
            .map(|u| u.to_string());
        for candidate in std::iter::once(raw_url).chain(resolved.as_deref()) {
            if let Some(resp) = self.fetch_cache.get(&(
                normalized_method.clone(),
                candidate.to_owned(),
                body_hash.clone(),
                credentials_str.clone(),
            )) {
                return Some(resp.clone());
            }
        }
        let recorded = resolved.unwrap_or_else(|| raw_url.to_owned());
        if self.pending_fetches.len() < MAX_PENDING_FETCHES
            && !self.pending_fetches.iter().any(|pf| {
                pf.url == recorded
                    && pf.method == normalized_method
                    && pf.body == body
                    && pf.credentials == credentials
            })
        {
            self.pending_fetches.push(JsPendingFetch {
                url: recorded,
                method: normalized_method,
                headers,
                body,
                credentials,
                timeout_ms,
            });
        }
        None
    }
}

/// Shared handle to [`DomBridgeState`] stored in `Vm` host state.
#[derive(Clone)]
pub(crate) struct BridgeData {
    inner: Rc<RefCell<DomBridgeState>>,
}

impl BridgeData {
    pub(crate) fn new(inner: Rc<RefCell<DomBridgeState>>) -> Self {
        Self { inner }
    }
}

/// Borrow [`DomBridgeState`] mutably for a short synchronous operation.
pub(crate) fn with_bridge<R>(vm: &Vm, f: impl FnOnce(&mut DomBridgeState) -> R) -> EcmaResult<R> {
    let data = get_vm_data::<BridgeData>(vm)
        .ok_or_else(|| EcmaError::TypeError("DOM bridge not initialized".into()))?;
    let mut guard = data
        .inner
        .try_borrow_mut()
        .map_err(|_| EcmaError::TypeError("DOM bridge re-entrancy error".into()))?;
    Ok(f(&mut guard))
}

/// Enforce the configured maximum string byte length.
pub(crate) fn check_string_limit(value: &str, max_bytes: usize, label: &str) -> EcmaResult<()> {
    if value.len() > max_bytes {
        return Err(range_error(&format!(
            "{label} exceeded maximum length of {max_bytes} bytes"
        )));
    }
    Ok(())
}

/// Convert argument `idx` to a string (empty when omitted).
#[must_use]
pub(crate) fn read_str_arg(vm: &Vm, args: &[JsValue], idx: usize) -> String {
    arg_str(vm, args, idx)
}

/// Register `console`, `document`, and `window` globals on `vm`.
pub(crate) fn install_dom_globals(
    vm: &mut Vm,
    state: Rc<RefCell<DomBridgeState>>,
) -> EcmaResult<Handle> {
    set_vm_data(vm, BridgeData::new(state));
    set_vm_data(vm, ListenerStore::default());
    set_vm_data(vm, LifecycleListenerStore::default());
    let _ = crate::js::iframe::ensure_child_window_store_root(vm);
    set_vm_data(vm, ChildRealmStore::default());
    let _ = install_dom_prototypes(vm)?;

    let console_obj = alloc_object(vm)?;
    define_method(vm, console_obj, "log", Box::new(console_log))?;
    install_console_extras(vm, console_obj)?;
    vm.set_global("console", JsValue::from_handle(console_obj));
    let document_obj = build_document_object_for(vm, None)?;
    let window_obj = vm
        .get_global("globalThis")
        .and_then(|v| v.as_handle())
        .map_or_else(|| alloc_object(vm), Ok)?;
    define_method(vm, window_obj, "scrollTo", Box::new(window_scroll_to))?;
    define_stateless_method(
        vm,
        window_obj,
        "addEventListener",
        window_add_event_listener,
    )?;
    define_stateless_method(
        vm,
        window_obj,
        "removeEventListener",
        window_remove_event_listener,
    )?;
    define_stateless_method(vm, window_obj, "dispatchEvent", window_dispatch_event)?;
    define_method(vm, window_obj, "postMessage", Box::new(window_post_message))?;
    set_prop(vm, window_obj, "screenX", js_num(0.0))?;
    set_prop(vm, window_obj, "screenY", js_num(0.0))?;
    for (k, v) in [("document", document_obj), ("console", console_obj)] {
        set_prop(vm, window_obj, k, JsValue::from_handle(v))?;
    }

    install_dom_constructors(vm, window_obj)?;
    install_dom_parser_api(vm, window_obj)?;
    install_post_message_queue(vm);
    install_event_constructors(vm, window_obj)?;
    install_window_web_apis(vm, window_obj)?;
    install_web_std_apis(vm, window_obj)?;
    install_blob_api(vm, window_obj)?;
    install_web_storage(vm, window_obj)?;
    install_crypto_api(vm, window_obj)?;
    install_mutation_observer(vm, window_obj)?;
    install_resize_observer(vm, window_obj)?;
    install_custom_elements_api(vm, window_obj)?;
    install_window_extras(vm, window_obj)?;
    install_extended_web_apis(vm, window_obj, document_obj)?;
    vm.set_global("globalThis", JsValue::from_handle(window_obj));
    crate::js::iframe_globals::record_builtin_global_names(vm, window_obj)?;
    let win_proxy = wrap_global_window_proxy(vm, window_obj)?;
    let win_val = JsValue::from_handle(win_proxy);
    let doc_val = JsValue::from_handle(document_obj);
    let loc_val = vm.get_global("location").unwrap_or_else(js_undef);
    crate::js::iframe_globals::record_parent_window_handles(vm, win_val, doc_val, loc_val);
    for name in ["window", "parent", "top", "self", "globalThis"] {
        set_prop(vm, window_obj, name, win_val)?;
        vm.set_global(name, win_val);
    }
    vm.set_global("document", doc_val);
    vm.register_host_fn(
        "scrollTo",
        Box::new(|vm, args| window_scroll_to(vm, js_undef(), args)),
    )?;
    for (name, func) in [
        (
            "addEventListener",
            (|vm, _, a| window_add_event_listener(vm, js_undef(), a))
                as fn(&mut Vm, JsValue, &[JsValue]) -> EcmaResult<JsValue>,
        ),
        ("removeEventListener", |vm, _, a| {
            window_remove_event_listener(vm, js_undef(), a)
        }),
        ("dispatchEvent", |vm, _, a| {
            window_dispatch_event(vm, js_undef(), a)
        }),
    ] {
        let f = vm.alloc_stateless_method(func)?;
        vm.set_global(name, f);
    }
    vm.register_host_fn(
        "postMessage",
        Box::new(|vm, args| window_post_message(vm, js_undef(), args)),
    )?;
    crate::js::frame_promise::install_frame_promise_then_wrapper(vm)?;
    Ok(win_proxy)
}

fn install_extended_web_apis(vm: &mut Vm, win: Handle, doc: Handle) -> EcmaResult<()> {
    if let Some(p) = crate::js::element::dom_prototypes(vm).map(|p| p.html_element_proto) {
        crate::js::focus_forms::install_section5_apis(vm, win, doc, p)?;
        crate::js::cssom_sheet::install_cssom_and_geometry_apis(vm, win, doc, p)?;
    }
    crate::js::streams::install_streams_apis(vm, win)?;
    crate::js::web_modern::install_modern_web_apis(vm, win, doc)?;
    crate::js::webaudio::install_webaudio_apis(vm, win)
}

pub(crate) fn wrap_global_window_proxy(vm: &mut Vm, window_obj: Handle) -> EcmaResult<Handle> {
    let handler = alloc_object(vm)?;
    define_method(
        vm,
        handler,
        "get",
        Box::new(|vm, _this, args| {
            let target = args.first().copied().unwrap_or_else(js_undef);
            let key = arg_str(vm, args, 1);
            let val = vm.get_property(target, &key)?;
            if !val.is_undefined() {
                return Ok(val);
            }
            Ok(vm.get_global(&key).unwrap_or_else(js_undef))
        }),
    )?;
    define_method(
        vm,
        handler,
        "set",
        Box::new(|vm, _this, args| {
            let target = args.first().copied().unwrap_or_else(js_undef);
            let key = arg_str(vm, args, 1);
            let val = args.get(2).copied().unwrap_or_else(js_undef);
            vm.set_property(target, &key, val)?;
            if key != "location" && !key.starts_with("__axp_") {
                vm.set_global(key, val);
            }
            Ok(js_bool(true))
        }),
    )?;
    define_method(
        vm,
        handler,
        "has",
        Box::new(|vm, _this, args| {
            let target = args.first().copied().unwrap_or_else(js_undef);
            let key = arg_str(vm, args, 1);
            if !vm.get_property(target, &key)?.is_undefined() {
                return Ok(js_bool(true));
            }
            Ok(js_bool(vm.get_global(&key).is_some()))
        }),
    )?;
    vm.heap.alloc(HeapObject::Proxy(JsProxy {
        target: JsValue::from_handle(window_obj),
        handler: JsValue::from_handle(handler),
        revoked: false,
        callable: false,
    }))
}

/// Construct a JS `document` object bound to `doc_id` (`None` = main document, `Some(slot)` = iframe).
pub(crate) fn build_document_object_for(vm: &mut Vm, doc_id: Option<u32>) -> EcmaResult<Handle> {
    let impl_obj = alloc_object(vm)?;
    define_method(
        vm,
        impl_obj,
        "createHTMLDocument",
        Box::new(document_create_html_document),
    )?;
    define_method(
        vm,
        impl_obj,
        "createDocument",
        Box::new(crate::js::dom_extras::document_create_document),
    )?;
    define_method(
        vm,
        impl_obj,
        "createDocumentType",
        Box::new(crate::js::dom_extras::document_create_document_type),
    )?;
    let doc_obj = install_host_data_object(vm, vm.object_proto(), DocumentHandle { doc_id })?;
    attach_document_methods(vm, doc_obj)?;
    let doc_name = js_str(vm, "#document")?;
    let compat = js_str(vm, "CSS1Compat")?;
    define_readonly_prop(vm, doc_obj, "nodeType", js_num(9.0))?;
    define_readonly_prop(vm, doc_obj, "nodeName", doc_name)?;
    define_readonly_prop(vm, doc_obj, "compatMode", compat)?;
    define_readonly_prop(
        vm,
        doc_obj,
        "implementation",
        JsValue::from_handle(impl_obj),
    )?;
    for &(k, v) in crate::js::dom_constructors::NODE_TYPE_CONSTANTS {
        define_readonly_prop(vm, doc_obj, k, js_num(v))?;
    }
    for name in crate::js::element::STANDARD_EVENT_HANDLER_PROPS.split_ascii_whitespace() {
        set_prop(vm, doc_obj, name, JsValue::null())?;
    }

    type DocGetter = fn(&mut Vm, JsValue, &[JsValue]) -> EcmaResult<JsValue>;
    for (name, getter) in [
        ("head", document_get_head as DocGetter),
        ("body", document_get_body),
        ("activeElement", document_get_body),
        ("documentElement", document_get_document_element),
        ("readyState", document_get_ready_state),
        ("baseURI", document_get_base_uri),
        ("URL", document_get_base_uri),
        ("documentURI", document_get_base_uri),
        ("defaultView", document_get_default_view),
    ] {
        define_accessor(vm, doc_obj, name, Some(Box::new(getter)), None)?;
    }
    for (name, getter, setter) in [
        (
            "location",
            document_get_location as DocGetter,
            document_set_location as DocGetter,
        ),
        ("title", document_get_title, document_set_title),
    ] {
        define_accessor(
            vm,
            doc_obj,
            name,
            Some(Box::new(getter)),
            Some(Box::new(setter)),
        )?;
    }
    Ok(doc_obj)
}

fn attach_document_methods(vm: &mut Vm, doc_obj: Handle) -> EcmaResult<()> {
    use crate::js::{dom_extras as ex, dom_ranges as dr, focus_forms as ff};
    type DocMethod = fn(&mut Vm, JsValue, &[JsValue]) -> EcmaResult<JsValue>;
    let methods: [(&str, DocMethod); 29] = [
        ("appendChild", crate::js::element::element_append_child),
        ("insertBefore", dr::element_insert_before_impl),
        ("removeChild", ex::element_remove_child),
        ("replaceChild", ex::el_replace_child),
        ("hasChildNodes", ex::node_has_child_nodes),
        ("getElementById", document_get_element_by_id),
        ("getElementsByTagName", document_get_elements_by_tag_name),
        (
            "getElementsByClassName",
            document_get_elements_by_class_name,
        ),
        ("querySelector", document_query_selector),
        ("querySelectorAll", document_query_selector_all),
        ("createElement", document_create_element),
        ("createElementNS", document_create_element_ns),
        ("createTextNode", |vm, t, a| {
            create_data_node(vm, t, a, false)
        }),
        ("createComment", |vm, t, a| create_data_node(vm, t, a, true)),
        ("createEvent", document_create_event),
        ("createDocumentFragment", document_create_document_fragment),
        ("importNode", dr::document_import_node),
        ("createRange", document_create_range),
        ("createTreeWalker", document_create_tree_walker),
        ("createNodeIterator", ff::document_create_node_iterator),
        ("getSelection", document_get_selection),
        ("hasFocus", |_, _, _| Ok(JsValue::from_bool(true))),
        ("elementFromPoint", document_element_from_point),
        ("addEventListener", document_add_event_listener),
        ("removeEventListener", document_remove_event_listener),
        ("write", document_write),
        ("writeln", document_writeln),
        ("open", document_open),
        ("close", document_close),
    ];
    for (name, f) in methods {
        define_stateless_method(vm, doc_obj, name, f)?;
    }
    Ok(())
}

fn document_get_selection(vm: &mut Vm, _this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let Some(win) = vm.get_global("window").and_then(|v| v.as_handle()) else {
        return Ok(JsValue::null());
    };
    let sel_fn = crate::js::ecmar_rt::get_prop(vm, win, "getSelection")?;
    vm.call_value(sel_fn, JsValue::from_handle(win), args)
}

fn console_log(vm: &mut Vm, _this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let max_bytes = with_bridge(vm, |state| state.limits.max_string_bytes)?;
    let (mut parts, mut total) = (Vec::with_capacity(args.len()), 0usize);
    for arg in args {
        let part = vm.format_value(*arg);
        total = total.saturating_add(part.len()).saturating_add(1);
        if total > max_bytes {
            return Err(range_error(&format!(
                "console.log message exceeded maximum length of {max_bytes} bytes"
            )));
        }
        parts.push(part);
    }
    let line = parts.join(" ");
    with_bridge(vm, |state| {
        if state.console_logs.len() < state.limits.max_console_logs {
            state.console_logs.push(line);
        }
    })?;
    Ok(JsValue::undefined())
}

fn window_scroll_to(vm: &mut Vm, _this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let clamp = |idx: usize| {
        let raw = args.get(idx).copied().map_or(0.0, |v| vm.to_number(v));
        if raw.is_finite() {
            (raw as f32).clamp(0.0, MAX_SCROLL_COORD)
        } else {
            0.0
        }
    };
    let (x, y) = (clamp(0), clamp(1));
    with_bridge(vm, |state| state.scroll_to = Some((x, y)))?;
    Ok(JsValue::undefined())
}

fn alloc_dom_node(
    vm: &mut Vm,
    doc_id: Option<u32>,
    kind: NodeKind,
    limit_msg: &'static str,
) -> EcmaResult<JsValue> {
    let handle = with_bridge(vm, |state| {
        if state.created_elements >= state.limits.max_created_elements {
            return Ok(None);
        }
        let Some((dom, mutated, _, _)) = state.target_dom_mut_parts(doc_id) else {
            return Err(EcmaError::TypeError("detached iframe document".into()));
        };
        let slot = dom.alloc_slot(kind, Vec::new());
        let generation = dom.get(slot).map_or(0, |node| node.generation);
        *mutated = true;
        state.created_elements = state.created_elements.saturating_add(1);
        Ok(Some(ElementHandle {
            slot,
            generation,
            doc_id,
        }))
    })??
    .ok_or_else(|| range_error(limit_msg))?;
    Ok(JsValue::from_handle(make_element_object(handle, vm)?))
}

fn wrap_opt_element(vm: &mut Vm, found: Option<ElementHandle>) -> EcmaResult<JsValue> {
    match found {
        Some(handle) => Ok(JsValue::from_handle(make_element_object(handle, vm)?)),
        None => Ok(JsValue::null()),
    }
}

fn find_simple_in_doc(
    vm: &Vm,
    doc_id: Option<u32>,
    simple: SimpleSelector<'_>,
) -> EcmaResult<Option<ElementHandle>> {
    with_doc_dom(vm, doc_id, |state| {
        state
            .with_dom_index_if_ready(doc_id, |dom, index| {
                index
                    .first_simple(simple)
                    .and_then(|slot| slot_to_handle(dom, slot, doc_id))
            })
            .unwrap_or_else(|| find_first_simple(&state.dom, simple, doc_id))
    })
}

fn document_get_element_by_id(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let doc_id = read_doc_id(vm, this);
    let id = arg_str_cow(vm, args, 0);
    let found = find_simple_in_doc(vm, doc_id, SimpleSelector::Id(id.as_ref()))?;
    wrap_opt_element(vm, found)
}

fn document_query_selector(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let doc_id = read_doc_id(vm, this);
    let selector = arg_str_cow(vm, args, 0);
    let max_bytes = with_bridge(vm, |state| state.limits.max_string_bytes)?;
    check_string_limit(&selector, max_bytes, "selector")?;
    let found = if let Some(simple) = classify_simple_selector(&selector) {
        find_simple_in_doc(vm, doc_id, simple)?
    } else {
        let list = parse_selector_cached(&selector)
            .map_err(|()| throw_dom_exception(vm, "SyntaxError", "invalid selector"))?;
        with_doc_dom(vm, doc_id, |state| {
            if let Some(Some(indexed)) = state.with_dom_index_if_ready(doc_id, |dom, index| {
                query_list_indexed(dom, index, &list, None, doc_id, 1)
            }) {
                return indexed.into_iter().next();
            }
            find_all_matching(
                &state.dom,
                |slot| selector_list_matches(&state.dom, slot.slot_index, &list),
                1,
            )
            .into_iter()
            .next()
            .map(|mut h| {
                h.doc_id = doc_id;
                h
            })
        })?
    };
    wrap_opt_element(vm, found)
}

fn document_create_element(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let doc_id = read_doc_id(vm, this);
    let raw_tag = read_str_arg(vm, args, 0);
    let max_bytes = with_bridge(vm, |state| state.limits.max_string_bytes)?;
    check_string_limit(&raw_tag, max_bytes, "tag name")?;
    if !crate::js::dom_extras::is_valid_xml_name(&raw_tag) {
        return Err(crate::js::ecmar_rt::throw_dom_exception(
            vm,
            "InvalidCharacterError",
            "invalid tag name",
        ));
    }
    let tag = raw_tag.to_ascii_lowercase();
    let is_custom = tag.contains('-');
    let el = alloc_dom_node(
        vm,
        doc_id,
        NodeKind::Element { tag },
        "createElement limit exceeded",
    )?;
    if is_custom && let Some(h) = crate::js::element::read_handle_from_value(vm, el) {
        crate::js::dom_constructors::try_upgrade_custom_element(vm, h)?;
    }
    Ok(el)
}

fn create_data_node(
    vm: &mut Vm,
    this: JsValue,
    args: &[JsValue],
    comment: bool,
) -> EcmaResult<JsValue> {
    let doc_id = read_doc_id(vm, this);
    let text = read_str_arg(vm, args, 0);
    let max_bytes = with_bridge(vm, |state| state.limits.max_string_bytes)?;
    let label = if comment { "comment node" } else { "text node" };
    check_string_limit(&text, max_bytes, label)?;
    let (kind, msg) = if comment {
        (NodeKind::Comment(text), "createComment limit exceeded")
    } else {
        (NodeKind::Text(text), "createTextNode limit exceeded")
    };
    alloc_dom_node(vm, doc_id, kind, msg)
}

fn find_child_tag(dom: &SlabDom, parent: u32, tag: &str) -> Option<u32> {
    dom.get(parent)?.children.iter().copied().find(|&c| {
        dom.get(c)
            .and_then(|n| n.tag())
            .is_some_and(|t| t.eq_ignore_ascii_case(tag))
    })
}

fn find_html_child(dom: &SlabDom, tag: &str) -> Option<u32> {
    let html = find_child_tag(dom, dom.document_slot(), "html")?;
    find_child_tag(dom, html, tag)
}

pub(crate) fn find_head_slot_fast(dom: &SlabDom) -> Option<u32> {
    find_html_child(dom, "head")
}

pub(crate) fn find_body_slot_fast(dom: &SlabDom) -> Option<u32> {
    find_html_child(dom, "body")
}

pub(crate) fn find_title_slot_fast(dom: &SlabDom) -> Option<u32> {
    let is_title =
        |s: &crate::dom::NodeSlot| s.tag().is_some_and(|t| t.eq_ignore_ascii_case("title"));
    find_head_slot_fast(dom)
        .and_then(|h| find_child_tag(dom, h, "title"))
        .or_else(|| find_first_matching(dom, is_title).map(|h| h.slot))
}

fn document_get_body(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let doc_id = read_doc_id(vm, this);
    let found = with_target_dom(vm, doc_id, |dom, _, _| {
        find_body_slot_fast(dom).and_then(|slot| slot_to_handle(dom, slot, doc_id))
    })?;
    wrap_opt_element(vm, found)
}
