//! Bounded global DOM bridge (`console`, `document`, `window`) for `ecmar`.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use axp_browser_ipc::WireCredentialsMode;
use ecmar::heap::{HeapObject, JsProxy};
use ecmar::{EcmaError, EcmaResult, Handle, JsValue, Vm};

use crate::css::selector_list_matches;
use crate::dom::{NodeKind, SlabDom};
use crate::engine::{CrossAgentMessage, EngineFrameTree};
use crate::js::backend::{JsFetchResponse, JsLimits};
use crate::js::crypto::install_crypto_api;
pub(crate) use crate::js::dom_bridge_doc::{
    build_document_object_for, find_body_slot_fast, find_title_slot_fast,
};
use crate::js::dom_constructors::{
    LifecycleListenerStore, install_dom_constructors, window_add_event_listener,
    window_dispatch_event, window_remove_event_listener,
};
pub(crate) use crate::js::dom_constructors::{dispatch_lifecycle_event, dispatch_window_event_obj};
use crate::js::dom_extras::{install_console_extras, install_window_extras};
use crate::js::ecmar_rt::{
    alloc_object, arg_str, cache_wrapper, define_method, define_stateless_method, evict_wrappers,
    get_cached_wrapper, get_vm_data, js_bool, js_num, js_undef, range_error, set_prop, set_vm_data,
    throw_dom_exception,
};
use crate::js::element::{ElementHandle, install_dom_prototypes, make_element_object};
use crate::js::events::{ListenerStore, install_event_constructors};
use crate::js::iframe::{ChildFrameDoc, read_doc_id, with_doc_dom};
use crate::js::location::{
    install_dom_parser_api, install_post_message_queue, window_post_message,
};
use crate::js::media_mse::install_blob_api;
use crate::js::observer::{install_mutation_observer, install_resize_observer};
use crate::js::shadow::install_custom_elements_api;
use crate::js::web_apis::{
    DomLookupIndex, SimpleSelector, arg_str_cow, classify_simple_selector, find_all_matching,
    find_first_simple, install_window_web_apis, parse_selector_cached, query_list_indexed,
    slot_to_handle,
};
use crate::js::web_std::install_web_std_apis;
use crate::js::web_storage::install_web_storage;

const MAX_SCROLL_COORD: f32 = 1_000_000.0;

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

pub use crate::js::http_cache::JsPendingFetch;
use crate::js::http_cache::{FetchCacheMode, FetchCacheStore};

/// Per-renderer fetch response delivery and HTTP cache store.
pub(crate) type FetchCacheMap = FetchCacheStore;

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
    pub(crate) fetch_cache: FetchCacheMap,
    pub(crate) pending_fetches: Vec<JsPendingFetch>,
    pub(crate) settled_fetch_ids: Vec<u64>,
    pub(crate) cancelled_fetch_ids: Vec<u64>,
    pub(crate) local_storage_by_origin: HashMap<String, HashMap<String, String>>,
    pub(crate) session_storage_by_origin: HashMap<String, HashMap<String, String>>,
    pub(crate) cookies_by_host: HashMap<(String, String), Vec<super::dom_bridge_doc::DocCookie>>,
    pub(crate) pending_cookie_writes: Vec<(String, String)>,
    pub(crate) outbound_agent_messages: Vec<CrossAgentMessage>,
    pub(crate) removed_frame_ids: Vec<u64>,
    pub(crate) written_script_slots: Vec<(u32, u32)>,
    pub(crate) child_frames: HashMap<u32, ChildFrameDoc>,
    pub(crate) frame_tree: EngineFrameTree,
    pub(crate) dom_indices: HashMap<Option<u32>, DomLookupIndex>,
    pub(crate) element_namespaces: HashMap<(Option<u32>, u32, u32), Option<String>>,
    pub(crate) active_doc: Option<u32>,
    /// Active `<script>` element `(doc_id, slot, generation)` while executing a classic script.
    pub(crate) current_script: Option<(Option<u32>, u32, u32)>,
    origin: Instant,
    time_origin_ms: f64,
}

