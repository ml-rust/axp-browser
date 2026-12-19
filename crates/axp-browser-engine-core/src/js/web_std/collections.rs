//! `Headers` and `FormData` Web API bindings for `boa_engine`.

use std::cell::RefCell;
use std::rc::Rc;

use boa_engine::object::ObjectInitializer;
use boa_engine::object::builtins::JsArray;
use boa_engine::{
    Context, Finalize, JsArgs, JsData, JsNativeError, JsObject, JsResult, JsString, JsValue,
    NativeFunction, Trace, js_string,
};

use super::helpers::{
    MAX_COLLECTION_ENTRIES, collect_pairs_from_object, max_str_bytes, read_str_arg, register_ctor,
};

#[derive(Clone, Default, Trace, Finalize, JsData)]
struct HeadersData {
    #[unsafe_ignore_trace]
    entries: Rc<RefCell<Vec<(String, String)>>>,
}

#[derive(Clone, Default, Trace, Finalize, JsData)]
struct FormDataState {
    #[unsafe_ignore_trace]
    entries: Rc<RefCell<Vec<(String, String)>>>,
}

pub(super) fn install_collections(context: &mut Context, window_obj: &JsObject) -> JsResult<()> {
    register_ctor(context, window_obj, "Headers", 0, headers_ctor)?;
    register_ctor(context, window_obj, "FormData", 0, form_data_ctor)?;
    Ok(())
}

fn validate_header(name: &str, value: &str) -> JsResult<String> {
    let valid_name = !name.is_empty()
        && name.bytes().all(|b| {
            b.is_ascii_alphanumeric()
                || matches!(
                    b,
                    b'!' | b'#'
                        | b'$'
                        | b'%'
                        | b'&'
                        | b'\''
                        | b'*'
                        | b'+'
                        | b'-'
                        | b'.'
                        | b'^'
                        | b'_'
                        | b'`'
                        | b'|'
                        | b'~'
                )
        });
    if !valid_name {
        return Err(JsNativeError::typ()
            .with_message("Invalid header name")
            .into());
    }
    if value.bytes().any(|b| matches!(b, b'\r' | b'\n' | 0)) {
        return Err(JsNativeError::typ()
            .with_message("Invalid header value")
            .into());
    }
    Ok(name.to_ascii_lowercase())
}

fn headers_ctor(_this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let mut entries = Vec::new();
    let max_bytes = max_str_bytes(ctx)?;
    if let Some(init) = args.first().filter(|v| !v.is_undefined() && !v.is_null())
        && let Some(obj) = init.as_object()
    {
        if let Some(existing) = obj.downcast_ref::<HeadersData>() {
            let guard = existing
                .entries
                .try_borrow()
                .map_err(|_| JsNativeError::error().with_message("Headers re-entrancy error"))?;
            entries.clone_from(&guard);
        } else {
            let mut raw = Vec::new();
            collect_pairs_from_object(&obj, &mut raw, max_bytes, ctx)?;
            for (k, v) in raw {
                let norm = validate_header(&k, &v)?;
                entries.push((norm, v.trim().to_owned()));
            }
        }
    }
    Ok(ObjectInitializer::with_native_data(
        HeadersData {
            entries: Rc::new(RefCell::new(entries)),
        },
        ctx,
    )
    .function(
        NativeFunction::from_fn_ptr(hdr_append),
        js_string!("append"),
        2,
    )
    .function(NativeFunction::from_fn_ptr(hdr_set), js_string!("set"), 2)
    .function(NativeFunction::from_fn_ptr(hdr_get), js_string!("get"), 1)
    .function(NativeFunction::from_fn_ptr(hdr_has), js_string!("has"), 1)
    .function(
        NativeFunction::from_fn_ptr(hdr_delete),
        js_string!("delete"),
        1,
    )
    .function(
        NativeFunction::from_fn_ptr(hdr_for_each),
        js_string!("forEach"),
        1,
    )
    .build()
    .into())
}

