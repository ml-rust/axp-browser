//! `FormData` parsing helpers for `Response.prototype.formData()`.

use ecmar::{EcmaResult, JsValue, Vm};

use crate::js::ecmar_rt::{js_str, make_type_error_obj};

fn extract_quoted_param(header_value: &str, key: &str) -> Option<String> {
    for param in header_value.split(';').skip(1) {
        let (pk, pv) = param.split_once('=')?;
        if pk.trim().eq_ignore_ascii_case(key) {
            let t = pv.trim();
            let u = t
                .strip_prefix('"')
                .and_then(|s| s.strip_suffix('"'))
                .unwrap_or(t);
            return (!u.is_empty()).then(|| u.to_owned());
        }
    }
    None
}

pub(super) fn build_form_data_value(
    vm: &mut Vm,
    content_type: &str,
    bytes: &[u8],
) -> EcmaResult<Result<JsValue, JsValue>> {
    let essence = content_type
        .split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    let entries = if essence == "application/x-www-form-urlencoded" {
        url::form_urlencoded::parse(bytes)
            .map(|(k, v)| (k.into_owned(), v.into_owned()))
            .collect::<Vec<_>>()
    } else if essence == "multipart/form-data" {
        let Some(boundary) = extract_quoted_param(content_type, "boundary") else {
            return Ok(Err(make_type_error_obj(
                vm,
                "Missing boundary in multipart/form-data",
            )?));
        };
        let Some(parsed) = parse_multipart_form_data(bytes, &boundary) else {
            return Ok(Err(make_type_error_obj(
                vm,
                "Invalid multipart/form-data body",
            )?));
        };
        parsed
    } else {
        return Ok(Err(make_type_error_obj(
            vm,
            "MIME type cannot be parsed as form data",
        )?));
    };
    let Some(ctor) = vm.get_global("FormData") else {
        return Ok(Err(make_type_error_obj(vm, "FormData global unavailable")?));
    };
    let fd = vm.call_value(ctor, JsValue::undefined(), &[])?;
    let append_fn = vm.get_property(fd, "append")?;
    for (k, v) in entries {
        let (kv, vv) = (js_str(vm, &k)?, js_str(vm, &v)?);
        let _ = vm.call_value(append_fn, fd, &[kv, vv])?;
    }
    Ok(Ok(fd))
}

fn parse_multipart_form_data(bytes: &[u8], boundary: &str) -> Option<Vec<(String, String)>> {
    let text = std::str::from_utf8(bytes).ok()?;
    let delim = format!("--{boundary}");
    let mut entries = Vec::new();
    let mut found_closing = false;
    for chunk in text.split(&delim).skip(1) {
        if chunk.starts_with("--") {
            found_closing = true;
            break;
        }
        let body = chunk
            .strip_prefix("\r\n")
            .or_else(|| chunk.strip_prefix('\n'))?;
        let (headers, raw_val) = body
            .split_once("\r\n\r\n")
            .or_else(|| body.split_once("\n\n"))?;
        let val = raw_val
            .strip_suffix("\r\n")
            .or_else(|| raw_val.strip_suffix('\n'))
            .unwrap_or(raw_val);
        let name = headers.lines().find_map(|line| {
            let (k, v) = line.split_once(':')?;
            k.trim()
                .eq_ignore_ascii_case("content-disposition")
                .then(|| extract_quoted_param(v, "name"))
                .flatten()
        })?;
        entries.push((name, val.to_owned()));
    }
    found_closing.then_some(entries)
}
