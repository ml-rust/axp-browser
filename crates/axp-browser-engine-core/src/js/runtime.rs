//! Bounded `boa_engine` script execution over [`SlabDom`].

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use boa_engine::object::ObjectInitializer;
use boa_engine::object::builtins::{AlignedVec, JsArray, JsArrayBuffer, JsPromise};
use boa_engine::property::{Attribute, PropertyKey};
use boa_engine::{
    Context, Finalize, JsArgs, JsData, JsNativeError, JsObject, JsResult, JsString, JsValue,
    NativeFunction, Source, Trace, js_string,
};

use crate::dom::{NodeKind, SlabDom};
use crate::error::CoreEngineError;
pub use crate::js::dom_bridge::JsPendingFetch;
use crate::js::dom_bridge::{
    DomBridgeState, check_string_limit, decode_data_url, dispatch_lifecycle_event,
    install_dom_globals, with_bridge,
};
use crate::js::observer::drain_mutation_observers;
use crate::js::web_apis::{drain_timers, make_dom_exception_error};
use crate::js::web_std::{drain_animation_frames, drain_microtasks};

const MAX_TRAVERSAL_NODES: usize = 65_536;
const MAX_FETCH_HEADERS: usize = 64;

/// Safety limits applied to every embedded JavaScript execution context.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct JsLimits {
    /// Maximum number of loop iterations before aborting script execution.
    pub max_loop_iterations: u64,
    /// Maximum JavaScript call recursion depth.
    pub max_recursion_depth: usize,
    /// Maximum VM value stack size.
    pub max_stack_size: usize,
    /// Maximum number of `console.log` entries recorded per execution.
    pub max_console_logs: usize,
    /// Maximum number of DOM elements created via `document.createElement`.
    pub max_created_elements: usize,
    /// Maximum byte length allowed for strings passed into DOM mutators or `console.log`.
    pub max_string_bytes: usize,
    /// Maximum total event listeners registered across a script context.
    pub max_event_listeners: usize,
    /// Maximum event listeners registered on a single DOM element.
    pub max_event_listeners_per_element: usize,
    /// Maximum nested `dispatchEvent` / `click` re-entrancy depth.
    pub max_event_dispatch_depth: usize,
    /// Maximum history entries recorded via `history.pushState` / `history.replaceState`.
    pub max_history_entries: usize,
    /// Maximum pending timers registered via `setTimeout`.
    pub max_timers: usize,
    /// Maximum timer callbacks drained after script execution.
    pub max_timer_drains: usize,
    /// Maximum `MutationObserver` instances registered per script context.
    pub max_observers: usize,
    /// Maximum pending mutation records buffered per `MutationObserver`.
    pub max_mutation_records: usize,
    /// Maximum `MutationObserver` drain iterations after scripts or timers.
    pub max_observer_drains: usize,
}

impl Default for JsLimits {
    fn default() -> Self {
        Self {
            max_loop_iterations: 100_000,
            max_recursion_depth: 128,
            max_stack_size: 10_000,
            max_console_logs: 256,
            max_created_elements: 4_096,
            max_string_bytes: 65_536,
            max_event_listeners: 1_024,
            max_event_listeners_per_element: 32,
            max_event_dispatch_depth: 16,
            max_history_entries: 64,
            max_timers: 64,
            max_timer_drains: 64,
            max_observers: 32,
            max_mutation_records: 256,
            max_observer_drains: 32,
        }
    }
}

/// Pre-fetched HTTP response exposed to in-page `fetch(url)` calls.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JsFetchResponse {
    /// HTTP status code (e.g. `200`, `404`).
    pub status: u16,
    /// Final resolved URL for the response.
    pub url: String,
    /// Response headers as `(name, value)` pairs.
    pub headers: Vec<(String, String)>,
    /// UTF-8 lossy response body text.
    pub body: String,
    /// Exact raw response body bytes without UTF-8 loss.
    pub body_bytes: Vec<u8>,
    /// Whether the underlying request timed out before completing.
    pub timed_out: bool,
}

/// Summary returned after evaluating inline document scripts or ad-hoc JavaScript.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct JsRunOutcome {
    /// Number of script blocks evaluated.
    pub scripts_executed: usize,
    /// Whether any script mutated the DOM tree, attributes, or control state.
    pub dom_mutated: bool,
    /// Messages emitted via `console.log(...)`.
    pub console_logs: Vec<String>,
    /// Target scroll position recorded via `window.scrollTo(x, y)`.
    pub scroll_to: Option<(f32, f32)>,
    /// Most recent URL recorded via `history.pushState` or `history.replaceState`.
    pub last_url: Option<String>,
    /// Ordered history URLs recorded via `history.pushState` / `history.replaceState`.
    pub history_entries: Vec<String>,
    /// Form ids (or `slot:<n>`) submitted via `form.submit()`.
    pub submitted_forms: Vec<String>,
    /// Requests emitted via `fetch(...)` that were not present in the prefetched response cache.
    pub pending_fetches: Vec<JsPendingFetch>,
}

/// Execute all inline JavaScript `<script>` elements in document order against `dom`.
///
/// Skips external `<script src="...">` elements and non-JavaScript `type` attributes
/// such as `application/json`.
pub fn execute_document_scripts(
    dom: &mut SlabDom,
    limits: JsLimits,
) -> Result<JsRunOutcome, CoreEngineError> {
    let (outcome, err) = execute_document_scripts_with_partial(dom, None, None, limits, None, None);
    match err {
        Some(error) => Err(error),
        None => Ok(outcome),
    }
}

/// Mutable `(localStorage, sessionStorage)` map pair passed into JS execution.
pub(crate) type StoragePair<'a> = (
    &'a mut HashMap<String, String>,
    &'a mut HashMap<String, String>,
);

/// Execute inline document scripts and return both any partial outcome and an optional error.
pub(crate) fn execute_document_scripts_with_partial(
    dom: &mut SlabDom,
    base_url: Option<&str>,
    fetch_cache: Option<&HashMap<(String, String, String), JsFetchResponse>>,
    limits: JsLimits,
    max_timer_delay_ms: Option<u64>,
    storage: Option<StoragePair<'_>>,
) -> (JsRunOutcome, Option<CoreEngineError>) {
    let scripts = collect_inline_scripts(dom);
    if scripts.is_empty() {
        return (JsRunOutcome::default(), None);
    }
    let refs: Vec<&str> = scripts.iter().map(String::as_str).collect();
    run_scripts_with_partial(
        dom,
        &refs,
        (base_url, true, max_timer_delay_ms),
        limits,
        fetch_cache,
        storage,
    )
}

