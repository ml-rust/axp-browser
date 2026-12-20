//! Host-brokered `fetch(input, init?)` binding and request parsing for `boa_engine`.

use axp_browser_ipc::{WireCredentialsMode, fnv1a_64_hex};
use boa_engine::builtins::promise::ResolvingFunctions;
use boa_engine::object::builtins::{JsArray, JsPromise};
use boa_engine::property::PropertyKey;
use boa_engine::{
    Context, Finalize, JsArgs, JsData, JsError, JsNativeError, JsObject, JsResult, JsValue, Trace,
    js_string,
};
use boa_gc::GcRefCell;
use url::Url;

use crate::js::backend::JsFetchResponse;
use crate::js::dom_bridge::{check_string_limit, with_bridge};
use crate::js::fetch_response::{FetchHeadersData, build_fetch_response_object, reject_type_error};
use crate::js::web_apis::make_dom_exception_error;

const MAX_FETCH_HEADERS: usize = 64;
const MAX_PENDING_FETCHES_PER_TICK: usize = 16;
const MAX_PENDING_FETCH_PROMISES: usize = 512;

#[derive(Trace, Finalize)]
struct PendingFetchEntry {
    #[unsafe_ignore_trace]
    url: String,
    #[unsafe_ignore_trace]
    raw_url: String,
    #[unsafe_ignore_trace]
    method: String,
    #[unsafe_ignore_trace]
    body_hash: String,
    #[unsafe_ignore_trace]
    credentials: WireCredentialsMode,
    #[unsafe_ignore_trace]
    credentials_str: String,
    #[unsafe_ignore_trace]
    headers: Vec<(String, String)>,
    #[unsafe_ignore_trace]
    body: Option<Vec<u8>>,
    #[unsafe_ignore_trace]
    timeout_ms: Option<u32>,
    resolvers: ResolvingFunctions,
}

#[derive(Default, Trace, Finalize, JsData)]
struct PendingFetchPromises {
    entries: GcRefCell<Vec<PendingFetchEntry>>,
}

struct ParsedFetchInit {
    method: String,
    headers: Vec<(String, String)>,
    body: Option<String>,
    aborted: bool,
    credentials: WireCredentialsMode,
    timeout_ms: Option<u32>,
}

type HeaderList = Vec<(String, String)>;

fn js_str(val: &JsValue, ctx: &mut Context) -> JsResult<String> {
    Ok(val.to_string(ctx)?.to_std_string_escaped())
}

fn opt_js_str(val: &JsValue, ctx: &mut Context) -> JsResult<Option<String>> {
    if val.is_undefined() || val.is_null() {
        return Ok(None);
    }
    js_str(val, ctx).map(Some)
}

/// Host-brokered `fetch(input, init?)` returning a settled `Promise<Response>`.
pub(crate) fn global_fetch(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let raw_url = extract_fetch_url(args.get_or_undefined(0), ctx)?;
    let max_bytes = with_bridge(ctx, |state| state.limits.max_string_bytes)?;
    check_string_limit(&raw_url, max_bytes, "fetch URL")?;

    let ParsedFetchInit {
        method,
        headers: request_headers,
        body: request_body,
        aborted,
        credentials,
        timeout_ms,
    } = match parse_fetch_init(args.get_or_undefined(1), max_bytes, ctx)? {
        Ok(parsed) => parsed,
        Err(msg) => return Ok(reject_type_error(msg, ctx)),
    };

    if aborted {
        let err = make_dom_exception_error(ctx, "The operation was aborted.", "AbortError");
        return Ok(JsPromise::reject(err, ctx).into());
    }

    if let Some(promise) = handle_special_scheme_fetch(&raw_url, &method, max_bytes, ctx) {
        return Ok(promise);
    }

    let body_bytes = request_body.map(String::into_bytes);
    let (cached, is_bench, resolved_url) = with_bridge(ctx, |state| {
        let is_bench = state.limits.hard_turn_ceiling_ms > 10_000;
        let resolved_url = state
            .base_url
            .as_deref()
            .and_then(|base| Url::parse(base).ok())
            .and_then(|base| base.join(&raw_url).ok())
            .map_or_else(|| raw_url.clone(), |u| u.to_string());
        let cached = state.lookup_or_record_fetch(
            &raw_url,
            &method,
            request_headers.clone(),
            body_bytes.clone(),
            credentials,
            timeout_ms,
        );
        (cached, is_bench, resolved_url)
    })?;
    match cached {
        Some(resp) if resp.timed_out => {
            let err = make_dom_exception_error(ctx, "The operation timed out.", "TimeoutError");
            Ok(JsPromise::reject(err, ctx).into())
        }
        Some(resp) if resp.status == 0 => Ok(reject_type_error("fetch network error", ctx)),
        Some(mut resp) => {
            if method == "HEAD" {
                resp.body_bytes.clear();
            }
            Ok(JsPromise::resolve(build_fetch_response_object(resp, ctx), ctx).into())
        }
        None if is_bench => Ok(record_pending_fetch_promise(
            ctx,
            resolved_url,
            raw_url,
            method,
            credentials,
            request_headers,
            body_bytes,
            timeout_ms,
        )),
        None => Ok(reject_type_error("fetch target not prefetched", ctx)),
    }
}

