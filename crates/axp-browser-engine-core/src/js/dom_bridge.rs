//! Bounded global DOM bridge (`console`, `document`, `window`) for `boa_engine`.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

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
use crate::js::element::{ElementHandle, make_element_object, set_text_content};
use crate::js::observer::install_mutation_observer;
use crate::js::web_apis::{
    document_query_selector_all, find_all_matching, find_first_matching, install_window_web_apis,
    make_dom_exception_error,
};
use crate::js::web_std::install_web_std_apis;
use crate::js::web_storage::install_web_storage;

const MAX_SCROLL_COORD: f32 = 1_000_000.0;
const MAX_PENDING_FETCHES: usize = 16;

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
        }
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

/// One registered JS event listener tied to a generational DOM slot.
#[derive(Clone, Trace, Finalize)]
pub(crate) struct ListenerEntry {
    pub(crate) handle: ElementHandle,
    pub(crate) event_type: String,
    pub(crate) callback: JsObject,
}

/// GC-traced event listener registry stored inside [`Context`].
#[derive(Default, Trace, Finalize, JsData)]
pub(crate) struct ListenerStore {
    pub(crate) entries: GcRefCell<Vec<ListenerEntry>>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum LifecycleTarget {
    Document,
    Window,
}

#[derive(Clone, Trace, Finalize)]
struct LifecycleListenerEntry {
    #[unsafe_ignore_trace]
    target: LifecycleTarget,
    event_type: String,
    callback: JsObject,
}

#[derive(Default, Trace, Finalize, JsData)]
struct LifecycleListenerStore {
    entries: GcRefCell<Vec<LifecycleListenerEntry>>,
}

/// Register `console`, `document`, and `window` globals on `context`.
pub(crate) fn install_dom_globals(
    context: &mut Context,
    state: Rc<RefCell<DomBridgeState>>,
) -> JsResult<()> {
    context.insert_data(BridgeData::new(state));
    context.insert_data(ListenerStore::default());
    context.insert_data(LifecycleListenerStore::default());

    let console_obj = ObjectInitializer::new(context)
        .function(
            NativeFunction::from_fn_ptr(console_log),
            js_string!("log"),
            0,
        )
        .build();
    context.register_global_property(js_string!("console"), console_obj, Attribute::all())?;

    let document_obj = build_document_object(context);
    let window_obj = ObjectInitializer::new(context)
        .function(
            NativeFunction::from_fn_ptr(window_scroll_to),
            js_string!("scrollTo"),
            2,
        )
        .function(
            NativeFunction::from_fn_ptr(window_add_event_listener),
            js_string!("addEventListener"),
            2,
        )
        .property(
            js_string!("document"),
            document_obj.clone(),
            Attribute::all(),
        )
        .build();

    install_window_web_apis(context, &window_obj)?;
    install_web_std_apis(context, &window_obj)?;
    install_web_storage(context, &window_obj)?;
    install_mutation_observer(context, &window_obj)?;
    context.register_global_property(js_string!("document"), document_obj, Attribute::all())?;
    context.register_global_property(js_string!("window"), window_obj, Attribute::all())?;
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
    let body_getter = make_accessor_fn(context, "get body", 0, document_get_body);
    let title_getter = make_accessor_fn(context, "get title", 0, document_get_title);
    let title_setter = make_accessor_fn(context, "set title", 1, document_set_title);

    let accessor_attrs = Attribute::CONFIGURABLE | Attribute::ENUMERABLE;
    ObjectInitializer::new(context)
        .function(
            NativeFunction::from_fn_ptr(document_get_element_by_id),
            js_string!("getElementById"),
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
            NativeFunction::from_fn_ptr(document_create_text_node),
            js_string!("createTextNode"),
            1,
        )
        .function(
            NativeFunction::from_fn_ptr(document_add_event_listener),
            js_string!("addEventListener"),
            2,
        )
        .accessor(js_string!("body"), Some(body_getter), None, accessor_attrs)
        .accessor(
            js_string!("title"),
            Some(title_getter),
            Some(title_setter),
            accessor_attrs,
        )
        .build()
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
    kind: NodeKind,
    limit_msg: &'static str,
) -> JsResult<JsValue> {
    let handle = with_bridge(context, |state| {
        if state.created_elements >= state.limits.max_created_elements {
            return None;
        }
        state.created_elements = state.created_elements.saturating_add(1);
        state.dom_mutated = true;
        let slot = state.dom.alloc_slot(kind, Vec::new());
        let generation = state.dom.get(slot).map_or(0, |node| node.generation);
        Some(ElementHandle { slot, generation })
    })?
    .ok_or_else(|| JsNativeError::range().with_message(limit_msg))?;
    Ok(make_element_object(handle, context).into())
}

fn document_get_element_by_id(
    _this: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let id = read_str_arg(args, 0, context)?;
    let found = with_bridge(context, |state| {
        find_first_matching(&state.dom, |slot| slot.attr("id") == Some(id.as_str()))
    })?;
    Ok(found.map_or_else(JsValue::null, |handle| {
        make_element_object(handle, context).into()
    }))
}

fn document_query_selector(
    _this: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let selector = read_str_arg(args, 0, context)?;
    let max_bytes = with_bridge(context, |state| state.limits.max_string_bytes)?;
    check_string_limit(&selector, max_bytes, "selector")?;
    let list = parse_selector_list_strict(&selector)
        .map_err(|()| make_dom_exception_error(context, "invalid selector", "SyntaxError"))?;
    let found = with_bridge(context, |state| {
        find_all_matching(
            &state.dom,
            |slot| selector_list_matches(&state.dom, slot.slot_index, &list),
            1,
        )
        .into_iter()
        .next()
    })?;
    Ok(found.map_or_else(JsValue::null, |handle| {
        make_element_object(handle, context).into()
    }))
}

fn document_create_element(
    _this: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let tag = read_str_arg(args, 0, context)?.to_ascii_lowercase();
    let max_bytes = with_bridge(context, |state| state.limits.max_string_bytes)?;
    check_string_limit(&tag, max_bytes, "tag name")?;
    alloc_dom_node(
        context,
        NodeKind::Element { tag },
        "createElement limit exceeded",
    )
}

fn document_create_text_node(
    _this: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let text = read_str_arg(args, 0, context)?;
    let max_bytes = with_bridge(context, |state| state.limits.max_string_bytes)?;
    check_string_limit(&text, max_bytes, "text node")?;
    alloc_dom_node(
        context,
        NodeKind::Text(text),
        "createTextNode limit exceeded",
    )
}

fn document_get_body(
    _this: &JsValue,
    _args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let found = with_bridge(context, |state| {
        find_first_matching(&state.dom, |slot| {
            slot.tag().is_some_and(|t| t.eq_ignore_ascii_case("body"))
        })
    })?;
    Ok(found.map_or_else(JsValue::null, |handle| {
        make_element_object(handle, context).into()
    }))
}

fn document_get_title(
    _this: &JsValue,
    _args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let title = with_bridge(context, |state| {
        find_first_matching(&state.dom, |slot| {
            slot.tag().is_some_and(|t| t.eq_ignore_ascii_case("title"))
        })
        .map_or_else(String::new, |h| state.dom.text_content(h.slot))
    })?;
    Ok(JsString::from(title).into())
}

fn document_set_title(
    _this: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let title = read_str_arg(args, 0, context)?;
    let max_string_bytes = with_bridge(context, |state| state.limits.max_string_bytes)?;
    check_string_limit(&title, max_string_bytes, "document.title")?;
    with_bridge(context, |state| {
        if let Some(handle) = find_first_matching(&state.dom, |s| {
            s.tag().is_some_and(|t| t.eq_ignore_ascii_case("title"))
        }) && set_text_content(&mut state.dom, handle, title)
        {
            state.dom_mutated = true;
        }
    })?;
    Ok(JsValue::undefined())
}

fn document_add_event_listener(
    _this: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    add_lifecycle_listener(LifecycleTarget::Document, args, context)
}

fn window_add_event_listener(
    _this: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    add_lifecycle_listener(LifecycleTarget::Window, args, context)
}

fn add_lifecycle_listener(
    target: LifecycleTarget,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let event_type = read_str_arg(args, 0, context)?.to_ascii_lowercase();
    let (max_string, max_total) = with_bridge(context, |state| {
        (
            state.limits.max_string_bytes,
            state.limits.max_event_listeners,
        )
    })?;
    check_string_limit(&event_type, max_string, "event type")?;
    let callback = args
        .get_or_undefined(1)
        .as_object()
        .filter(|obj| obj.is_callable())
        .ok_or_else(|| {
            JsNativeError::typ().with_message("addEventListener requires a callable listener")
        })?;
    let store = context
        .get_data::<LifecycleListenerStore>()
        .ok_or_else(|| {
            JsNativeError::error().with_message("lifecycle listener store not initialized")
        })?;
    let mut entries = store.entries.try_borrow_mut().map_err(|_| {
        JsNativeError::error().with_message("lifecycle listener store re-entrancy error")
    })?;
    if entries.len() >= max_total {
        return Err(JsNativeError::range()
            .with_message("maximum total event listeners exceeded")
            .into());
    }
    entries.push(LifecycleListenerEntry {
        target,
        event_type,
        callback,
    });
    Ok(JsValue::undefined())
}

/// Dispatch a lifecycle event (such as `DOMContentLoaded`) to `document` then `window` listeners.
pub(crate) fn dispatch_lifecycle_event(context: &mut Context, event_name: &str) -> JsResult<()> {
    dispatch_lifecycle_target(context, LifecycleTarget::Document, event_name)?;
    dispatch_lifecycle_target(context, LifecycleTarget::Window, event_name)
}

/// Dispatch a custom event object to registered `window` listeners for `event_name`.
pub(crate) fn dispatch_window_event(
    context: &mut Context,
    event_name: &str,
    event_obj: JsValue,
) -> JsResult<()> {
    dispatch_to_target(
        context,
        LifecycleTarget::Window,
        event_name,
        Some(event_obj),
    )
}

fn dispatch_lifecycle_target(
    context: &mut Context,
    target: LifecycleTarget,
    event_name: &str,
) -> JsResult<()> {
    dispatch_to_target(context, target, event_name, None)
}

fn dispatch_to_target(
    context: &mut Context,
    target: LifecycleTarget,
    event_name: &str,
    custom_event: Option<JsValue>,
) -> JsResult<()> {
    let normalized = event_name.to_ascii_lowercase();
    let listeners: Vec<JsObject> = {
        let Some(store) = context.get_data::<LifecycleListenerStore>() else {
            return Ok(());
        };
        let entries = store.entries.try_borrow().map_err(|_| {
            JsNativeError::error().with_message("lifecycle listener store re-entrancy error")
        })?;
        entries
            .iter()
            .filter(|entry| entry.target == target && entry.event_type == normalized)
            .map(|entry| entry.callback.clone())
            .collect()
    };
    if listeners.is_empty() {
        return Ok(());
    }

    let entered = with_bridge(context, |state| {
        if state.event_dispatch_depth >= state.limits.max_event_dispatch_depth {
            return false;
        }
        state.event_dispatch_depth = state.event_dispatch_depth.saturating_add(1);
        true
    })?;
    if !entered {
        return Err(JsNativeError::range()
            .with_message("event dispatch re-entrancy depth exceeded")
            .into());
    }

    let global = context.global_object();
    let prop_name = match target {
        LifecycleTarget::Document => js_string!("document"),
        LifecycleTarget::Window => js_string!("window"),
    };
    let target_obj = global.get(prop_name, context)?;
    let event_obj = match custom_event {
        Some(ev) => ev,
        None => ObjectInitializer::new(context)
            .property(
                js_string!("type"),
                JsString::from(event_name),
                Attribute::READONLY | Attribute::ENUMERABLE,
            )
            .property(
                js_string!("target"),
                target_obj.clone(),
                Attribute::READONLY | Attribute::ENUMERABLE,
            )
            .build()
            .into(),
    };

    let mut call_result = Ok(());
    for listener in listeners {
        if let Err(err) = listener.call(&target_obj, std::slice::from_ref(&event_obj), context) {
            call_result = Err(err);
            break;
        }
    }
    let _ = with_bridge(context, |state| {
        state.event_dispatch_depth = state.event_dispatch_depth.saturating_sub(1);
    });
    call_result
}

/// Decode a `data:` URL into a synthetic [`JsFetchResponse`] bounded by `max_bytes`.
pub(crate) fn decode_data_url(raw_url: &str, max_bytes: usize) -> Option<JsFetchResponse> {
    let rest = raw_url.get(5..)?;
    let (meta, payload) = rest.split_once(',')?;
    let mut is_base64 = false;
    let mut mime_parts = Vec::new();
    for part in meta.split(';') {
        let trimmed = part.trim();
        if trimmed.eq_ignore_ascii_case("base64") {
            is_base64 = true;
        } else if !trimmed.is_empty() {
            mime_parts.push(trimmed);
        }
    }
    let content_type = if mime_parts.is_empty() {
        "text/plain;charset=US-ASCII".to_owned()
    } else {
        mime_parts.join(";")
    };
    let bytes = if is_base64 {
        decode_base64(payload)?
    } else {
        percent_decode(payload)
    };
    if bytes.len() > max_bytes {
        return None;
    }
    Some(JsFetchResponse {
        status: 200,
        url: raw_url.to_owned(),
        headers: vec![("content-type".to_owned(), content_type)],
        body_bytes: bytes,
        timed_out: false,
    })
}

pub(crate) fn parse_fetch_method(raw: &str) -> Result<String, &'static str> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed
            .bytes()
            .any(|b| b.is_ascii_control() || b.is_ascii_whitespace())
    {
        return Err("invalid fetch method");
    }
    let upper = trimmed.to_ascii_uppercase();
    match upper.as_str() {
        "GET" | "HEAD" | "POST" | "PUT" | "DELETE" | "OPTIONS" | "PATCH" => Ok(upper),
        _ => Err("unsupported or forbidden fetch method"),
    }
}