impl DomBridgeState {
    pub(crate) fn new(
        dom: SlabDom,
        limits: JsLimits,
        base_url: Option<String>,
        fetch_cache: FetchCacheMap,
        mut local_storage: HashMap<String, String>,
        session_storage: HashMap<String, String>,
    ) -> Self {
        let time_origin_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0.0, |d| d.as_secs_f64() * 1000.0);
        let mut local_storage_by_origin = HashMap::new();
        let mut session_storage_by_origin = HashMap::new();
        let top_origin = super::dom_bridge_doc::origin_from_url_str(base_url.as_deref());
        let frame_tree = EngineFrameTree::new(0, base_url.as_deref().unwrap_or(""));
        let mut cookies_by_host = HashMap::new();
        super::dom_bridge_doc::sync_cookies_from_local_storage_map(
            base_url.as_deref(),
            &mut cookies_by_host,
            &mut local_storage,
        );
        local_storage_by_origin.insert(top_origin.clone(), local_storage);
        session_storage_by_origin.insert(top_origin, session_storage);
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
            settled_fetch_ids: Vec::new(),
            cancelled_fetch_ids: Vec::new(),
            local_storage_by_origin,
            session_storage_by_origin,
            cookies_by_host,
            pending_cookie_writes: Vec::new(),
            outbound_agent_messages: Vec::new(),
            removed_frame_ids: Vec::new(),
            written_script_slots: Vec::new(),
            child_frames: HashMap::new(),
            frame_tree,
            dom_indices: HashMap::new(),
            element_namespaces: HashMap::new(),
            active_doc: None,
            current_script: None,
            origin: Instant::now(),
            time_origin_ms,
        }
    }

    pub(crate) fn top_document_origin(&self) -> String {
        super::dom_bridge_doc::origin_from_url_str(self.base_url.as_deref())
    }

    pub(crate) fn sync_top_storage_in(
        &mut self,
        mut local: HashMap<String, String>,
        session: HashMap<String, String>,
    ) {
        super::dom_bridge_doc::sync_cookies_from_local_storage_map(
            self.base_url.as_deref(),
            &mut self.cookies_by_host,
            &mut local,
        );
        let origin = self.top_document_origin();
        self.local_storage_by_origin.insert(origin.clone(), local);
        self.session_storage_by_origin.insert(origin, session);
    }

    pub(crate) fn sync_top_storage_out(
        &mut self,
    ) -> (HashMap<String, String>, HashMap<String, String>) {
        let origin = self.top_document_origin();
        let l = self
            .local_storage_by_origin
            .remove(&origin)
            .unwrap_or_default();
        let s = self
            .session_storage_by_origin
            .remove(&origin)
            .unwrap_or_default();
        (l, s)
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

    /// Return the active document's URL (child iframe URL when executing in a child frame, else `base_url`).
    /// Return the active document's own URL (`about:srcdoc`, `about:blank`, child URL, or root URL).
    pub(crate) fn active_document_url(&self) -> Option<&str> {
        if let Some(doc_id) = self.active_doc
            && let Some(child) = self.child_frames.get(&doc_id)
            && !child.url.is_empty()
        {
            return Some(child.url.as_str());
        }
        self.base_url.as_deref()
    }

    /// Return the base URL used for relative URL resolution and origin inheritance for `doc_id`.
    pub(crate) fn document_base_url_for(&self, doc_id: Option<u32>) -> Option<&str> {
        if let Some(id) = doc_id
            && let Some(child) = self.child_frames.get(&id)
        {
            if !child.url.is_empty() && child.url != "about:blank" && child.url != "about:srcdoc" {
                return Some(child.url.as_str());
            }
            if let Some(ref inherited) = child.inherited_origin_url
                && !inherited.is_empty()
            {
                return Some(inherited.as_str());
            }
        }
        self.base_url.as_deref()
    }

    /// Return the serialized origin (`"scheme://host[:port]"` or `"null"`) for `doc_id`.
    pub(crate) fn document_origin_for(&self, doc_id: Option<u32>) -> String {
        if let Some(id) = doc_id
            && let Some(child) = self.child_frames.get(&id)
            && child.opaque_origin
        {
            return "null".to_owned();
        }
        let Some(url) = self.document_base_url_for(doc_id) else {
            return "null".to_owned();
        };
        url::Url::parse(url).map_or_else(
            |_| "null".to_owned(),
            |u| {
                let o = u.origin();
                if o.is_tuple() {
                    o.ascii_serialization()
                } else {
                    "null".to_owned()
                }
            },
        )
    }

    /// Return the serialized origin of the currently executing document.
    pub(crate) fn active_document_origin(&self) -> String {
        self.document_origin_for(self.active_doc)
    }

    /// Return `true` when `doc_a` and `doc_b` are same-origin per the HTML standard.
    ///
    /// Sandboxed documents have unique opaque origins and are never same-origin with another
    /// document. Unsandboxed `about:blank` / `about:srcdoc` documents inherit their creator's
    /// origin by identity even when the creator itself has an opaque origin.
    pub(crate) fn is_same_origin_docs(&self, doc_a: Option<u32>, doc_b: Option<u32>) -> bool {
        if doc_a == doc_b {
            return true;
        }
        let is_sandboxed = |doc: Option<u32>| {
            doc.and_then(|id| self.child_frames.get(&id))
                .is_some_and(|c| c.opaque_origin)
        };
        if is_sandboxed(doc_a) || is_sandboxed(doc_b) {
            return false;
        }
        let oa = self.document_origin_for(doc_a);
        let ob = self.document_origin_for(doc_b);
        if oa != "null" && ob != "null" {
            return oa == ob;
        }
        let is_inherited = |doc: Option<u32>| {
            doc.is_none()
                || doc
                    .and_then(|id| self.child_frames.get(&id))
                    .is_none_or(|c| {
                        c.url.is_empty()
                            || c.url.eq_ignore_ascii_case("about:blank")
                            || c.url.eq_ignore_ascii_case("about:srcdoc")
                    })
        };
        oa == "null" && ob == "null" && is_inherited(doc_a) && is_inherited(doc_b)
    }

    /// Return `true` when the currently active document has a sandboxed opaque origin.
    pub(crate) fn active_doc_is_opaque(&self) -> bool {
        self.active_doc
            .and_then(|id| self.child_frames.get(&id))
            .is_some_and(|c| c.opaque_origin)
    }

    /// Check the RFC 9111 GET HTTP cache for this request; on miss, allocate a unique
    /// `request_id` and push an un-deduplicated [`JsPendingFetch`] for host fulfillment.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn lookup_or_record_fetch(
        &mut self,
        raw_url: &str,
        method: &str,
        headers: Vec<(String, String)>,
        body: Option<Vec<u8>>,
        credentials: WireCredentialsMode,
        timeout_ms: Option<u32>,
        cache_mode: FetchCacheMode,
    ) -> Result<JsFetchResponse, u64> {
        let base_url = self.document_base_url_for(self.active_doc);
        let req_origin = self.active_document_origin();
        match self.fetch_cache.resolve_or_build_pending(
            base_url,
            &req_origin,
            raw_url,
            method,
            headers,
            body,
            credentials,
            timeout_ms,
            cache_mode,
        ) {
            Ok(resp) => Ok(resp),
            Err(pending) => {
                let id = pending.request_id;
                self.pending_fetches.push(*pending);
                Err(id)
            }
        }
    }

    /// Consume a delivered response by its unique `request_id` and mark it for eviction.
    pub(crate) fn take_fetch_response_by_id(&mut self, request_id: u64) -> Option<JsFetchResponse> {
        let resp = self.fetch_cache.take_by_id(request_id)?;
        self.settled_fetch_ids.push(request_id);
        Some(resp)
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
    let _ = install_dom_prototypes(vm)?;
    if let Some(node_proto) = crate::js::element::dom_prototypes(vm).map(|p| p.node_proto) {
        define_stateless_method(
            vm,
            node_proto,
            "getRootNode",
            crate::js::dom_bridge_doc::node_get_root_node,
        )?;
    }

    let console_obj = alloc_object(vm)?;
    define_method(vm, console_obj, "log", Box::new(console_log))?;
    install_console_extras(vm, console_obj)?;
    vm.set_global("console", JsValue::from_handle(console_obj));
    let document_obj = build_document_object_for(vm, None)?;
    set_vm_data(
        vm,
        crate::js::dom_bridge_doc::MainDocumentHandle(document_obj),
    );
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
    install_window_global_bindings(vm, window_obj, win_val, doc_val)?;
    crate::js::frame_promise::install_frame_promise_then_wrapper(vm)?;
    #[cfg(feature = "site-replay")]
    crate::js::replay_env::install_replay_env(vm, window_obj)?;
    Ok(win_proxy)
}