fn handle_special_scheme_fetch(
    raw_url: &str,
    method: &str,
    max_bytes: usize,
    ctx: &mut Context,
) -> Option<JsValue> {
    let prefix = raw_url.get(..5)?;
    if prefix.eq_ignore_ascii_case("blob:") {
        let result = match crate::js::blob::lookup_blob(ctx, raw_url) {
            Some((bytes, mime)) => {
                let resp = JsFetchResponse {
                    status: 200,
                    url: raw_url.to_owned(),
                    headers: vec![("content-type".to_owned(), mime)],
                    body_bytes: if method == "HEAD" { Vec::new() } else { bytes },
                    timed_out: false,
                };
                JsPromise::resolve(build_fetch_response_object(resp, ctx), ctx).into()
            }
            None => reject_type_error("blob URL not found", ctx),
        };
        return Some(result);
    }
    if prefix.eq_ignore_ascii_case("data:") {
        let result = match decode_data_url(raw_url, max_bytes) {
            Some(mut resp) => {
                if method == "HEAD" {
                    resp.body_bytes.clear();
                }
                JsPromise::resolve(build_fetch_response_object(resp, ctx), ctx).into()
            }
            None => reject_type_error("invalid data URL in fetch", ctx),
        };
        return Some(result);
    }
    None
}

#[allow(clippy::too_many_arguments)]
fn record_pending_fetch_promise(
    ctx: &mut Context,
    url: String,
    raw_url: String,
    method: String,
    credentials: WireCredentialsMode,
    headers: HeaderList,
    body: Option<Vec<u8>>,
    timeout_ms: Option<u32>,
) -> JsValue {
    if ctx.get_data::<PendingFetchPromises>().is_none() {
        ctx.insert_data(PendingFetchPromises::default());
    }
    if let Some(store) = ctx.get_data::<PendingFetchPromises>()
        && store.entries.borrow().len() >= MAX_PENDING_FETCH_PROMISES
    {
        return reject_type_error("too many pending fetch requests", ctx);
    }
    let (promise, resolvers) = JsPromise::new_pending(ctx);
    let body_hash = body.as_deref().map_or_else(String::new, fnv1a_64_hex);
    let credentials_str = credentials.as_header_str().to_owned();
    if let Some(store) = ctx.get_data::<PendingFetchPromises>() {
        store.entries.borrow_mut().push(PendingFetchEntry {
            url,
            raw_url,
            method,
            body_hash,
            credentials,
            credentials_str,
            headers,
            body,
            timeout_ms,
            resolvers,
        });
    }
    promise.into()
}

