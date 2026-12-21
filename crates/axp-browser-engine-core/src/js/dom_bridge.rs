//! Bounded global DOM bridge (`console`, `document`, `window`) for `boa_engine`.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use axp_browser_ipc::{WireCredentialsMode, fnv1a_64_hex};
use boa_engine::object::{FunctionObjectBuilder, ObjectInitializer};
use boa_engine::property::Attribute;
use boa_engine::{
    Context, Finalize, JsArgs, JsData, JsNativeError, JsObject, JsResult, JsString, JsValue,
    NativeFunction, Trace, js_string,
};
use boa_gc::GcRefCell;
use url::Url;

use crate::css::{parse_selector_list_strict, selector_list_matches};
use crate::dom::{NodeKind, SlabDom};
use crate::js::backend::{JsFetchResponse, JsLimits};
use crate::js::crypto::install_crypto_api;
use crate::js::dom_constructors::{
    LifecycleListenerStore, document_add_event_listener, document_remove_event_listener,
    install_dom_constructors, window_add_event_listener, window_dispatch_event,
    window_remove_event_listener,
};
pub(crate) use crate::js::dom_constructors::{dispatch_lifecycle_event, dispatch_window_event};
use crate::js::dom_extras::{
    document_create_element_ns, document_create_html_document, document_get_document_element,
    document_get_elements_by_class_name, document_get_elements_by_tag_name, document_get_head,
    install_console_extras, install_window_extras,
};
use crate::js::element::{ElementHandle, make_element_object, set_text_content};
use crate::js::events::{ListenerStore, document_create_event, install_event_constructors};
use crate::js::iframe::{
    ChildFrameDoc, ChildWindowStore, DocumentHandle, read_doc_id, with_doc_dom,
};
use crate::js::location::{
    document_get_base_uri, document_get_default_view, document_get_location,
    document_get_ready_state, install_dom_parser_api, install_post_message_queue,
    window_post_message,
};
use crate::js::media_mse::install_blob_api;
use crate::js::observer::{
    document_create_document_fragment, document_create_range, document_create_tree_walker,
    document_element_from_point, install_mutation_observer, install_resize_observer,
};
use crate::js::shadow::install_custom_elements_api;
use crate::js::web_apis::{
    document_query_selector_all, find_all_matching, find_first_matching, install_window_web_apis,
    make_dom_exception_error,
};
use crate::js::web_std::install_web_std_apis;
use crate::js::web_storage::install_web_storage;

const MAX_SCROLL_COORD: f32 = 1_000_000.0;
const MAX_PENDING_FETCHES: usize = 16;
const MAX_ELEMENT_WRAPPERS: usize = 65_536;

type ElementWrapperKey = (Option<u32>, u32, u32);

/// Per-`Context` identity cache mapping `(doc_id, slot, generation)` to its JS element wrapper.
#[derive(Default, Trace, Finalize, JsData)]
pub(crate) struct ElementWrapperCache {
    pub(crate) entries: GcRefCell<HashMap<ElementWrapperKey, JsObject>>,
}

/// Look up a cached JS element wrapper by `(doc_id, slot, generation)`.
pub(crate) fn get_cached_element_wrapper(
    context: &Context,
    doc_id: Option<u32>,
    slot: u32,
    generation: u32,
) -> Option<JsObject> {
    let cache = context.get_data::<ElementWrapperCache>()?;
    cache
        .entries
        .try_borrow()
        .ok()?
        .get(&(doc_id, slot, generation))
        .cloned()
}

/// Insert a JS element wrapper into the per-`Context` identity cache.
pub(crate) fn cache_element_wrapper(
    context: &Context,
    doc_id: Option<u32>,
    slot: u32,
    generation: u32,
    obj: JsObject,
) {
    let Some(cache) = context.get_data::<ElementWrapperCache>() else {
        return;
    };
    let Ok(mut map) = cache.entries.try_borrow_mut() else {
        return;
    };
    if map.len() >= MAX_ELEMENT_WRAPPERS {
        let _ = with_bridge(context, |state| {
            map.retain(|&(d, s, g), _| match d {
                None => state.dom.get_checked(s, g).is_some(),
                Some(id) => state
                    .child_frames
                    .get(&id)
                    .is_some_and(|f| f.dom.get_checked(s, g).is_some()),
            });
        });
        if map.len() >= MAX_ELEMENT_WRAPPERS {
            return;
        }
    }
    map.insert((doc_id, slot, generation), obj);
}