/// Evaluate a single JavaScript snippet with a pre-fetched response cache for `fetch(...)`.
pub(crate) fn eval_script_on_dom_with_fetch(
    dom: &mut SlabDom,
    source: &str,
    base_url: Option<&str>,
    limits: JsLimits,
    fetch_cache: &HashMap<(String, String, String), JsFetchResponse>,
    storage: Option<StoragePair<'_>>,
) -> (JsRunOutcome, Option<CoreEngineError>) {
    run_scripts_with_partial(
        dom,
        &[source],
        (base_url, false, None),
        limits,
        Some(fetch_cache),
        storage,
    )
}

fn drain_all_microtasks(context: &mut Context) -> JsResult<()> {
    for _ in 0..8 {
        context.run_jobs()?;
        drain_microtasks(context)?;
    }
    context.run_jobs()?;
    Ok(())
}

fn run_scripts_with_partial(
    dom: &mut SlabDom,
    scripts: &[&str],
    (base_url, dispatch_dom_content_loaded, max_timer_delay_ms): (Option<&str>, bool, Option<u64>),
    limits: JsLimits,
    fetch_cache: Option<&HashMap<(String, String, String), JsFetchResponse>>,
    mut storage: Option<StoragePair<'_>>,
) -> (JsRunOutcome, Option<CoreEngineError>) {
    let owned_dom = std::mem::take(dom);
    let owned_cache = fetch_cache.cloned().unwrap_or_default();
    let (owned_local, owned_session) = match storage.as_mut() {
        Some((local, session)) => (std::mem::take(*local), std::mem::take(*session)),
        None => (HashMap::new(), HashMap::new()),
    };
    let shared = Rc::new(RefCell::new(DomBridgeState::new(
        owned_dom,
        limits,
        base_url.map(str::to_owned),
        owned_cache,
        owned_local,
        owned_session,
    )));
    let mut context = Context::default();
    configure_limits(&mut context, limits);

    let mut scripts_executed = 0usize;
    let eval_res = install_dom_globals(&mut context, Rc::clone(&shared)).and_then(|()| {
        for source in scripts {
            context.eval(Source::from_bytes(*source))?;
            scripts_executed = scripts_executed.saturating_add(1);
            drain_all_microtasks(&mut context)?;
        }
        if dispatch_dom_content_loaded {
            dispatch_lifecycle_event(&mut context, "DOMContentLoaded")?;
            drain_all_microtasks(&mut context)?;
        }
        drain_mutation_observers(&mut context)?;
        drain_all_microtasks(&mut context)?;
        drain_animation_frames(&mut context)?;
        drain_all_microtasks(&mut context)?;
        drain_timers(&mut context, max_timer_delay_ms)?;
        drain_all_microtasks(&mut context)?;
        drain_mutation_observers(&mut context)?;
        drain_all_microtasks(&mut context)?;
        Ok(())
    });

    // Drop the context before extracting the DOM so no Rc clones remain in host data.
    drop(context);

    let outcome = match shared.try_borrow_mut() {
        Ok(mut guard) => {
            *dom = std::mem::take(&mut guard.dom);
            if let Some((local, session)) = storage {
                *local = std::mem::take(&mut guard.local_storage);
                *session = std::mem::take(&mut guard.session_storage);
            }
            JsRunOutcome {
                scripts_executed,
                dom_mutated: guard.dom_mutated,
                console_logs: std::mem::take(&mut guard.console_logs),
                scroll_to: guard.scroll_to,
                last_url: guard.last_url.take(),
                history_entries: std::mem::take(&mut guard.history_entries),
                submitted_forms: std::mem::take(&mut guard.submitted_forms),
                pending_fetches: std::mem::take(&mut guard.pending_fetches),
            }
        }
        Err(_) => {
            return (
                JsRunOutcome {
                    scripts_executed,
                    ..JsRunOutcome::default()
                },
                Some(CoreEngineError::Script(
                    "DOM bridge remained borrowed after script context dropped".to_owned(),
                )),
            );
        }
    };

    let err = eval_res
        .err()
        .map(|js_err| CoreEngineError::Script(js_err.to_string()));
    (outcome, err)
}

fn configure_limits(context: &mut Context, limits: JsLimits) {
    let runtime_limits = context.runtime_limits_mut();
    runtime_limits.set_loop_iteration_limit(limits.max_loop_iterations);
    runtime_limits.set_recursion_limit(limits.max_recursion_depth);
    runtime_limits.set_stack_size_limit(limits.max_stack_size);
}

fn collect_inline_scripts(dom: &SlabDom) -> Vec<String> {
    let mut scripts = Vec::new();
    let mut stack = vec![dom.document_slot()];
    let mut visited = 0usize;
    while let Some(idx) = stack.pop() {
        if visited >= MAX_TRAVERSAL_NODES {
            break;
        }
        let Some(slot) = dom.get(idx) else {
            continue;
        };
        visited = visited.saturating_add(1);
        if slot.tag().is_some_and(|t| t.eq_ignore_ascii_case("script")) {
            if slot.attr("src").is_none() && is_js_script_type(slot.attr("type")) {
                let text = dom.text_content(idx);
                if !text.trim().is_empty() {
                    scripts.push(text);
                }
            }
            continue;
        }
        if matches!(slot.kind, NodeKind::Element { .. } | NodeKind::Document) {
            for &child in slot.children.iter().rev() {
                stack.push(child);
            }
        }
    }
    scripts
}

fn is_js_script_type(raw_type: Option<&str>) -> bool {
    const JS_TYPES: &[&str] = &[
        "",
        "text/javascript",
        "application/javascript",
        "text/ecmascript",
        "application/ecmascript",
        "module",
    ];
    raw_type
        .map(str::trim)
        .is_none_or(|t| JS_TYPES.iter().any(|k| t.eq_ignore_ascii_case(k)))
}

#[derive(Clone, Trace, Finalize, JsData)]
struct FetchHeadersData {
    #[unsafe_ignore_trace]
    headers: Vec<(String, String)>,
}

#[derive(Clone, Trace, Finalize, JsData)]
struct FetchResponseData {
    #[unsafe_ignore_trace]
    body: String,
    #[unsafe_ignore_trace]
    body_bytes: Vec<u8>,
}

