use std::any::Any;
use std::cell::Cell;
use std::rc::Rc;

use ecmar::{EcmaResult, Handle, HostData, JsValue, Vm};

use crate::js::ecmar_rt::{
    arg, arg_str, define_accessor, define_method, define_readonly_prop, get_prop, get_this_data,
    install_host_data_object, js_bool, js_null, js_str, make_rejected_promise,
    make_resolved_promise, type_error,
};
use crate::js::fetch_response::{
    FetchHeadersData, alloc_array_buffer, alloc_uint8_array, attach_fetch_headers_iterators,
    json_value_to_js, reject_type_error,
};
use crate::js::streams::make_byte_readable_stream;

use super::install::extract_bytes_from_val;

#[derive(Clone)]
struct RequestData {
    url: String,
    method: String,
    headers: Vec<(String, String)>,
    body_bytes: Vec<u8>,
    mode: String,
    credentials: String,
    cache: String,
    redirect: String,
    body_used: Rc<Cell<bool>>,
}

impl HostData for RequestData {
    fn as_any(&self) -> &dyn Any {
        self
    }
    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }
}

/// Extract raw body bytes if `obj` is a native `Request` instance.
pub(crate) fn extract_request_body_bytes(vm: &Vm, obj: Handle) -> Option<Vec<u8>> {
    vm.host_data::<RequestData>(obj)
        .map(|d| d.body_bytes.clone())
}

fn opt_str_prop(vm: &mut Vm, init: Option<Handle>, key: &str, fallback: &str) -> String {
    init.and_then(|o| get_prop(vm, o, key).ok())
        .filter(|v| !v.is_undefined())
        .map_or_else(|| fallback.to_owned(), |v| vm.format_value(v))
}

fn parse_request_headers(
    vm: &mut Vm,
    init: Option<Handle>,
    base: Option<&RequestData>,
) -> Vec<(String, String)> {
    let mut headers = base.map_or_else(Vec::new, |r| r.headers.clone());
    let Some(hdr_h) = init
        .and_then(|o| get_prop(vm, o, "headers").ok())
        .and_then(|v| v.as_handle())
    else {
        return headers;
    };
    if let Some(existing) = vm.host_data::<FetchHeadersData>(hdr_h) {
        return existing.headers.clone();
    }
    if let Some(existing) = crate::js::web_std::extract_headers_entries(vm, hdr_h) {
        return existing;
    }
    let keys: Vec<String> = match vm.heap.obj(hdr_h) {
        Some(o) => vm
            .shapes
            .keys(o.shape())
            .iter()
            .filter(|k| !k.is_private())
            .map(|k| vm.shapes.key_name(*k).into_owned())
            .collect(),
        None => Vec::new(),
    };
    for k in keys {
        if let Ok(v) = get_prop(vm, hdr_h, &k) {
            headers.push((k, vm.format_value(v)));
        }
    }
    headers
}

pub(super) fn request_ctor(vm: &mut Vm, _this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let input = arg(args, 0);
    let init = arg(args, 1).as_handle();
    let base = input
        .as_handle()
        .and_then(|h| vm.host_data::<RequestData>(h))
        .cloned();
    let method = opt_str_prop(
        vm,
        init,
        "method",
        base.as_ref().map_or("GET", |r| r.method.as_str()),
    )
    .to_ascii_uppercase();
    let headers = parse_request_headers(vm, init, base.as_ref());
    let body_bytes = if let Some(bv) = init
        .and_then(|o| get_prop(vm, o, "body").ok())
        .filter(|v| !v.is_nullish())
    {
        if method == "GET" || method == "HEAD" {
            return Err(type_error("Request with GET/HEAD method cannot have body"));
        }
        extract_bytes_from_val(vm, bv).unwrap_or_else(|| vm.format_value(bv).into_bytes())
    } else {
        base.as_ref()
            .map_or_else(Vec::new, |r| r.body_bytes.clone())
    };
    let url = if let Some(r) = base.as_ref() {
        r.url.clone()
    } else if let Some(h) = input.as_handle() {
        if let Some(s) = vm.heap.get_string(h) {
            s.into_owned()
        } else if let Ok(url_val) = get_prop(vm, h, "url")
            && let Some(url_h) = url_val.as_handle()
            && let Some(url_s) = vm.heap.get_string(url_h)
        {
            url_s.into_owned()
        } else if let Ok(href_val) = get_prop(vm, h, "href")
            && let Some(href_h) = href_val.as_handle()
            && let Some(href_s) = vm.heap.get_string(href_h)
        {
            href_s.into_owned()
        } else if let Ok(to_str) = get_prop(vm, h, "toString")
            && crate::js::web_std::is_callable(vm, to_str)
        {
            let res = vm.call_value(to_str, input, &[])?;
            vm.format_value(res)
        } else {
            vm.format_value(input)
        }
    } else {
        vm.format_value(input)
    };
    let signal = init
        .and_then(|o| get_prop(vm, o, "signal").ok())
        .filter(|v| !v.is_undefined())
        .or_else(|| {
            input
                .as_handle()
                .and_then(|h| get_prop(vm, h, "signal").ok())
                .filter(|v| !v.is_undefined())
        });
    let data = RequestData {
        url,
        method,
        headers,
        body_bytes,
        mode: opt_str_prop(
            vm,
            init,
            "mode",
            base.as_ref().map_or("cors", |r| r.mode.as_str()),
        ),
        credentials: opt_str_prop(
            vm,
            init,
            "credentials",
            base.as_ref()
                .map_or("same-origin", |r| r.credentials.as_str()),
        ),
        cache: opt_str_prop(
            vm,
            init,
            "cache",
            base.as_ref().map_or("default", |r| r.cache.as_str()),
        ),
        redirect: opt_str_prop(
            vm,
            init,
            "redirect",
            base.as_ref().map_or("follow", |r| r.redirect.as_str()),
        ),
        body_used: Rc::new(Cell::new(false)),
    };
    let obj = build_request_object(vm, data)?;
    if let Some(sig) = signal {
        define_readonly_prop(vm, obj, "signal", sig)?;
    }
    Ok(JsValue::from_handle(obj))
}