/// Pinned handle to the agent's true root `window` object (unaffected by `with_child_frame_globals` swaps).
#[derive(Clone, Copy)]
pub(crate) struct RootWindowRef(pub(crate) Handle);

fn install_window_global_bindings(
    vm: &mut Vm,
    window_obj: Handle,
    win_val: JsValue,
    doc_val: JsValue,
) -> EcmaResult<()> {
    set_vm_data(vm, RootWindowRef(window_obj));
    for name in ["window", "parent", "top", "self", "globalThis", "frames"] {
        set_prop(vm, window_obj, name, win_val)?;
        vm.set_global(name, win_val);
    }
    set_prop(vm, window_obj, "opener", JsValue::null())?;
    vm.set_global("opener", JsValue::null());
    set_prop(vm, window_obj, "closed", js_bool(false))?;
    vm.set_global("closed", js_bool(false));
    crate::js::ecmar_rt::define_accessor(
        vm,
        window_obj,
        "name",
        Some(Box::new(|vm, _this, _args| {
            let name = with_bridge(vm, |state| {
                let fid = state
                    .frame_tree
                    .frame_id_for_doc(state.active_doc)
                    .unwrap_or_else(|| state.frame_tree.root_frame_id());
                state
                    .frame_tree
                    .node(fid)
                    .map(|n| n.name.clone())
                    .unwrap_or_default()
            })?;
            crate::js::ecmar_rt::js_str(vm, &name)
        })),
        Some(Box::new(|vm, _this, args| {
            let name = arg_str(vm, args, 0);
            with_bridge(vm, |state| {
                let fid = state
                    .frame_tree
                    .frame_id_for_doc(state.active_doc)
                    .unwrap_or_else(|| state.frame_tree.root_frame_id());
                state.frame_tree.set_name(fid, &name);
            })?;
            Ok(js_undef())
        })),
    )?;
    for name in ["close", "focus", "blur"] {
        let f = vm.alloc_stateless_method(crate::js::cross_origin::cross_origin_noop_fn)?;
        set_prop(vm, window_obj, name, f)?;
        vm.set_global(name, f);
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
    )
}