struct ParsedFetchInit {
    method: String,
    headers: Vec<(String, String)>,
    body: Option<String>,
    aborted: bool,
    with_credentials: bool,
}

/// Host-brokered `fetch(input, init?)` returning a settled `Promise<Response>`.
pub(crate) fn global_fetch(
    _this: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let raw_url = extract_fetch_url(args.get_or_undefined(0), context)?;
    let max_bytes = with_bridge(context, |state| state.limits.max_string_bytes)?;
    check_string_limit(&raw_url, max_bytes, "fetch URL")?;

    let ParsedFetchInit {
        method,
        headers: request_headers,
        body: request_body,
        aborted,
        with_credentials,
    } = match parse_fetch_init(args.get_or_undefined(1), max_bytes, context)? {
        Ok(parsed) => parsed,
        Err(msg) => {
            return Ok(JsPromise::reject(JsNativeError::typ().with_message(msg), context).into());
        }
    };

    if aborted {
        let err = make_dom_exception_error(context, "The operation was aborted.", "AbortError");
        return Ok(JsPromise::reject(err, context).into());
    }

    if raw_url
        .get(..5)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case("data:"))
    {
        return match decode_data_url(&raw_url, max_bytes) {
            Some(mut resp) => {
                if method == "HEAD" {
                    resp.body.clear();
                    resp.body_bytes.clear();
                }
                let obj = build_fetch_response_object(resp, context);
                Ok(JsPromise::resolve(obj, context).into())
            }
            None => Ok(JsPromise::reject(
                JsNativeError::typ().with_message("invalid data URL in fetch"),
                context,
            )
            .into()),
        };
    }

    let cached = with_bridge(context, |state| {
        state.lookup_or_record_fetch(
            &raw_url,
            &method,
            request_headers,
            request_body.map(String::into_bytes),
            with_credentials,
            None,
        )
    })?;
    match cached {
        Some(resp) if resp.status == 0 => Ok(JsPromise::reject(
            JsNativeError::typ().with_message("fetch network error"),
            context,
        )
        .into()),
        Some(mut resp) => {
            if method == "HEAD" {
                resp.body.clear();
                resp.body_bytes.clear();
            }
            let obj = build_fetch_response_object(resp, context);
            Ok(JsPromise::resolve(obj, context).into())
        }
        None => Ok(JsPromise::reject(
            JsNativeError::typ().with_message("fetch target not prefetched"),
            context,
        )
        .into()),
    }
}

fn parse_fetch_init(
    init_val: &JsValue,
    max_bytes: usize,
    context: &mut Context,
) -> JsResult<Result<ParsedFetchInit, &'static str>> {
    if init_val.is_undefined() || init_val.is_null() {
        return Ok(Ok(ParsedFetchInit {
            method: "GET".to_owned(),
            headers: Vec::new(),
            body: None,
            aborted: false,
            with_credentials: false,
        }));
    }
    let Some(init_obj) = init_val.as_object() else {
        return Ok(Err("fetch init must be an object"));
    };

    let signal_val = init_obj.get(js_string!("signal"), context)?;
    let aborted = signal_val
        .as_object()
        .map(|sig| {
            sig.get(js_string!("aborted"), context)
                .map(|v| v.to_boolean())
        })
        .transpose()?
        .unwrap_or(false);

    let credentials_val = init_obj.get(js_string!("credentials"), context)?;
    let with_credentials = if credentials_val.is_undefined() || credentials_val.is_null() {
        false
    } else {
        credentials_val.to_string(context)?.to_std_string_escaped() == "include"
    };

    let method_val = init_obj.get(js_string!("method"), context)?;
    let method = if method_val.is_undefined() || method_val.is_null() {
        "GET".to_owned()
    } else {
        let raw_method = method_val.to_string(context)?.to_std_string_escaped();
        check_string_limit(&raw_method, max_bytes, "fetch method")?;
        match parse_fetch_method(&raw_method) {
            Ok(normalized) => normalized,
            Err(msg) => return Ok(Err(msg)),
        }
    };

    let headers_val = init_obj.get(js_string!("headers"), context)?;
    let headers = match parse_fetch_headers(&headers_val, max_bytes, context)? {
        Ok(parsed) => parsed,
        Err(msg) => return Ok(Err(msg)),
    };

    let body_val = init_obj.get(js_string!("body"), context)?;
    let body = if body_val.is_undefined() || body_val.is_null() {
        None
    } else {
        let body_str = body_val.to_string(context)?.to_std_string_escaped();
        check_string_limit(&body_str, max_bytes, "fetch body")?;
        Some(body_str)
    };

    Ok(Ok(ParsedFetchInit {
        method,
        headers,
        body,
        aborted,
        with_credentials,
    }))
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

fn parse_fetch_headers(
    headers_val: &JsValue,
    max_bytes: usize,
    context: &mut Context,
) -> JsResult<Result<Vec<(String, String)>, &'static str>> {
    if headers_val.is_undefined() || headers_val.is_null() {
        return Ok(Ok(Vec::new()));
    }
    let Some(headers_obj) = headers_val.as_object() else {
        return Ok(Err("fetch headers must be an object"));
    };
    if let Some(data) = headers_obj.downcast_ref::<FetchHeadersData>() {
        return Ok(Ok(data.headers.clone()));
    }
    if headers_obj.is_array() {
        return parse_fetch_header_pairs(&headers_obj, max_bytes, context);
    }
    parse_fetch_header_record(&headers_obj, max_bytes, context)
}

fn push_fetch_header(
    out: &mut Vec<(String, String)>,
    name: String,
    val: String,
    max_bytes: usize,
) -> JsResult<Result<(), &'static str>> {
    check_string_limit(&name, max_bytes, "fetch header name")?;
    check_string_limit(&val, max_bytes, "fetch header value")?;
    if let Err(msg) = validate_fetch_header_name(&name) {
        return Ok(Err(msg));
    }
    out.push((name, val));
    Ok(Ok(()))
}

fn parse_fetch_header_pairs(
    headers_obj: &JsObject,
    max_bytes: usize,
    context: &mut Context,
) -> JsResult<Result<Vec<(String, String)>, &'static str>> {
    let arr = JsArray::from_object(headers_obj.clone())?;
    let count = u32::try_from(arr.length(context)?)
        .unwrap_or(MAX_FETCH_HEADERS as u32)
        .min(MAX_FETCH_HEADERS as u32);
    let mut out = Vec::with_capacity(count as usize);
    for idx in 0..count {
        let Some(pair) = arr.get(idx, context)?.as_object() else {
            return Ok(Err("fetch header entry must be a [name, value] pair"));
        };
        let name = pair
            .get(0u32, context)?
            .to_string(context)?
            .to_std_string_escaped();
        let val = pair
            .get(1u32, context)?
            .to_string(context)?
            .to_std_string_escaped();
        if let Err(msg) = push_fetch_header(&mut out, name, val, max_bytes)? {
            return Ok(Err(msg));
        }
    }
    Ok(Ok(out))
}