fn with_headers<R>(
    this: &JsValue,
    f: impl FnOnce(&mut Vec<(String, String)>) -> JsResult<R>,
) -> JsResult<R> {
    let obj = this
        .as_object()
        .ok_or_else(|| JsNativeError::typ().with_message("invalid Headers receiver"))?;
    let data = obj
        .downcast_ref::<HeadersData>()
        .ok_or_else(|| JsNativeError::typ().with_message("invalid Headers receiver"))?;
    let mut entries = data
        .entries
        .try_borrow_mut()
        .map_err(|_| JsNativeError::error().with_message("Headers re-entrancy error"))?;
    f(&mut entries)
}

fn hdr_append(this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let name = read_str_arg(args, 0, "header name", ctx)?;
    let val = read_str_arg(args, 1, "header value", ctx)?;
    let norm = validate_header(&name, &val)?;
    with_headers(this, |entries| {
        if entries.len() >= MAX_COLLECTION_ENTRIES {
            return Err(JsNativeError::range()
                .with_message("Headers entry limit exceeded")
                .into());
        }
        entries.push((norm, val.trim().to_owned()));
        Ok(())
    })?;
    Ok(JsValue::undefined())
}

fn hdr_set(this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let name = read_str_arg(args, 0, "header name", ctx)?;
    let val = read_str_arg(args, 1, "header value", ctx)?;
    let norm = validate_header(&name, &val)?;
    with_headers(this, |entries| {
        entries.retain(|(k, _)| k != &norm);
        if entries.len() >= MAX_COLLECTION_ENTRIES {
            return Err(JsNativeError::range()
                .with_message("Headers entry limit exceeded")
                .into());
        }
        entries.push((norm, val.trim().to_owned()));
        Ok(())
    })?;
    Ok(JsValue::undefined())
}

fn hdr_get(this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let name = read_str_arg(args, 0, "header name", ctx)?;
    let norm = validate_header(&name, "")?;
    let combined = with_headers(this, |entries| {
        let vals: Vec<&str> = entries
            .iter()
            .filter(|(k, _)| k == &norm)
            .map(|(_, v)| v.as_str())
            .collect();
        Ok((!vals.is_empty()).then(|| vals.join(", ")))
    })?;
    Ok(combined.map_or_else(JsValue::null, |v| JsString::from(v).into()))
}

fn hdr_has(this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let name = read_str_arg(args, 0, "header name", ctx)?;
    let norm = validate_header(&name, "")?;
    let found = with_headers(this, |entries| Ok(entries.iter().any(|(k, _)| k == &norm)))?;
    Ok(JsValue::from(found))
}

fn hdr_delete(this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let name = read_str_arg(args, 0, "header name", ctx)?;
    let norm = validate_header(&name, "")?;
    with_headers(this, |entries| {
        entries.retain(|(k, _)| k != &norm);
        Ok(())
    })?;
    Ok(JsValue::undefined())
}

fn hdr_for_each(this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let cb = args
        .get_or_undefined(0)
        .as_object()
        .filter(|o| o.is_callable())
        .ok_or_else(|| JsNativeError::typ().with_message("forEach requires a callable"))?;
    let pairs = with_headers(this, |entries| {
        let mut keys: Vec<String> = entries.iter().map(|(k, _)| k.clone()).collect();
        keys.sort();
        keys.dedup();
        Ok(keys
            .into_iter()
            .map(|k| {
                let vals: Vec<&str> = entries
                    .iter()
                    .filter(|(ek, _)| ek == &k)
                    .map(|(_, v)| v.as_str())
                    .collect();
                (k, vals.join(", "))
            })
            .collect::<Vec<_>>())
    })?;
    for (k, v) in pairs {
        cb.call(
            &JsValue::undefined(),
            &[
                JsString::from(v).into(),
                JsString::from(k).into(),
                this.clone(),
            ],
            ctx,
        )?;
    }
    Ok(JsValue::undefined())
}

fn form_data_ctor(_this: &JsValue, _args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    Ok(
        ObjectInitializer::with_native_data(FormDataState::default(), ctx)
            .function(
                NativeFunction::from_fn_ptr(fd_append),
                js_string!("append"),
                2,
            )
            .function(NativeFunction::from_fn_ptr(fd_set), js_string!("set"), 2)
            .function(NativeFunction::from_fn_ptr(fd_get), js_string!("get"), 1)
            .function(
                NativeFunction::from_fn_ptr(fd_get_all),
                js_string!("getAll"),
                1,
            )
            .function(NativeFunction::from_fn_ptr(fd_has), js_string!("has"), 1)
            .function(
                NativeFunction::from_fn_ptr(fd_delete),
                js_string!("delete"),
                1,
            )
            .function(
                NativeFunction::from_fn_ptr(fd_for_each),
                js_string!("forEach"),
                1,
            )
            .build()
            .into(),
    )
}

