//! Host-brokered `fetch(input, init?)` binding and request parsing for `boa_engine`.

use axp_browser_ipc::WireCredentialsMode;
use boa_engine::object::builtins::{JsArray, JsPromise};
use boa_engine::property::PropertyKey;
use boa_engine::{Context, JsArgs, JsObject, JsResult, JsValue, js_string};

use crate::js::dom_bridge::{
    check_string_limit, decode_data_url, parse_fetch_method, validate_fetch_header_name,
    with_bridge,
};
use crate::js::fetch_response::{FetchHeadersData, build_fetch_response_object, reject_type_error};
use crate::js::web_apis::make_dom_exception_error;

const MAX_FETCH_HEADERS: usize = 64;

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

    if raw_url
        .get(..5)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case("data:"))
    {
        return match decode_data_url(&raw_url, max_bytes) {
            Some(mut resp) => {
                if method == "HEAD" {
                    resp.body_bytes.clear();
                }
                Ok(JsPromise::resolve(build_fetch_response_object(resp, ctx), ctx).into())
            }
            None => Ok(reject_type_error("invalid data URL in fetch", ctx)),
        };
    }

    let cached = with_bridge(ctx, |state| {
        state.lookup_or_record_fetch(
            &raw_url,
            &method,
            request_headers,
            request_body.map(String::into_bytes),
            credentials,
            timeout_ms,
        )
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
        None => Ok(reject_type_error("fetch target not prefetched", ctx)),
    }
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