fn parse_fetch_header_record(
    headers_obj: &JsObject,
    max_bytes: usize,
    context: &mut Context,
) -> JsResult<Result<Vec<(String, String)>, &'static str>> {
    let mut out = Vec::new();
    for key in headers_obj
        .own_property_keys(context)?
        .into_iter()
        .take(MAX_FETCH_HEADERS)
    {
        let name = match &key {
            PropertyKey::String(s) => s.to_std_string_escaped(),
            PropertyKey::Index(i) => i.get().to_string(),
            PropertyKey::Symbol(_) => continue,
        };
        let val = headers_obj
            .get(key, context)?
            .to_string(context)?
            .to_std_string_escaped();
        if let Err(msg) = push_fetch_header(&mut out, name, val, max_bytes)? {
            return Ok(Err(msg));
        }
    }
    Ok(Ok(out))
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

fn extract_fetch_url(input: &JsValue, context: &mut Context) -> JsResult<String> {
    if let Some(obj) = input.as_object() {
        let url_prop = obj.get(js_string!("url"), context)?;
        if !url_prop.is_undefined() && !url_prop.is_null() {
            return Ok(url_prop.to_string(context)?.to_std_string_escaped());
        }
    }
    Ok(input.to_string(context)?.to_std_string_escaped())
}

fn build_fetch_response_object(resp: JsFetchResponse, context: &mut Context) -> JsObject {
    let headers_obj = ObjectInitializer::with_native_data(
        FetchHeadersData {
            headers: resp.headers,
        },
        context,
    )
    .function(
        NativeFunction::from_fn_ptr(fetch_headers_get),
        js_string!("get"),
        1,
    )
    .function(
        NativeFunction::from_fn_ptr(fetch_headers_has),
        js_string!("has"),
        1,
    )
    .build();
    let ok = (200..300).contains(&resp.status);
    let attrs = Attribute::READONLY | Attribute::ENUMERABLE;
    ObjectInitializer::with_native_data(
        FetchResponseData {
            body: resp.body,
            body_bytes: resp.body_bytes,
        },
        context,
    )
    .property(js_string!("ok"), JsValue::from(ok), attrs)
    .property(
        js_string!("status"),
        JsValue::from(i32::from(resp.status)),
        attrs,
    )
    .property(js_string!("url"), JsString::from(resp.url), attrs)
    .property(js_string!("headers"), headers_obj, attrs)
    .function(
        NativeFunction::from_fn_ptr(fetch_response_text),
        js_string!("text"),
        0,
    )
    .function(
        NativeFunction::from_fn_ptr(fetch_response_json),
        js_string!("json"),
        0,
    )
    .function(
        NativeFunction::from_fn_ptr(fetch_response_array_buffer),
        js_string!("arrayBuffer"),
        0,
    )
    .build()
}

fn with_fetch_headers<R>(
    this: &JsValue,
    args: &[JsValue],
    context: &mut Context,
    f: impl FnOnce(&[(String, String)], &str) -> R,
) -> JsResult<R> {
    let obj = this
        .as_object()
        .ok_or_else(|| JsNativeError::typ().with_message("invalid Response.headers receiver"))?;
    let data = obj
        .downcast_ref::<FetchHeadersData>()
        .ok_or_else(|| JsNativeError::typ().with_message("invalid Response.headers receiver"))?;
    let name = args
        .get_or_undefined(0)
        .to_string(context)?
        .to_std_string_escaped();
    Ok(f(&data.headers, &name))
}