fn build_request_object(vm: &mut Vm, data: RequestData) -> EcmaResult<Handle> {
    let hdrs = install_host_data_object(
        vm,
        vm.object_proto(),
        FetchHeadersData {
            headers: data.headers.clone(),
        },
    )?;
    define_method(
        vm,
        hdrs,
        "get",
        Box::new(|vm, this, args| {
            let name = arg_str(vm, args, 0);
            let d = get_this_data::<FetchHeadersData>(vm, this)
                .ok_or_else(|| type_error("invalid Headers"))?;
            match d
                .headers
                .iter()
                .find(|(k, _)| k.eq_ignore_ascii_case(&name))
                .map(|(_, v)| v.clone())
            {
                Some(v) => js_str(vm, &v),
                None => Ok(js_null()),
            }
        }),
    )?;
    define_method(
        vm,
        hdrs,
        "has",
        Box::new(|vm, this, args| {
            let name = arg_str(vm, args, 0);
            let d = get_this_data::<FetchHeadersData>(vm, this)
                .ok_or_else(|| type_error("invalid Headers"))?;
            Ok(js_bool(
                d.headers.iter().any(|(k, _)| k.eq_ignore_ascii_case(&name)),
            ))
        }),
    )?;
    attach_fetch_headers_iterators(vm, hdrs)?;
    let body_val = if data.body_bytes.is_empty() {
        js_null()
    } else {
        JsValue::from_handle(make_byte_readable_stream(vm, data.body_bytes.clone())?)
    };
    let (u, m, mo, cr, ca, re) = (
        js_str(vm, &data.url)?,
        js_str(vm, &data.method)?,
        js_str(vm, &data.mode)?,
        js_str(vm, &data.credentials)?,
        js_str(vm, &data.cache)?,
        js_str(vm, &data.redirect)?,
    );
    let obj = install_host_data_object(vm, vm.object_proto(), data)?;
    for (k, v) in [
        ("url", u),
        ("method", m),
        ("headers", JsValue::from_handle(hdrs)),
        ("body", body_val),
        ("mode", mo),
        ("credentials", cr),
        ("cache", ca),
        ("redirect", re),
    ] {
        define_readonly_prop(vm, obj, k, v)?;
    }
    define_accessor(
        vm,
        obj,
        "bodyUsed",
        Some(Box::new(|vm, this, _| {
            Ok(js_bool(
                get_this_data::<RequestData>(vm, this)
                    .ok_or_else(|| type_error("invalid Request"))?
                    .body_used
                    .get(),
            ))
        })),
        None,
    )?;
    define_method(
        vm,
        obj,
        "clone",
        Box::new(|vm, this, _| {
            let mut c = get_this_data::<RequestData>(vm, this)
                .ok_or_else(|| type_error("invalid Request"))?
                .clone();
            if c.body_used.get() {
                return Err(type_error("Request body is already used"));
            }
            c.body_used = Rc::new(Cell::new(false));
            Ok(JsValue::from_handle(build_request_object(vm, c)?))
        }),
    )?;
    define_method(vm, obj, "text", Box::new(req_text))?;
    define_method(vm, obj, "json", Box::new(req_json))?;
    define_method(vm, obj, "arrayBuffer", Box::new(req_array_buffer))?;
    define_method(vm, obj, "bytes", Box::new(req_bytes))?;
    Ok(obj)
}

fn consume_req_body(vm: &Vm, this: JsValue) -> EcmaResult<Option<Vec<u8>>> {
    let d = get_this_data::<RequestData>(vm, this).ok_or_else(|| type_error("invalid Request"))?;
    if d.body_used.get() {
        return Ok(None);
    }
    d.body_used.set(true);
    Ok(Some(d.body_bytes.clone()))
}

fn req_text(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let Some(bytes) = consume_req_body(vm, this)? else {
        return reject_type_error("body stream already read", vm);
    };
    let v = js_str(vm, &String::from_utf8_lossy(&bytes))?;
    make_resolved_promise(vm, v)
}

fn req_json(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let Some(bytes) = consume_req_body(vm, this)? else {
        return reject_type_error("body stream already read", vm);
    };
    match serde_json::from_slice::<serde_json::Value>(&bytes) {
        Ok(val) => {
            let js = json_value_to_js(vm, &val)?;
            make_resolved_promise(vm, js)
        }
        Err(e) => {
            let r = js_str(vm, &format!("SyntaxError: {e}"))?;
            make_rejected_promise(vm, r)
        }
    }
}

fn req_array_buffer(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let Some(bytes) = consume_req_body(vm, this)? else {
        return reject_type_error("body stream already read", vm);
    };
    let ab = alloc_array_buffer(vm, bytes)?;
    make_resolved_promise(vm, JsValue::from_handle(ab))
}

fn req_bytes(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let Some(bytes) = consume_req_body(vm, this)? else {
        return reject_type_error("body stream already read", vm);
    };
    let ta = alloc_uint8_array(vm, bytes)?;
    make_resolved_promise(vm, JsValue::from_handle(ta))
}