/// Settle any pending bench-mode `fetch()` promises whose responses have arrived
/// in `state.fetch_cache`, and re-queue unfulfilled entries into `state.pending_fetches`.
pub(crate) fn resolve_pending_fetch_promises(ctx: &mut Context) -> JsResult<usize> {
    let Some(store) = ctx.get_data::<PendingFetchPromises>() else {
        return Ok(0);
    };
    let mut ready: Vec<(PendingFetchEntry, JsFetchResponse)> = Vec::new();
    let mut still_pending: Vec<PendingFetchEntry> = Vec::new();
    let drained: Vec<PendingFetchEntry> = std::mem::take(&mut *store.entries.borrow_mut());
    if drained.is_empty() {
        return Ok(0);
    }
    let mut requeue_budget = MAX_PENDING_FETCHES_PER_TICK;
    let mut requeued_count = 0usize;
    for entry in drained {
        let lookup = with_bridge(ctx, |state| {
            for candidate in [entry.raw_url.as_str(), entry.url.as_str()] {
                let key = (
                    entry.method.clone(),
                    candidate.to_owned(),
                    entry.body_hash.clone(),
                    entry.credentials_str.clone(),
                );
                if let Some(resp) = state.fetch_cache.get(&key) {
                    return Some(resp.clone());
                }
            }
            if requeue_budget > 0 && state.pending_fetches.len() < MAX_PENDING_FETCHES_PER_TICK {
                let _ = state.lookup_or_record_fetch(
                    &entry.raw_url,
                    &entry.method,
                    entry.headers.clone(),
                    entry.body.clone(),
                    entry.credentials,
                    entry.timeout_ms,
                );
                requeue_budget = requeue_budget.saturating_sub(1);
                requeued_count = requeued_count.saturating_add(1);
            }
            None
        })?;
        match lookup {
            Some(resp) => ready.push((entry, resp)),
            None => still_pending.push(entry),
        }
    }
    if !still_pending.is_empty() && requeued_count > 0 {
        let shift = requeued_count % still_pending.len();
        still_pending.rotate_left(shift);
    }
    *store.entries.borrow_mut() = still_pending;

    let resolved_count = ready.len();
    for (entry, mut resp) in ready {
        if resp.timed_out {
            let err = make_dom_exception_error(ctx, "The operation timed out.", "TimeoutError")
                .to_opaque(ctx);
            let _ = entry
                .resolvers
                .reject
                .call(&JsValue::undefined(), &[err], ctx);
        } else if resp.status == 0 {
            let err =
                JsError::from_native(JsNativeError::typ().with_message("fetch network error"))
                    .to_opaque(ctx);
            let _ = entry
                .resolvers
                .reject
                .call(&JsValue::undefined(), &[err], ctx);
        } else {
            if entry.method == "HEAD" {
                resp.body_bytes.clear();
            }
            let obj = build_fetch_response_object(resp, ctx);
            let _ = entry
                .resolvers
                .resolve
                .call(&JsValue::undefined(), &[obj.into()], ctx);
        }
    }
    Ok(resolved_count)
}

fn parse_fetch_init(
    init_val: &JsValue,
    max_bytes: usize,
    ctx: &mut Context,
) -> JsResult<Result<ParsedFetchInit, &'static str>> {
    if init_val.is_undefined() || init_val.is_null() {
        return Ok(Ok(ParsedFetchInit {
            method: "GET".to_owned(),
            headers: Vec::new(),
            body: None,
            aborted: false,
            credentials: WireCredentialsMode::SameOrigin,
            timeout_ms: None,
        }));
    }
    let Some(init_obj) = init_val.as_object() else {
        return Ok(Err("fetch init must be an object"));
    };

    let (aborted, timeout_ms) = parse_fetch_signal(&init_obj, ctx)?;

    let credentials = match opt_js_str(&init_obj.get(js_string!("credentials"), ctx)?, ctx)? {
        None => WireCredentialsMode::SameOrigin,
        Some(raw) => match raw.as_str() {
            "omit" => WireCredentialsMode::Omit,
            "same-origin" => WireCredentialsMode::SameOrigin,
            "include" => WireCredentialsMode::Include,
            _ => return Ok(Err("invalid fetch credentials mode")),
        },
    };

    let method = match opt_js_str(&init_obj.get(js_string!("method"), ctx)?, ctx)? {
        None => "GET".to_owned(),
        Some(raw_method) => {
            check_string_limit(&raw_method, max_bytes, "fetch method")?;
            match parse_fetch_method(&raw_method) {
                Ok(normalized) => normalized,
                Err(msg) => return Ok(Err(msg)),
            }
        }
    };

    let headers_val = init_obj.get(js_string!("headers"), ctx)?;
    let headers = match parse_fetch_headers(&headers_val, max_bytes, ctx)? {
        Ok(parsed) => parsed,
        Err(msg) => return Ok(Err(msg)),
    };

    let body = opt_js_str(&init_obj.get(js_string!("body"), ctx)?, ctx)?;
    if let Some(ref body_str) = body {
        check_string_limit(body_str, max_bytes, "fetch body")?;
    }

    Ok(Ok(ParsedFetchInit {
        method,
        headers,
        body,
        aborted,
        credentials,
        timeout_ms,
    }))
}