fn install_extended_web_apis(vm: &mut Vm, win: Handle, doc: Handle) -> EcmaResult<()> {
    if let Some(p) = crate::js::element::dom_prototypes(vm).map(|p| p.html_element_proto) {
        crate::js::focus_forms::install_section5_apis(vm, win, doc, p)?;
        crate::js::cssom_sheet::install_cssom_and_geometry_apis(vm, win, doc, p)?;
    }
    crate::js::streams::install_streams_apis(vm, win)?;
    crate::js::css_api::install_css_api(vm, win)?;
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
            if key == "length" {
                let count = crate::js::cross_origin::connected_iframe_count(vm, None)?;
                return Ok(crate::js::ecmar_rt::js_num(count as f64));
            }
            if !key.is_empty()
                && key.bytes().all(|b| b.is_ascii_digit())
                && let Ok(idx) = key.parse::<usize>()
            {
                return crate::js::cross_origin::connected_iframe_window_at(vm, None, idx);
            }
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

pub(super) fn alloc_dom_node(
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

pub(super) fn wrap_opt_element(vm: &mut Vm, found: Option<ElementHandle>) -> EcmaResult<JsValue> {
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

pub(super) fn document_get_element_by_id(
    vm: &mut Vm,
    this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    let doc_id = read_doc_id(vm, this);
    let id = arg_str_cow(vm, args, 0);
    let found = find_simple_in_doc(vm, doc_id, SimpleSelector::Id(id.as_ref()))?;
    wrap_opt_element(vm, found)
}

pub(super) fn document_query_selector(
    vm: &mut Vm,
    this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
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
