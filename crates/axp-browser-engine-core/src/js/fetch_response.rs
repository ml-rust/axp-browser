//! `fetch()` `Response` and `Headers` JS object construction and body consumption helpers.

use std::cell::Cell;

use boa_engine::object::ObjectInitializer;
use boa_engine::object::builtins::{AlignedVec, JsArrayBuffer, JsPromise, JsUint8Array};
use boa_engine::property::Attribute;
use boa_engine::{
    Context, Finalize, JsArgs, JsData, JsNativeError, JsObject, JsResult, JsString, JsValue,
    NativeFunction, Trace, js_string,
};

use crate::js::backend::JsFetchResponse;
use crate::js::dom_bridge::make_accessor_fn;

#[derive(Clone, Trace, Finalize, JsData)]
pub(crate) struct FetchHeadersData {
    #[unsafe_ignore_trace]
    pub(crate) headers: Vec<(String, String)>,
}

/// Internal byte payload attached to a `Blob`-compatible JS object returned by `Response.blob()`.
#[derive(Clone, Trace, Finalize, JsData)]
pub(crate) struct ResponseBlobData {
    #[unsafe_ignore_trace]
    pub(crate) bytes: Vec<u8>,
    #[unsafe_ignore_trace]
    pub(crate) content_type: String,
}

#[derive(Clone, Trace, Finalize, JsData)]
struct FetchResponseData {
    #[unsafe_ignore_trace]
    status: u16,
    #[unsafe_ignore_trace]
    url: String,
    #[unsafe_ignore_trace]
    headers: Vec<(String, String)>,
    #[unsafe_ignore_trace]
    body_bytes: Vec<u8>,
    #[unsafe_ignore_trace]
    body_used: Cell<bool>,
}

pub(crate) fn reject_type_error(msg: &str, ctx: &mut Context) -> JsValue {
    JsPromise::reject(JsNativeError::typ().with_message(msg.to_owned()), ctx).into()
}

pub(crate) fn build_fetch_response_object(resp: JsFetchResponse, ctx: &mut Context) -> JsObject {
    let mut hdr_init = ObjectInitializer::with_native_data(
        FetchHeadersData {
            headers: resp.headers.clone(),
        },
        ctx,
    );
    hdr_init
        .function(
            NativeFunction::from_fn_ptr(fetch_headers_get),
            js_string!("get"),
            1,
        )
        .function(
            NativeFunction::from_fn_ptr(fetch_headers_has),
            js_string!("has"),
            1,
        );
    let headers_obj = hdr_init.build();
    let ok = (200..300).contains(&resp.status);
    let attrs = Attribute::READONLY | Attribute::ENUMERABLE;
    let body_used_getter = make_accessor_fn(ctx, "get bodyUsed", 0, fetch_response_body_used);
    let mut init = ObjectInitializer::with_native_data(
        FetchResponseData {
            status: resp.status,
            url: resp.url.clone(),
            headers: resp.headers,
            body_bytes: resp.body_bytes,
            body_used: Cell::new(false),
        },
        ctx,
    );
    init.property(js_string!("ok"), JsValue::from(ok), attrs)
        .property(
            js_string!("status"),
            JsValue::from(i32::from(resp.status)),
            attrs,
        )
        .property(js_string!("url"), JsString::from(resp.url), attrs)
        .property(js_string!("headers"), headers_obj, attrs)
        .accessor(
            js_string!("bodyUsed"),
            Some(body_used_getter),
            None,
            Attribute::CONFIGURABLE | Attribute::ENUMERABLE,
        );
    type RespFn = fn(&JsValue, &[JsValue], &mut Context) -> JsResult<JsValue>;
    for (name, func) in [
        ("text", resp_text as RespFn),
        ("json", resp_json),
        ("arrayBuffer", resp_array_buffer),
        ("blob", resp_blob),
        ("bytes", resp_bytes),
        ("clone", resp_clone),
    ] {
        init.function(NativeFunction::from_fn_ptr(func), JsString::from(name), 0);
    }
    init.build()
}