fn parse_fetch_signal(init_obj: &JsObject, context: &mut Context) -> JsResult<(bool, Option<u32>)> {
    let Some(sig) = init_obj.get(js_string!("signal"), context)?.as_object() else {
        return Ok((false, None));
    };
    let aborted = sig.get(js_string!("aborted"), context)?.to_boolean();
    let raw_timeout = sig.get(js_string!("__axp_timeout_ms"), context)?;
    let timeout_ms = if raw_timeout.is_undefined() || raw_timeout.is_null() {
        None
    } else {
        let ms = raw_timeout.to_number(context)?;
        (ms.is_finite() && ms > 0.0).then_some(ms.clamp(1.0, 30_000.0) as u32)
    };
    Ok((aborted, timeout_ms))
}

fn parse_fetch_headers(
    val: &JsValue,
    max: usize,
    ctx: &mut Context,
) -> JsResult<Result<HeaderList, &'static str>> {
    if val.is_undefined() || val.is_null() {
        return Ok(Ok(Vec::new()));
    }
    let Some(obj) = val.as_object() else {
        return Ok(Err("fetch headers must be an object"));
    };
    if let Some(data) = obj.downcast_ref::<FetchHeadersData>() {
        return Ok(Ok(data.headers.clone()));
    }
    if obj.is_array() {
        return parse_fetch_header_pairs(&obj, max, ctx);
    }
    parse_fetch_header_record(&obj, max, ctx)
}

fn push_fetch_header(
    out: &mut HeaderList,
    name: String,
    val: String,
    max: usize,
) -> JsResult<Result<(), &'static str>> {
    check_string_limit(&name, max, "fetch header name")?;
    check_string_limit(&val, max, "fetch header value")?;
    if let Err(msg) = validate_fetch_header_name(&name) {
        return Ok(Err(msg));
    }
    out.push((name, val));
    Ok(Ok(()))
}

fn parse_fetch_header_pairs(
    obj: &JsObject,
    max: usize,
    ctx: &mut Context,
) -> JsResult<Result<HeaderList, &'static str>> {
    let arr = JsArray::from_object(obj.clone())?;
    let count = u32::try_from(arr.length(ctx)?)
        .unwrap_or(MAX_FETCH_HEADERS as u32)
        .min(MAX_FETCH_HEADERS as u32);
    let mut out = Vec::with_capacity(count as usize);
    for idx in 0..count {
        let Some(pair) = arr.get(idx, ctx)?.as_object() else {
            return Ok(Err("fetch header entry must be a [name, value] pair"));
        };
        let name = js_str(&pair.get(0u32, ctx)?, ctx)?;
        let val = js_str(&pair.get(1u32, ctx)?, ctx)?;
        if let Err(msg) = push_fetch_header(&mut out, name, val, max)? {
            return Ok(Err(msg));
        }
    }
    Ok(Ok(out))
}

fn parse_fetch_header_record(
    obj: &JsObject,
    max: usize,
    ctx: &mut Context,
) -> JsResult<Result<HeaderList, &'static str>> {
    let mut out = Vec::new();
    for key in obj
        .own_property_keys(ctx)?
        .into_iter()
        .take(MAX_FETCH_HEADERS)
    {
        let name = match &key {
            PropertyKey::String(s) => s.to_std_string_escaped(),
            PropertyKey::Index(i) => i.get().to_string(),
            PropertyKey::Symbol(_) => continue,
        };
        let val = js_str(&obj.get(key, ctx)?, ctx)?;
        if let Err(msg) = push_fetch_header(&mut out, name, val, max)? {
            return Ok(Err(msg));
        }
    }
    Ok(Ok(out))
}

fn extract_fetch_url(input: &JsValue, ctx: &mut Context) -> JsResult<String> {
    if let Some(obj) = input.as_object()
        && let Some(url) = opt_js_str(&obj.get(js_string!("url"), ctx)?, ctx)?
    {
        return Ok(url);
    }
    js_str(input, ctx)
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