pub(crate) fn validate_fetch_header_name(name: &str) -> Result<(), &'static str> {
    const SEPARATORS: &[u8] = b":()<>@,;\\\"/[]?={}";
    if name.is_empty()
        || !name
            .bytes()
            .all(|b| b.is_ascii_graphic() && !SEPARATORS.contains(&b))
    {
        return Err("invalid fetch header name");
    }
    Ok(())
}

fn percent_decode(input: &str) -> Vec<u8> {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut idx = 0usize;
    while idx < bytes.len() {
        if bytes[idx] == b'%'
            && idx + 2 < bytes.len()
            && let (Some(hi), Some(lo)) = (
                (bytes[idx + 1] as char).to_digit(16),
                (bytes[idx + 2] as char).to_digit(16),
            )
        {
            out.push(((hi as u8) << 4) | (lo as u8));
            idx += 3;
            continue;
        }
        out.push(bytes[idx]);
        idx += 1;
    }
    out
}

fn decode_base64(input: &str) -> Option<Vec<u8>> {
    let clean: Vec<u8> = input.bytes().filter(|b| !b.is_ascii_whitespace()).collect();
    if !clean.len().is_multiple_of(4) {
        return None;
    }
    let mut out = Vec::with_capacity(clean.len() / 4 * 3);
    for chunk in clean.as_chunks::<4>().0 {
        let a = base64_val(chunk[0])?;
        let b = base64_val(chunk[1])?;
        out.push((a << 2) | (b >> 4));
        if chunk[2] != b'=' {
            let c = base64_val(chunk[2])?;
            out.push((b << 4) | (c >> 2));
            if chunk[3] != b'=' {
                let d = base64_val(chunk[3])?;
                out.push((c << 6) | d);
            }
        }
    }
    Some(out)
}

fn base64_val(b: u8) -> Option<u8> {
    match b {
        b'A'..=b'Z' => Some(b - b'A'),
        b'a'..=b'z' => Some(b - b'a' + 26),
        b'0'..=b'9' => Some(b - b'0' + 52),
        b'+' => Some(62),
        b'/' => Some(63),
        _ => None,
    }
}
