//! Response formatting helpers for `XMLHttpRequest`.

use std::collections::BTreeMap;

use ecmar::{EcmaResult, JsValue, Vm};

use crate::js::ecmar_rt::{js_null, js_str};
use crate::js::fetch_response::{alloc_array_buffer, json_value_to_js};

pub(crate) fn compute_xhr_response_value(
    vm: &mut Vm,
    response_type: &str,
    body: &str,
    body_bytes: &[u8],
) -> EcmaResult<JsValue> {
    match response_type {
        "json" => match serde_json::from_str::<serde_json::Value>(body) {
            Ok(parsed) => json_value_to_js(vm, &parsed),
            Err(_) => Ok(js_null()),
        },
        "arraybuffer" => {
            let buf = alloc_array_buffer(vm, body_bytes.to_vec())?;
            Ok(JsValue::from_handle(buf))
        }
        _ => js_str(vm, body),
    }
}

pub(crate) fn format_response_header(
    vm: &mut Vm,
    ready_state: u8,
    override_mime: Option<&str>,
    response_headers: &[(String, String)],
    name: &str,
) -> EcmaResult<JsValue> {
    if ready_state < 2 {
        return Ok(js_null());
    }
    if name.eq_ignore_ascii_case("content-type")
        && let Some(mime) = override_mime
    {
        return js_str(vm, mime);
    }
    let vals: Vec<&str> = response_headers
        .iter()
        .filter(|(k, _)| k.eq_ignore_ascii_case(name))
        .map(|(_, v)| v.trim())
        .collect();
    if vals.is_empty() {
        Ok(js_null())
    } else {
        js_str(vm, &vals.join(", "))
    }
}

pub(crate) fn format_all_response_headers(
    vm: &mut Vm,
    ready_state: u8,
    override_mime: Option<&str>,
    response_headers: &[(String, String)],
) -> EcmaResult<JsValue> {
    if ready_state < 2 {
        return js_str(vm, "");
    }
    let mut grouped: BTreeMap<String, Vec<&str>> = BTreeMap::new();
    for (k, v) in response_headers {
        grouped
            .entry(k.to_ascii_lowercase())
            .or_default()
            .push(v.trim());
    }
    if let Some(mime) = override_mime {
        grouped.insert("content-type".to_owned(), vec![mime.trim()]);
    }
    if grouped.is_empty() {
        return js_str(vm, "");
    }
    let mut out = String::new();
    for (k, vals) in grouped {
        out.push_str(&k);
        out.push_str(": ");
        out.push_str(&vals.join(", "));
        out.push_str("\r\n");
    }
    js_str(vm, &out)
}

pub(crate) fn http_status_text(status: u16) -> &'static str {
    match status {
        200 => "OK",
        201 => "Created",
        202 => "Accepted",
        204 => "No Content",
        206 => "Partial Content",
        301 => "Moved Permanently",
        302 => "Found",
        304 => "Not Modified",
        307 => "Temporary Redirect",
        308 => "Permanent Redirect",
        400 => "Bad Request",
        401 => "Unauthorized",
        403 => "Forbidden",
        404 => "Not Found",
        405 => "Method Not Allowed",
        408 => "Request Timeout",
        409 => "Conflict",
        410 => "Gone",
        413 => "Payload Too Large",
        415 => "Unsupported Media Type",
        422 => "Unprocessable Entity",
        429 => "Too Many Requests",
        500 => "Internal Server Error",
        501 => "Not Implemented",
        502 => "Bad Gateway",
        503 => "Service Unavailable",
        504 => "Gateway Timeout",
        _ => "",
    }
}