fn with_form_data<R>(
    this: &JsValue,
    f: impl FnOnce(&mut Vec<(String, String)>) -> JsResult<R>,
) -> JsResult<R> {
    let obj = this
        .as_object()
        .ok_or_else(|| JsNativeError::typ().with_message("invalid FormData receiver"))?;
    let data = obj
        .downcast_ref::<FormDataState>()
        .ok_or_else(|| JsNativeError::typ().with_message("invalid FormData receiver"))?;
    let mut entries = data
        .entries
        .try_borrow_mut()
        .map_err(|_| JsNativeError::error().with_message("FormData re-entrancy error"))?;
    f(&mut entries)
}

fn fd_append(this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let k = read_str_arg(args, 0, "FormData name", ctx)?;
    let v = read_str_arg(args, 1, "FormData value", ctx)?;
    with_form_data(this, |entries| {
        if entries.len() >= MAX_COLLECTION_ENTRIES {
            return Err(JsNativeError::range()
                .with_message("FormData entry limit exceeded")
                .into());
        }
        entries.push((k, v));
        Ok(())
    })?;
    Ok(JsValue::undefined())
}

fn fd_set(this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let k = read_str_arg(args, 0, "FormData name", ctx)?;
    let v = read_str_arg(args, 1, "FormData value", ctx)?;
    with_form_data(this, |entries| {
        if let Some(pos) = entries.iter().position(|(ek, _)| ek == &k) {
            entries[pos].1 = v;
            let mut seen = false;
            entries.retain(|(ek, _)| {
                if ek != &k {
                    return true;
                }
                if !seen {
                    seen = true;
                    return true;
                }
                false
            });
            return Ok(());
        }
        if entries.len() >= MAX_COLLECTION_ENTRIES {
            return Err(JsNativeError::range()
                .with_message("FormData entry limit exceeded")
                .into());
        }
        entries.push((k, v));
        Ok(())
    })?;
    Ok(JsValue::undefined())
}

fn fd_get(this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let k = read_str_arg(args, 0, "FormData name", ctx)?;
    let found = with_form_data(this, |entries| {
        Ok(entries
            .iter()
            .find(|(ek, _)| ek == &k)
            .map(|(_, v)| v.clone()))
    })?;
    Ok(found.map_or_else(JsValue::null, |v| JsString::from(v).into()))
}

fn fd_get_all(this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let k = read_str_arg(args, 0, "FormData name", ctx)?;
    let vals = with_form_data(this, |entries| {
        Ok(entries
            .iter()
            .filter(|(ek, _)| ek == &k)
            .map(|(_, v)| v.clone())
            .collect::<Vec<_>>())
    })?;
    let arr = JsArray::new(ctx);
    for v in vals {
        arr.push(JsString::from(v), ctx)?;
    }
    Ok(arr.into())
}

fn fd_has(this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let k = read_str_arg(args, 0, "FormData name", ctx)?;
    let found = with_form_data(this, |entries| Ok(entries.iter().any(|(ek, _)| ek == &k)))?;
    Ok(JsValue::from(found))
}

fn fd_delete(this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let k = read_str_arg(args, 0, "FormData name", ctx)?;
    with_form_data(this, |entries| {
        entries.retain(|(ek, _)| ek != &k);
        Ok(())
    })?;
    Ok(JsValue::undefined())
}

fn fd_for_each(this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let cb = args
        .get_or_undefined(0)
        .as_object()
        .filter(|o| o.is_callable())
        .ok_or_else(|| JsNativeError::typ().with_message("forEach requires a callable"))?;
    let snapshot = with_form_data(this, |entries| Ok(entries.clone()))?;
    for (k, v) in snapshot {
        cb.call(
            &JsValue::undefined(),
            &[
                JsString::from(v).into(),
                JsString::from(k).into(),
                this.clone(),
            ],
            ctx,
        )?;
    }
    Ok(JsValue::undefined())
}