fn with_fetch_headers<R>(
    this: &JsValue,
    args: &[JsValue],
    ctx: &mut Context,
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
        .to_string(ctx)?
        .to_std_string_escaped();
    Ok(f(&data.headers, &name))
}

fn fetch_headers_get(this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    with_fetch_headers(this, args, ctx, |headers, name| {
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

fn fetch_headers_has(this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    with_fetch_headers(this, args, ctx, |headers, name| {
        JsValue::from(headers.iter().any(|(k, _)| k.eq_ignore_ascii_case(name)))
    })
}

fn with_response_data<R>(
    this: &JsValue,
    f: impl FnOnce(&FetchResponseData) -> JsResult<R>,
) -> JsResult<R> {
    let obj = this
        .as_object()
        .ok_or_else(|| JsNativeError::typ().with_message("invalid Response receiver"))?;
    let data = obj
        .downcast_ref::<FetchResponseData>()
        .ok_or_else(|| JsNativeError::typ().with_message("invalid Response receiver"))?;
    f(&data)
}

fn with_consumed_body(
    this: &JsValue,
    ctx: &mut Context,
    f: impl FnOnce(Vec<u8>, &mut Context) -> JsResult<JsValue>,
) -> JsResult<JsValue> {
    let consumed = with_response_data(this, |data| {
        if data.body_used.get() {
            return Ok(None);
        }
        data.body_used.set(true);
        Ok(Some(data.body_bytes.clone()))
    })?;
    match consumed {
        Some(bytes) => f(bytes, ctx),
        None => Ok(reject_type_error("body stream already read", ctx)),
    }
}

fn fetch_response_body_used(this: &JsValue, _: &[JsValue], _: &mut Context) -> JsResult<JsValue> {
    with_response_data(this, |data| Ok(JsValue::from(data.body_used.get())))
}

fn resp_text(this: &JsValue, _: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    with_consumed_body(this, ctx, |bytes, ctx| {
        let text = String::from_utf8_lossy(&bytes);
        Ok(JsPromise::resolve(JsString::from(text.as_ref()), ctx).into())
    })
}

fn resp_json(this: &JsValue, _: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    with_consumed_body(this, ctx, |bytes, ctx| {
        let text = String::from_utf8_lossy(&bytes);
        match serde_json::from_str::<serde_json::Value>(&text) {
            Ok(parsed) => Ok(JsPromise::resolve(JsValue::from_json(&parsed, ctx)?, ctx).into()),
            Err(err) => Ok(JsPromise::reject(
                JsNativeError::syntax()
                    .with_message(format!("Invalid JSON in fetch response: {err}")),
                ctx,
            )
            .into()),
        }
    })
}

fn resp_array_buffer(this: &JsValue, _: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    with_consumed_body(this, ctx, |bytes, ctx| {
        let block = AlignedVec::from_iter(0, bytes.iter().copied());
        let buf = JsArrayBuffer::from_byte_block(block, ctx)?;
        Ok(JsPromise::resolve(JsValue::from(buf), ctx).into())
    })
}

fn resp_blob(this: &JsValue, _: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let content_type = with_response_data(this, |data| {
        Ok(data
            .headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case("content-type"))
            .map(|(_, v)| v.trim().to_ascii_lowercase())
            .unwrap_or_default())
    })?;
    with_consumed_body(this, ctx, |bytes, ctx| {
        let blob = build_blob_object(bytes, content_type, ctx);
        Ok(JsPromise::resolve(JsValue::from(blob), ctx).into())
    })
}

fn build_blob_object(bytes: Vec<u8>, content_type: String, ctx: &mut Context) -> JsObject {
    let size = bytes.len() as f64;
    let attrs = Attribute::READONLY | Attribute::ENUMERABLE;
    let mut init = ObjectInitializer::with_native_data(
        ResponseBlobData {
            bytes,
            content_type: content_type.clone(),
        },
        ctx,
    );
    init.property(js_string!("size"), JsValue::from(size), attrs)
        .property(js_string!("type"), JsString::from(content_type), attrs)
        .function(
            NativeFunction::from_fn_ptr(blob_text),
            js_string!("text"),
            0,
        )
        .function(
            NativeFunction::from_fn_ptr(blob_array_buffer),
            js_string!("arrayBuffer"),
            0,
        )
        .function(
            NativeFunction::from_fn_ptr(blob_bytes),
            js_string!("bytes"),
            0,
        )
        .function(
            NativeFunction::from_fn_ptr(blob_slice),
            js_string!("slice"),
            0,
        );
    init.build()
}

fn with_blob_data<R>(
    this: &JsValue,
    f: impl FnOnce(&ResponseBlobData) -> JsResult<R>,
) -> JsResult<R> {
    let obj = this
        .as_object()
        .ok_or_else(|| JsNativeError::typ().with_message("invalid Blob receiver"))?;
    let data = obj
        .downcast_ref::<ResponseBlobData>()
        .ok_or_else(|| JsNativeError::typ().with_message("invalid Blob receiver"))?;
    f(&data)
}

fn blob_text(this: &JsValue, _: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let bytes = with_blob_data(this, |d| Ok(d.bytes.clone()))?;
    let text = String::from_utf8_lossy(&bytes);
    Ok(JsPromise::resolve(JsString::from(text.as_ref()), ctx).into())
}

fn blob_array_buffer(this: &JsValue, _: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let bytes = with_blob_data(this, |d| Ok(d.bytes.clone()))?;
    let block = AlignedVec::from_iter(0, bytes.iter().copied());
    let buf = JsArrayBuffer::from_byte_block(block, ctx)?;
    Ok(JsPromise::resolve(JsValue::from(buf), ctx).into())
}

fn blob_bytes(this: &JsValue, _: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let bytes = with_blob_data(this, |d| Ok(d.bytes.clone()))?;
    let arr = JsUint8Array::from_iter(bytes, ctx)?;
    Ok(JsPromise::resolve(JsValue::from(arr), ctx).into())
}

fn blob_slice(this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let (bytes, orig_type) =
        with_blob_data(this, |d| Ok((d.bytes.clone(), d.content_type.clone())))?;
    let len = bytes.len() as i64;
    let resolve_idx = |v: &JsValue, default: i64, ctx: &mut Context| -> JsResult<usize> {
        if v.is_undefined() {
            return Ok(default.clamp(0, len) as usize);
        }
        let n = v.to_number(ctx)? as i64;
        let idx = if n < 0 { len + n } else { n };
        Ok(idx.clamp(0, len) as usize)
    };
    let start = resolve_idx(args.get_or_undefined(0), 0, ctx)?;
    let end = resolve_idx(args.get_or_undefined(1), len, ctx)?;
    let sliced = if start < end {
        bytes[start..end].to_vec()
    } else {
        Vec::new()
    };
    let ct = match args.get(2).filter(|v| !v.is_undefined()) {
        Some(v) => v
            .to_string(ctx)?
            .to_std_string_escaped()
            .to_ascii_lowercase(),
        None => orig_type,
    };
    Ok(build_blob_object(sliced, ct, ctx).into())
}

fn resp_bytes(this: &JsValue, _: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    with_consumed_body(this, ctx, |bytes, ctx| {
        let arr = JsUint8Array::from_iter(bytes, ctx)?;
        Ok(JsPromise::resolve(JsValue::from(arr), ctx).into())
    })
}

fn resp_clone(this: &JsValue, _: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let cloned = with_response_data(this, |data| {
        if data.body_used.get() {
            return Err(JsNativeError::typ()
                .with_message("Response body is already used")
                .into());
        }
        Ok(JsFetchResponse {
            status: data.status,
            url: data.url.clone(),
            headers: data.headers.clone(),
            body_bytes: data.body_bytes.clone(),
            timed_out: false,
        })
    })?;
    Ok(build_fetch_response_object(cloned, ctx).into())
}