/// Evict removed nodes' cached JS wrappers.
pub(crate) fn evict_element_wrappers(context: &Context, doc_id: Option<u32>, nodes: &[(u32, u32)]) {
    let Some(cache) = context.get_data::<ElementWrapperCache>() else {
        return;
    };
    if let Ok(mut map) = cache.entries.try_borrow_mut() {
        for &(slot, generation) in nodes {
            map.remove(&(doc_id, slot, generation));
        }
    }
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

/// GC-compatible wrapper storing a shared handle to [`DomBridgeState`] inside [`Context`].
#[derive(Clone, Trace, Finalize, JsData)]
pub(crate) struct BridgeData {
    #[unsafe_ignore_trace]
    inner: Rc<RefCell<DomBridgeState>>,
}

impl BridgeData {
    pub(crate) fn new(inner: Rc<RefCell<DomBridgeState>>) -> Self {
        Self { inner }
    }
}

/// Register `console`, `document`, and `window` globals on `context`.
pub(crate) fn install_dom_globals(
    context: &mut Context,
    state: Rc<RefCell<DomBridgeState>>,
) -> JsResult<()> {
    context.insert_data(BridgeData::new(state));
    context.insert_data(ElementWrapperCache::default());
    context.insert_data(ListenerStore::default());
    context.insert_data(LifecycleListenerStore::default());
    context.insert_data(ChildWindowStore::default());

    let console_obj = ObjectInitializer::new(context)
        .function(
            NativeFunction::from_fn_ptr(console_log),
            js_string!("log"),
            0,
        )
        .build();
    install_console_extras(context, &console_obj)?;
    context.register_global_property(js_string!("console"), console_obj, Attribute::all())?;

    let document_obj = build_document_object(context);
    let window_obj = context.global_object();
    for (name, len, f) in [
        (
            "scrollTo",
            2,
            window_scroll_to as fn(&JsValue, &[JsValue], &mut Context) -> JsResult<JsValue>,
        ),
        ("addEventListener", 2, window_add_event_listener),
        ("removeEventListener", 2, window_remove_event_listener),
        ("dispatchEvent", 1, window_dispatch_event),
        ("postMessage", 2, window_post_message),
    ] {
        let func = make_accessor_fn(context, name, len, f);
        window_obj.set(JsString::from(name), func, false, context)?;
    }
    window_obj.set(js_string!("screenX"), 0, false, context)?;
    window_obj.set(js_string!("screenY"), 0, false, context)?;
    window_obj.set(js_string!("document"), document_obj.clone(), false, context)?;

    install_dom_constructors(context, &window_obj)?;
    install_dom_parser_api(context, &window_obj)?;
    install_post_message_queue(context);
    install_event_constructors(context, &window_obj)?;
    install_window_web_apis(context, &window_obj)?;
    install_web_std_apis(context, &window_obj)?;
    install_blob_api(context, &window_obj)?;
    install_web_storage(context, &window_obj)?;
    install_crypto_api(context, &window_obj)?;
    install_mutation_observer(context, &window_obj)?;
    install_resize_observer(context, &window_obj)?;
    install_custom_elements_api(context, &window_obj)?;
    install_window_extras(context, &window_obj)?;
    window_obj.set(js_string!("parent"), window_obj.clone(), false, context)?;
    window_obj.set(js_string!("top"), window_obj.clone(), false, context)?;
    window_obj.set(js_string!("self"), window_obj.clone(), false, context)?;
    context.register_global_property(js_string!("document"), document_obj, Attribute::all())?;
    context.register_global_property(js_string!("window"), window_obj.clone(), Attribute::all())?;
    context.register_global_property(js_string!("parent"), window_obj.clone(), Attribute::all())?;
    context.register_global_property(js_string!("top"), window_obj.clone(), Attribute::all())?;
    context.register_global_property(js_string!("self"), window_obj, Attribute::all())?;
    Ok(())
}

pub(crate) fn make_accessor_fn(
    context: &mut Context,
    name: &str,
    length: usize,
    func: fn(&JsValue, &[JsValue], &mut Context) -> JsResult<JsValue>,
) -> boa_engine::object::builtins::JsFunction {
    FunctionObjectBuilder::new(context.realm(), NativeFunction::from_fn_ptr(func))
        .name(JsString::from(name))
        .length(length)
        .constructor(false)
        .build()
}

fn build_document_object(context: &mut Context) -> JsObject {
    build_document_object_for(context, None)
}

/// Construct a JS `document` object bound to `doc_id` (`None` = main document, `Some(slot)` = iframe).
pub(crate) fn build_document_object_for(context: &mut Context, doc_id: Option<u32>) -> JsObject {
    let body_getter = make_accessor_fn(context, "get body", 0, document_get_body);
    let head_getter = make_accessor_fn(context, "get head", 0, document_get_head);
    let active_el_getter = make_accessor_fn(context, "get activeElement", 0, document_get_body);
    let doc_el_getter = make_accessor_fn(
        context,
        "get documentElement",
        0,
        document_get_document_element,
    );
    let title_getter = make_accessor_fn(context, "get title", 0, document_get_title);
    let title_setter = make_accessor_fn(context, "set title", 1, document_set_title);
    let ready_getter = make_accessor_fn(context, "get readyState", 0, document_get_ready_state);
    let base_uri_getter = make_accessor_fn(context, "get baseURI", 0, document_get_base_uri);
    let view_getter = make_accessor_fn(context, "get defaultView", 0, document_get_default_view);
    let location_getter = make_accessor_fn(context, "get location", 0, document_get_location);
    let impl_obj = ObjectInitializer::new(context)
        .function(
            NativeFunction::from_fn_ptr(document_create_html_document),
            js_string!("createHTMLDocument"),
            1,
        )
        .build();

    let ro_attrs = Attribute::READONLY | Attribute::ENUMERABLE;
    let accessor_attrs = Attribute::CONFIGURABLE | Attribute::ENUMERABLE;
    let mut builder = ObjectInitializer::with_native_data(DocumentHandle { doc_id }, context);
    attach_document_methods(&mut builder);
    builder
        .property(js_string!("nodeType"), 9, ro_attrs)
        .property(js_string!("nodeName"), js_string!("#document"), ro_attrs)
        .property(js_string!("compatMode"), js_string!("CSS1Compat"), ro_attrs)
        .property(js_string!("implementation"), impl_obj, ro_attrs)
        .accessor(js_string!("head"), Some(head_getter), None, accessor_attrs)
        .accessor(js_string!("body"), Some(body_getter), None, accessor_attrs)
        .accessor(
            js_string!("activeElement"),
            Some(active_el_getter),
            None,
            accessor_attrs,
        )
        .accessor(
            js_string!("documentElement"),
            Some(doc_el_getter),
            None,
            accessor_attrs,
        )
        .accessor(
            js_string!("title"),
            Some(title_getter),
            Some(title_setter),
            accessor_attrs,
        )
        .accessor(
            js_string!("readyState"),
            Some(ready_getter),
            None,
            accessor_attrs,
        )
        .accessor(
            js_string!("baseURI"),
            Some(base_uri_getter),
            None,
            accessor_attrs,
        )
        .accessor(
            js_string!("defaultView"),
            Some(view_getter),
            None,
            accessor_attrs,
        )
        .accessor(
            js_string!("location"),
            Some(location_getter),
            None,
            accessor_attrs,
        )
        .build()
}

fn attach_document_methods(builder: &mut ObjectInitializer<'_>) {
    builder
        .function(
            NativeFunction::from_fn_ptr(document_get_element_by_id),
            js_string!("getElementById"),
            1,
        )
        .function(
            NativeFunction::from_fn_ptr(document_get_elements_by_tag_name),
            js_string!("getElementsByTagName"),
            1,
        )
        .function(
            NativeFunction::from_fn_ptr(document_get_elements_by_class_name),
            js_string!("getElementsByClassName"),
            1,
        )
        .function(
            NativeFunction::from_fn_ptr(document_query_selector),
            js_string!("querySelector"),
            1,
        )
        .function(
            NativeFunction::from_fn_ptr(document_query_selector_all),
            js_string!("querySelectorAll"),
            1,
        )
        .function(
            NativeFunction::from_fn_ptr(document_create_element),
            js_string!("createElement"),
            1,
        )
        .function(
            NativeFunction::from_fn_ptr(document_create_element_ns),
            js_string!("createElementNS"),
            2,
        )
        .function(
            NativeFunction::from_fn_ptr(document_create_text_node),
            js_string!("createTextNode"),
            1,
        )
        .function(
            NativeFunction::from_fn_ptr(document_create_comment),
            js_string!("createComment"),
            1,
        )
        .function(
            NativeFunction::from_fn_ptr(document_create_event),
            js_string!("createEvent"),
            1,
        )
        .function(
            NativeFunction::from_fn_ptr(document_create_document_fragment),
            js_string!("createDocumentFragment"),
            0,
        )
        .function(
            NativeFunction::from_fn_ptr(document_create_range),
            js_string!("createRange"),
            0,
        )
        .function(
            NativeFunction::from_fn_ptr(document_create_tree_walker),
            js_string!("createTreeWalker"),
            3,
        )
        .function(
            NativeFunction::from_fn_ptr(document_element_from_point),
            js_string!("elementFromPoint"),
            2,
        )
        .function(
            NativeFunction::from_fn_ptr(document_add_event_listener),
            js_string!("addEventListener"),
            2,
        )
        .function(
            NativeFunction::from_fn_ptr(document_remove_event_listener),
            js_string!("removeEventListener"),
            2,
        );
}

/// Borrow [`DomBridgeState`] mutably for a short synchronous operation.
pub(crate) fn with_bridge<R>(
    context: &Context,
    f: impl FnOnce(&mut DomBridgeState) -> R,
) -> JsResult<R> {
    let data = context
        .get_data::<BridgeData>()
        .ok_or_else(|| JsNativeError::error().with_message("DOM bridge not initialized"))?;
    let mut guard = data
        .inner
        .try_borrow_mut()
        .map_err(|_| JsNativeError::error().with_message("DOM bridge re-entrancy error"))?;
    Ok(f(&mut guard))
}

/// Enforce the configured maximum string byte length.
pub(crate) fn check_string_limit(value: &str, max_bytes: usize, label: &str) -> JsResult<()> {
    if value.len() > max_bytes {
        return Err(JsNativeError::range()
            .with_message(format!(
                "{label} exceeded maximum length of {max_bytes} bytes"
            ))
            .into());
    }
    Ok(())
}

fn console_log(_this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let max_string_bytes = with_bridge(context, |state| state.limits.max_string_bytes)?;
    let mut parts = Vec::with_capacity(args.len());
    let mut total_bytes = 0usize;
    for arg in args {
        let part = arg.to_string(context)?.to_std_string_escaped();
        total_bytes = total_bytes.saturating_add(part.len()).saturating_add(1);
        if total_bytes > max_string_bytes {
            return Err(JsNativeError::range()
                .with_message(format!(
                    "console.log message exceeded maximum length of {max_string_bytes} bytes"
                ))
                .into());
        }
        parts.push(part);
    }
    let line = parts.join(" ");
    with_bridge(context, |state| {
        if state.console_logs.len() < state.limits.max_console_logs {
            state.console_logs.push(line);
        }
    })?;
    Ok(JsValue::undefined())
}

fn window_scroll_to(_this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let raw_x = args.get_or_undefined(0).to_number(context)?;
    let raw_y = args.get_or_undefined(1).to_number(context)?;
    let x = if raw_x.is_finite() {
        (raw_x as f32).clamp(0.0, MAX_SCROLL_COORD)
    } else {
        0.0
    };
    let y = if raw_y.is_finite() {
        (raw_y as f32).clamp(0.0, MAX_SCROLL_COORD)
    } else {
        0.0
    };
    with_bridge(context, |state| {
        state.scroll_to = Some((x, y));
    })?;
    Ok(JsValue::undefined())
}

pub(crate) fn read_str_arg(
    args: &[JsValue],
    idx: usize,
    context: &mut Context,
) -> JsResult<String> {
    Ok(args
        .get_or_undefined(idx)
        .to_string(context)?
        .to_std_string_escaped())
}

fn alloc_dom_node(
    context: &mut Context,
    doc_id: Option<u32>,
    kind: NodeKind,
    limit_msg: &'static str,
) -> JsResult<JsValue> {
    let handle = with_doc_dom(context, doc_id, |state| {
        if state.created_elements >= state.limits.max_created_elements {
            return None;
        }
        state.created_elements = state.created_elements.saturating_add(1);
        state.dom_mutated = true;
        let slot = state.dom.alloc_slot(kind, Vec::new());
        let generation = state.dom.get(slot).map_or(0, |node| node.generation);
        Some(ElementHandle {
            slot,
            generation,
            doc_id,
        })
    })?
    .ok_or_else(|| JsNativeError::range().with_message(limit_msg))?;
    Ok(make_element_object(handle, context).into())
}

fn document_get_element_by_id(
    this: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let doc_id = read_doc_id(this);
    let id = read_str_arg(args, 0, context)?;
    let found = with_doc_dom(context, doc_id, |state| {
        find_first_matching(&state.dom, |slot| slot.attr("id") == Some(id.as_str())).map(|mut h| {
            h.doc_id = doc_id;
            h
        })
    })?;
    Ok(found.map_or_else(JsValue::null, |handle| {
        make_element_object(handle, context).into()
    }))
}

fn document_query_selector(
    this: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let doc_id = read_doc_id(this);
    let selector = read_str_arg(args, 0, context)?;
    let max_bytes = with_bridge(context, |state| state.limits.max_string_bytes)?;
    check_string_limit(&selector, max_bytes, "selector")?;
    let list = parse_selector_list_strict(&selector)
        .map_err(|()| make_dom_exception_error(context, "invalid selector", "SyntaxError"))?;
    let found = with_doc_dom(context, doc_id, |state| {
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
    })?;
    Ok(found.map_or_else(JsValue::null, |handle| {
        make_element_object(handle, context).into()
    }))
}

fn document_create_element(
    this: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let doc_id = read_doc_id(this);
    let tag = read_str_arg(args, 0, context)?.to_ascii_lowercase();
    let max_bytes = with_bridge(context, |state| state.limits.max_string_bytes)?;
    check_string_limit(&tag, max_bytes, "tag name")?;
    alloc_dom_node(
        context,
        doc_id,
        NodeKind::Element { tag },
        "createElement limit exceeded",
    )
}

fn document_create_text_node(
    this: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let doc_id = read_doc_id(this);
    let text = read_str_arg(args, 0, context)?;
    let max_bytes = with_bridge(context, |state| state.limits.max_string_bytes)?;
    check_string_limit(&text, max_bytes, "text node")?;
    alloc_dom_node(
        context,
        doc_id,
        NodeKind::Text(text),
        "createTextNode limit exceeded",
    )
}

fn document_create_comment(
    this: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let doc_id = read_doc_id(this);
    let text = read_str_arg(args, 0, context)?;
    let max_bytes = with_bridge(context, |state| state.limits.max_string_bytes)?;
    check_string_limit(&text, max_bytes, "comment node")?;
    alloc_dom_node(
        context,
        doc_id,
        NodeKind::Comment(text),
        "createComment limit exceeded",
    )
}

fn document_get_body(
    this: &JsValue,
    _args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let doc_id = read_doc_id(this);
    let found = with_doc_dom(context, doc_id, |state| {
        find_first_matching(&state.dom, |slot| {
            slot.tag().is_some_and(|t| t.eq_ignore_ascii_case("body"))
        })
        .map(|mut h| {
            h.doc_id = doc_id;
            h
        })
    })?;
    Ok(found.map_or_else(JsValue::null, |handle| {
        make_element_object(handle, context).into()
    }))
}

fn document_get_title(
    this: &JsValue,
    _args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let doc_id = read_doc_id(this);
    let title = with_doc_dom(context, doc_id, |state| {
        find_first_matching(&state.dom, |slot| {
            slot.tag().is_some_and(|t| t.eq_ignore_ascii_case("title"))
        })
        .map_or_else(String::new, |h| state.dom.text_content(h.slot))
    })?;
    Ok(JsString::from(title).into())
}

fn document_set_title(
    this: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let doc_id = read_doc_id(this);
    let title = read_str_arg(args, 0, context)?;
    let max_string_bytes = with_bridge(context, |state| state.limits.max_string_bytes)?;
    check_string_limit(&title, max_string_bytes, "document.title")?;
    with_doc_dom(context, doc_id, |state| {
        if let Some(handle) = find_first_matching(&state.dom, |s| {
            s.tag().is_some_and(|t| t.eq_ignore_ascii_case("title"))
        }) && set_text_content(&mut state.dom, handle, title)
        {
            state.dom_mutated = true;
        }
    })?;
    Ok(JsValue::undefined())
}