fn fetch_headers_get(this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    with_fetch_headers(this, args, context, |headers, name| {
        let vals: Vec<&str> = headers
            .iter()
            .filter(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
            .collect();
        if vals.is_empty() {
            JsValue::null()
        } else {
            JsString::from(vals.join(", ")).into()
        }
    })
}

fn fetch_headers_has(this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    with_fetch_headers(this, args, context, |headers, name| {
        JsValue::from(headers.iter().any(|(k, _)| k.eq_ignore_ascii_case(name)))
    })
}

fn read_response_body(this: &JsValue) -> JsResult<String> {
    let obj = this
        .as_object()
        .ok_or_else(|| JsNativeError::typ().with_message("invalid Response receiver"))?;
    let data = obj
        .downcast_ref::<FetchResponseData>()
        .ok_or_else(|| JsNativeError::typ().with_message("invalid Response receiver"))?;
    Ok(data.body.clone())
}

fn fetch_response_text(
    this: &JsValue,
    _args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let body = read_response_body(this)?;
    Ok(JsPromise::resolve(JsString::from(body), context).into())
}

fn fetch_response_json(
    this: &JsValue,
    _args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let body = read_response_body(this)?;
    match serde_json::from_str::<serde_json::Value>(&body) {
        Ok(parsed) => {
            let js_val = JsValue::from_json(&parsed, context)?;
            Ok(JsPromise::resolve(js_val, context).into())
        }
        Err(err) => Ok(JsPromise::reject(
            JsNativeError::syntax().with_message(format!("Invalid JSON in fetch response: {err}")),
            context,
        )
        .into()),
    }
}

fn fetch_response_array_buffer(
    this: &JsValue,
    _args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let obj = this
        .as_object()
        .ok_or_else(|| JsNativeError::typ().with_message("invalid Response receiver"))?;
    let bytes = obj
        .downcast_ref::<FetchResponseData>()
        .ok_or_else(|| JsNativeError::typ().with_message("invalid Response receiver"))?
        .body_bytes
        .clone();
    let block = AlignedVec::from_iter(0, bytes.iter().copied());
    let buf = JsArrayBuffer::from_byte_block(block, context)?;
    Ok(JsPromise::resolve(JsValue::from(buf), context).into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dom::parse_html_chunked;

    fn text_by_id(dom: &SlabDom, id: &str) -> String {
        let slot = dom
            .iter_slots()
            .find(|s| s.attr("id") == Some(id))
            .expect("element with id");
        dom.text_content(slot.slot_index)
    }

    #[test]
    fn dom_content_loaded_dispatches_to_document_and_window_listeners() {
        let html = r#"<!doctype html><html><body>
            <div id="log">init</div>
            <script>
                document.addEventListener("DOMContentLoaded", function(e) {
                    var el = document.getElementById("log");
                    el.textContent = e.type + ":doc";
                });
                window.addEventListener("DOMContentLoaded", function(e) {
                    var el = document.getElementById("log");
                    el.textContent = el.textContent + "+" + e.type + ":win";
                });
            </script>
        </body></html>"#;
        let mut dom = parse_html_chunked(html);
        let outcome = execute_document_scripts(&mut dom, JsLimits::default())
            .expect("execute document scripts");
        assert!(outcome.dom_mutated);
        assert_eq!(
            text_by_id(&dom, "log"),
            "DOMContentLoaded:doc+DOMContentLoaded:win"
        );
    }

    #[test]
    fn fetch_data_url_json_and_base64_resolve_and_mutate_dom() {
        let html = r#"<!doctype html><html><body>
            <div id="json-out">pending</div>
            <div id="b64-out">pending</div>
        </body></html>"#;
        let mut dom = parse_html_chunked(html);
        let script = r#"
            fetch('data:application/json,{"greeting":"hello"}')
                .then(function(r) { return r.json(); })
                .then(function(d) {
                    document.getElementById("json-out").textContent = d.greeting;
                });
            fetch('data:text/plain;base64,V29ybGQ=')
                .then(function(r) { return r.text(); })
                .then(function(t) {
                    document.getElementById("b64-out").textContent = t;
                });
        "#;
        let (outcome, err) = eval_script_on_dom_with_fetch(
            &mut dom,
            script,
            Some("https://example.test/"),
            JsLimits::default(),
            &HashMap::new(),
            None,
        );
        assert!(err.is_none(), "unexpected script error: {err:?}");
        assert!(outcome.dom_mutated);
        assert!(outcome.pending_fetches.is_empty());
        assert_eq!(text_by_id(&dom, "json-out"), "hello");
        assert_eq!(text_by_id(&dom, "b64-out"), "World");
    }

    #[test]
    fn fetch_uncached_url_records_pending_fetch_and_rejects() {
        let html = r#"<!doctype html><html><body><div id="err">none</div></body></html>"#;
        let mut dom = parse_html_chunked(html);
        let script = r#"
            fetch('/api/missing').catch(function(e) {
                document.getElementById("err").textContent = e.message;
            });
        "#;
        let (outcome, err) = eval_script_on_dom_with_fetch(
            &mut dom,
            script,
            Some("https://example.test/page"),
            JsLimits::default(),
            &HashMap::new(),
            None,
        );
        assert!(err.is_none(), "unexpected script error: {err:?}");
        assert_eq!(
            outcome.pending_fetches,
            vec![JsPendingFetch {
                url: "https://example.test/api/missing".to_owned(),
                method: "GET".to_owned(),
                headers: Vec::new(),
                body: None,
                with_credentials: false,
                timeout_ms: None,
            }]
        );
        assert_eq!(text_by_id(&dom, "err"), "fetch target not prefetched");
    }

    #[test]
    fn fetch_uncached_post_records_method_headers_and_body() {
        let html = r#"<!doctype html><html><body><div id="err">none</div></body></html>"#;
        let mut dom = parse_html_chunked(html);
        let script = r#"
            fetch('/api/items', {
                method: 'post',
                headers: { 'Content-Type': 'application/json', 'X-Token': 'abc' },
                body: '{"name":"widget"}'
            }).catch(function(e) {
                document.getElementById("err").textContent = e.message;
            });
        "#;
        let (outcome, err) = eval_script_on_dom_with_fetch(
            &mut dom,
            script,
            Some("https://example.test/app"),
            JsLimits::default(),
            &HashMap::new(),
            None,
        );
        assert!(err.is_none(), "unexpected script error: {err:?}");
        assert_eq!(
            outcome.pending_fetches,
            vec![JsPendingFetch {
                url: "https://example.test/api/items".to_owned(),
                method: "POST".to_owned(),
                headers: vec![
                    ("Content-Type".to_owned(), "application/json".to_owned()),
                    ("X-Token".to_owned(), "abc".to_owned()),
                ],
                body: Some(br#"{"name":"widget"}"#.to_vec()),
                with_credentials: false,
                timeout_ms: None,
            }]
        );
        assert_eq!(text_by_id(&dom, "err"), "fetch target not prefetched");
    }

    #[test]
    fn fetch_init_parses_method_headers_body_and_rejects_forbidden_methods() {
        let html = r#"<!doctype html><html><body>
            <div id="post-out">pending</div>
            <div id="head-out">pending</div>
            <div id="bad-method">pending</div>
            <div id="control-method">pending</div>
        </body></html>"#;
        let mut dom = parse_html_chunked(html);
        let mut cache = HashMap::new();
        let submit_response = JsFetchResponse {
            status: 201,
            url: "https://example.test/api/submit".to_owned(),
            headers: vec![("content-type".to_owned(), "application/json".to_owned())],
            body: r#"{"saved":true}"#.to_owned(),
            body_bytes: br#"{"saved":true}"#.to_vec(),
            timed_out: false,
        };
        cache.insert(
            (
                "POST".to_owned(),
                "https://example.test/api/submit".to_owned(),
                axp_browser_ipc::fnv1a_64_hex(br#"{"name":"test"}"#),
            ),
            submit_response.clone(),
        );
        cache.insert(
            (
                "HEAD".to_owned(),
                "https://example.test/api/submit".to_owned(),
                String::new(),
            ),
            submit_response,
        );
        let script = r#"
            fetch('/api/submit', {
                method: 'post',
                headers: { 'Content-Type': 'application/json', 'X-Custom': '1' },
                body: JSON.stringify({ name: 'test' })
            })
                .then(function(r) { return r.json(); })
                .then(function(d) {
                    document.getElementById('post-out').textContent = String(d.saved);
                });

            fetch('/api/submit', {
                method: 'head',
                headers: [['Accept', 'application/json']]
            })
                .then(function(r) { return r.text(); })
                .then(function(t) {
                    document.getElementById('head-out').textContent = 'len:' + t.length;
                });

            fetch('/api/submit', { method: 'BOGUS' })
                .catch(function(e) {
                    document.getElementById('bad-method').textContent = e.name;
                });

            fetch('/api/submit', { method: 'TRACE' })
                .catch(function(e) {
                    document.getElementById('control-method').textContent = e.name;
                });
        "#;
        let (outcome, err) = eval_script_on_dom_with_fetch(
            &mut dom,
            script,
            Some("https://example.test/"),
            JsLimits::default(),
            &cache,
            None,
        );
        assert!(err.is_none(), "unexpected script error: {err:?}");
        assert!(outcome.dom_mutated);
        assert!(outcome.pending_fetches.is_empty());
        assert_eq!(text_by_id(&dom, "post-out"), "true");
        assert_eq!(text_by_id(&dom, "head-out"), "len:0");
        assert_eq!(text_by_id(&dom, "bad-method"), "TypeError");
        assert_eq!(text_by_id(&dom, "control-method"), "TypeError");
    }

    #[test]
    fn fetch_cache_separates_same_url_get_and_post_and_settles_status_zero() {
        let html = r#"<!doctype html><html><body>
            <div id="get-out">pending</div>
            <div id="post-out">pending</div>
            <div id="net-err">pending</div>
        </body></html>"#;
        let mut dom = parse_html_chunked(html);
        let mut cache = HashMap::new();
        cache.insert(
            (
                "GET".to_owned(),
                "https://example.test/api/item".to_owned(),
                String::new(),
            ),
            JsFetchResponse {
                status: 200,
                url: "https://example.test/api/item".to_owned(),
                headers: Vec::new(),
                body: "from-get".to_owned(),
                body_bytes: b"from-get".to_vec(),
                timed_out: false,
            },
        );
        cache.insert(
            (
                "POST".to_owned(),
                "https://example.test/api/item".to_owned(),
                axp_browser_ipc::fnv1a_64_hex(b"x"),
            ),
            JsFetchResponse {
                status: 201,
                url: "https://example.test/api/item".to_owned(),
                headers: Vec::new(),
                body: "from-post".to_owned(),
                body_bytes: b"from-post".to_vec(),
                timed_out: false,
            },
        );
        cache.insert(
            (
                "GET".to_owned(),
                "https://example.test/api/down".to_owned(),
                String::new(),
            ),
            JsFetchResponse {
                status: 0,
                url: "https://example.test/api/down".to_owned(),
                headers: Vec::new(),
                body: String::new(),
                body_bytes: Vec::new(),
                timed_out: false,
            },
        );
        let script = r#"
            fetch('/api/item')
                .then(function(r) { return r.text(); })
                .then(function(t) { document.getElementById('get-out').textContent = t; });
            fetch('/api/item', { method: 'POST', body: 'x' })
                .then(function(r) { return r.text(); })
                .then(function(t) { document.getElementById('post-out').textContent = t; });
            fetch('/api/down')
                .catch(function(e) {
                    document.getElementById('net-err').textContent = e.name + ':' + e.message;
                });
        "#;
        let (outcome, err) = eval_script_on_dom_with_fetch(
            &mut dom,
            script,
            Some("https://example.test/"),
            JsLimits::default(),
            &cache,
            None,
        );
        assert!(err.is_none(), "unexpected script error: {err:?}");
        assert!(outcome.pending_fetches.is_empty());
        assert_eq!(text_by_id(&dom, "get-out"), "from-get");
        assert_eq!(text_by_id(&dom, "post-out"), "from-post");
        assert_eq!(text_by_id(&dom, "net-err"), "TypeError:fetch network error");
    }

    #[test]
    fn pending_fetches_deduplicate_by_url_method_and_body() {
        let html = r#"<!doctype html><html><body></body></html>"#;
        let mut dom = parse_html_chunked(html);
        let script = r#"
            fetch('/api/items', { method: 'POST', body: '{"a":1}' }).catch(function() {});
            fetch('/api/items', { method: 'POST', body: '{"a":1}' }).catch(function() {});
            fetch('/api/items', { method: 'POST', body: '{"a":2}' }).catch(function() {});
        "#;
        let (outcome, err) = eval_script_on_dom_with_fetch(
            &mut dom,
            script,
            Some("https://example.test/"),
            JsLimits::default(),
            &HashMap::new(),
            None,
        );
        assert!(err.is_none(), "unexpected script error: {err:?}");
        assert_eq!(outcome.pending_fetches.len(), 2);
        assert_eq!(
            outcome.pending_fetches[0].body,
            Some(br#"{"a":1}"#.to_vec())
        );
        assert_eq!(
            outcome.pending_fetches[1].body,
            Some(br#"{"a":2}"#.to_vec())
        );
    }

    #[test]
    fn fetch_aborted_signal_rejects_with_abort_error_without_pending_fetch() {
        let html = r#"<!doctype html><html><body><div id="out">pending</div></body></html>"#;
        let mut dom = parse_html_chunked(html);
        let script = r#"
            var ctrl = new AbortController();
            ctrl.abort();
            fetch('/api/never', { method: 'POST', body: 'hi', signal: ctrl.signal })
                .then(function() {
                    document.getElementById('out').textContent = 'unexpected-ok';
                })
                .catch(function(e) {
                    document.getElementById('out').textContent = e.name;
                });
        "#;
        let (outcome, err) = eval_script_on_dom_with_fetch(
            &mut dom,
            script,
            Some("https://example.test/"),
            JsLimits::default(),
            &HashMap::new(),
            None,
        );
        assert!(err.is_none(), "unexpected script error: {err:?}");
        assert!(outcome.pending_fetches.is_empty());
        assert_eq!(text_by_id(&dom, "out"), "AbortError");
    }

    #[test]
    fn fetch_cache_separates_post_bodies_without_collision() {
        let html = r#"<!doctype html><html><body>
            <div id="a">pending</div>
            <div id="b">pending</div>
        </body></html>"#;
        let mut dom = parse_html_chunked(html);
        let mut cache = HashMap::new();
        cache.insert(
            (
                "POST".to_owned(),
                "https://example.test/api/echo".to_owned(),
                axp_browser_ipc::fnv1a_64_hex(b"alpha"),
            ),
            JsFetchResponse {
                status: 200,
                url: "https://example.test/api/echo".to_owned(),
                headers: Vec::new(),
                body: "echo:alpha".to_owned(),
                body_bytes: b"echo:alpha".to_vec(),
                timed_out: false,
            },
        );
        cache.insert(
            (
                "POST".to_owned(),
                "https://example.test/api/echo".to_owned(),
                axp_browser_ipc::fnv1a_64_hex(b"beta"),
            ),
            JsFetchResponse {
                status: 200,
                url: "https://example.test/api/echo".to_owned(),
                headers: Vec::new(),
                body: "echo:beta".to_owned(),
                body_bytes: b"echo:beta".to_vec(),
                timed_out: false,
            },
        );
        let script = r#"
            fetch('/api/echo', { method: 'POST', body: 'alpha' })
                .then(function(r) { return r.text(); })
                .then(function(t) { document.getElementById('a').textContent = t; });
            fetch('/api/echo', { method: 'POST', body: 'beta' })
                .then(function(r) { return r.text(); })
                .then(function(t) { document.getElementById('b').textContent = t; });
        "#;
        let (outcome, err) = eval_script_on_dom_with_fetch(
            &mut dom,
            script,
            Some("https://example.test/"),
            JsLimits::default(),
            &cache,
            None,
        );
        assert!(err.is_none(), "unexpected script error: {err:?}");
        assert!(outcome.pending_fetches.is_empty());
        assert_eq!(text_by_id(&dom, "a"), "echo:alpha");
        assert_eq!(text_by_id(&dom, "b"), "echo:beta");
    }

    #[test]
    fn fetch_non_empty_post_does_not_hit_empty_body_cache_entry() {
        let html = r#"<!doctype html><html><body><div id="out">pending</div></body></html>"#;
        let mut dom = parse_html_chunked(html);
        let mut cache = HashMap::new();
        cache.insert(
            (
                "POST".to_owned(),
                "https://example.test/api/submit".to_owned(),
                String::new(),
            ),
            JsFetchResponse {
                status: 200,
                url: "https://example.test/api/submit".to_owned(),
                headers: Vec::new(),
                body: "empty-body-response".to_owned(),
                body_bytes: b"empty-body-response".to_vec(),
                timed_out: false,
            },
        );
        let script = r#"
            fetch('/api/submit', { method: 'POST', body: 'non-empty' })
                .then(function(r) { return r.text(); })
                .then(function(t) { document.getElementById('out').textContent = t; })
                .catch(function(e) { document.getElementById('out').textContent = 'miss:' + e.message; });
        "#;
        let (outcome, err) = eval_script_on_dom_with_fetch(
            &mut dom,
            script,
            Some("https://example.test/"),
            JsLimits::default(),
            &cache,
            None,
        );
        assert!(err.is_none(), "unexpected script error: {err:?}");
        assert_eq!(text_by_id(&dom, "out"), "miss:fetch target not prefetched");
        assert_eq!(
            outcome.pending_fetches,
            vec![JsPendingFetch {
                url: "https://example.test/api/submit".to_owned(),
                method: "POST".to_owned(),
                headers: Vec::new(),
                body: Some(b"non-empty".to_vec()),
                with_credentials: false,
                timeout_ms: None,
            }]
        );
    }

    #[test]
    fn dom_exception_constructor_abort_error_and_quota_exceeded_error() {
        let html = r#"<!doctype html><html><body>
            <div id="ctor">pending</div>
            <div id="abort">pending</div>
            <div id="quota">pending</div>
        </body></html>"#;
        let mut dom = parse_html_chunked(html);
        let script = r#"
            var ex = new DOMException('bad state', 'InvalidStateError');
            var def = new DOMException();
            document.getElementById('ctor').textContent =
                String(ex instanceof DOMException) + ':' +
                String(ex instanceof Error) + ':' +
                ex.name + ':' + ex.message + ':' +
                def.name + ':' + def.message;

            var ctrl = new AbortController();
            ctrl.abort();
            fetch('/api/aborted', { signal: ctrl.signal }).catch(function(e) {
                document.getElementById('abort').textContent =
                    String(e instanceof DOMException) + ':' + e.name;
            });

            try {
                for (var i = 0; i < 260; i++) {
                    localStorage.setItem('k' + i, 'v');
                }
            } catch (e) {
                document.getElementById('quota').textContent =
                    String(e instanceof DOMException) + ':' + e.name;
            }
        "#;
        let (_outcome, err) = eval_script_on_dom_with_fetch(
            &mut dom,
            script,
            Some("https://example.test/app"),
            JsLimits::default(),
            &HashMap::new(),
            None,
        );
        assert!(err.is_none(), "unexpected script error: {err:?}");
        assert_eq!(
            text_by_id(&dom, "ctor"),
            "true:true:InvalidStateError:bad state:Error:"
        );
        assert_eq!(text_by_id(&dom, "abort"), "true:AbortError");
        assert_eq!(text_by_id(&dom, "quota"), "true:QuotaExceededError");
    }

    #[test]
    fn local_storage_dispatches_storage_events_on_window() {
        let html = r#"<!doctype html><html><body><div id="log"></div></body></html>"#;
        let mut dom = parse_html_chunked(html);
        let script = r#"
            var events = [];
            window.addEventListener('storage', function(e) {
                events.push([e.type, String(e.key), String(e.oldValue), String(e.newValue), e.url].join('|'));
            });
            localStorage.setItem('theme', 'dark');
            localStorage.setItem('theme', 'dark');
            localStorage.setItem('theme', 'light');
            localStorage.removeItem('missing');
            localStorage.removeItem('theme');
            localStorage.clear();
            localStorage.setItem('a', '1');
            localStorage.clear();
            document.getElementById('log').textContent = events.join('\n');
        "#;
        let (_outcome, err) = eval_script_on_dom_with_fetch(
            &mut dom,
            script,
            Some("https://example.test/settings"),
            JsLimits::default(),
            &HashMap::new(),
            None,
        );
        assert!(err.is_none(), "unexpected script error: {err:?}");
        assert_eq!(
            text_by_id(&dom, "log"),
            [
                "storage|theme|null|dark|https://example.test/settings",
                "storage|theme|dark|light|https://example.test/settings",
                "storage|theme|light|null|https://example.test/settings",
                "storage|a|null|1|https://example.test/settings",
                "storage|null|null|null|https://example.test/settings",
            ]
            .join("\n")
        );
    }

    #[test]
    fn xml_http_request_get_post_and_data_url() {
        let html = r#"<!doctype html><html><body>
            <div id="get">pending</div>
            <div id="post">pending</div>
            <div id="data">pending</div>
        </body></html>"#;
        let mut dom = parse_html_chunked(html);
        let mut cache = HashMap::new();
        cache.insert(
            (
                "GET".to_owned(),
                "https://example.test/api/info".to_owned(),
                String::new(),
            ),
            JsFetchResponse {
                status: 200,
                url: "https://example.test/api/info".to_owned(),
                headers: vec![("Content-Type".to_owned(), "application/json".to_owned())],
                body: r#"{"ok":true}"#.to_owned(),
                body_bytes: br#"{"ok":true}"#.to_vec(),
                timed_out: false,
            },
        );
        cache.insert(
            (
                "POST".to_owned(),
                "https://example.test/api/echo".to_owned(),
                axp_browser_ipc::fnv1a_64_hex(b"hello"),
            ),
            JsFetchResponse {
                status: 201,
                url: "https://example.test/api/echo".to_owned(),
                headers: vec![("X-Reply".to_owned(), "yes".to_owned())],
                body: "echo:hello".to_owned(),
                body_bytes: b"echo:hello".to_vec(),
                timed_out: false,
            },
        );
        let script = r#"
            var states = [];
            var x1 = new XMLHttpRequest();
            states.push(x1.readyState);
            x1.onreadystatechange = function() { states.push(x1.readyState); };
            x1.onload = function() {
                document.getElementById('get').textContent =
                    String(x1 instanceof XMLHttpRequest) + ':' +
                    states.join(',') + ':' +
                    x1.status + ':' +
                    x1.getResponseHeader('content-type') + ':' +
                    x1.responseText;
            };
            x1.open('GET', '/api/info', true);
            x1.send();

            var x2 = new XMLHttpRequest();
            x2.open('post', '/api/echo');
            x2.setRequestHeader('X-Custom', '1');
            x2.onload = function() {
                document.getElementById('post').textContent =
                    x2.status + ':' + x2.getResponseHeader('x-reply') + ':' + x2.responseText;
            };
            x2.send('hello');

            var x3 = new XMLHttpRequest();
            x3.open('GET', 'data:text/plain;base64,SGk=');
            x3.onload = function() {
                document.getElementById('data').textContent = x3.status + ':' + x3.responseText;
            };
            x3.send();
        "#;
        let (_outcome, err) = eval_script_on_dom_with_fetch(
            &mut dom,
            script,
            Some("https://example.test/"),
            JsLimits::default(),
            &cache,
            None,
        );
        assert!(err.is_none(), "unexpected script error: {err:?}");
        assert_eq!(
            text_by_id(&dom, "get"),
            r#"true:0,1,2,3,4:200:application/json:{"ok":true}"#
        );
        assert_eq!(text_by_id(&dom, "post"), "201:yes:echo:hello");
        assert_eq!(text_by_id(&dom, "data"), "200:Hi");
    }

    #[test]
    fn xml_http_request_error_and_uncached_paths() {
        let html = r#"<!doctype html><html><body>
            <div id="err0">pending</div>
            <div id="miss">pending</div>
        </body></html>"#;
        let mut dom = parse_html_chunked(html);
        let mut cache = HashMap::new();
        cache.insert(
            (
                "GET".to_owned(),
                "https://example.test/api/down".to_owned(),
                String::new(),
            ),
            JsFetchResponse {
                status: 0,
                url: "https://example.test/api/down".to_owned(),
                headers: Vec::new(),
                body: String::new(),
                body_bytes: Vec::new(),
                timed_out: false,
            },
        );
        let script = r#"
            var x4 = new XMLHttpRequest();
            x4.open('GET', '/api/down');
            x4.onerror = function() {
                document.getElementById('err0').textContent = 'err:' + x4.readyState + ':' + x4.status;
            };
            x4.send();

            var x5 = new XMLHttpRequest();
            x5.open('POST', '/api/uncached');
            x5.setRequestHeader('X-Test', 'ok');
            x5.onerror = function() {
                document.getElementById('miss').textContent = 'miss:' + x5.readyState + ':' + x5.status;
            };
            x5.send('payload');
        "#;
        let (outcome, err) = eval_script_on_dom_with_fetch(
            &mut dom,
            script,
            Some("https://example.test/"),
            JsLimits::default(),
            &cache,
            None,
        );
        assert!(err.is_none(), "unexpected script error: {err:?}");
        assert_eq!(text_by_id(&dom, "err0"), "err:4:0");
        assert_eq!(text_by_id(&dom, "miss"), "miss:4:0");
        assert_eq!(
            outcome.pending_fetches,
            vec![JsPendingFetch {
                url: "https://example.test/api/uncached".to_owned(),
                method: "POST".to_owned(),
                headers: vec![("X-Test".to_owned(), "ok".to_owned())],
                body: Some(b"payload".to_vec()),
                with_credentials: false,
                timeout_ms: None,
            }]
        );
    }

    #[test]
    fn fetch_array_buffer_preserves_non_utf8_bytes_and_credentials_include() {
        let html = r#"<!doctype html><html><body>
            <div id="bin">pending</div>
        </body></html>"#;
        let mut dom = parse_html_chunked(html);
        let raw = vec![0xFFu8, 0x00, 0xFE, 0x01];
        let mut cache = HashMap::new();
        cache.insert(
            (
                "GET".to_owned(),
                "https://example.test/api/raw".to_owned(),
                String::new(),
            ),
            JsFetchResponse {
                status: 200,
                url: "https://example.test/api/raw".to_owned(),
                headers: vec![(
                    "content-type".to_owned(),
                    "application/octet-stream".to_owned(),
                )],
                body: String::from_utf8_lossy(&raw).into_owned(),
                body_bytes: raw,
                timed_out: false,
            },
        );
        let script = r#"
            fetch('/api/raw')
                .then(function(r) { return r.arrayBuffer(); })
                .then(function(buf) {
                    var bytes = new Uint8Array(buf);
                    document.getElementById('bin').textContent =
                        String(buf instanceof ArrayBuffer) + ':' +
                        Array.from(bytes).join(',');
                });
            fetch('/api/auth', { credentials: 'include' }).catch(function() {});
        "#;
        let (outcome, err) = eval_script_on_dom_with_fetch(
            &mut dom,
            script,
            Some("https://example.test/"),
            JsLimits::default(),
            &cache,
            None,
        );
        assert!(err.is_none(), "unexpected script error: {err:?}");
        assert_eq!(text_by_id(&dom, "bin"), "true:255,0,254,1");
        assert_eq!(
            outcome.pending_fetches,
            vec![JsPendingFetch {
                url: "https://example.test/api/auth".to_owned(),
                method: "GET".to_owned(),
                headers: Vec::new(),
                body: None,
                with_credentials: true,
                timeout_ms: None,
            }]
        );
    }
}
