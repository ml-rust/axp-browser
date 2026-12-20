//! `URL` and `URLSearchParams` Web API bindings for `boa_engine`.

use std::cell::RefCell;
use std::rc::Rc;

use boa_engine::object::ObjectInitializer;
use boa_engine::object::builtins::JsArray;
use boa_engine::property::Attribute;
use boa_engine::{
    Context, Finalize, JsArgs, JsData, JsNativeError, JsObject, JsResult, JsString, JsValue,
    NativeFunction, Trace, js_string,
};
use url::{Url, form_urlencoded};

use crate::js::dom_bridge::check_string_limit;
use crate::js::media_mse::{url_create_object_url, url_revoke_object_url};

use super::helpers::{
    MAX_COLLECTION_ENTRIES, collect_pairs_from_object, make_fn, max_str_bytes, read_str_arg,
    register_ctor,
};

#[derive(Clone, Trace, Finalize, JsData)]
struct UrlData {
    #[unsafe_ignore_trace]
    url: Rc<RefCell<Url>>,
}

#[derive(Clone, Trace, Finalize, JsData)]
struct SearchParamsData {
    #[unsafe_ignore_trace]
    entries: Rc<RefCell<Vec<(String, String)>>>,
    #[unsafe_ignore_trace]
    parent_url: Option<Rc<RefCell<Url>>>,
}

pub(super) fn install_url_apis(context: &mut Context, window_obj: &JsObject) -> JsResult<()> {
    register_ctor(context, window_obj, "URL", 1, url_ctor)?;
    if let Some(url_ctor_obj) = window_obj.get(js_string!("URL"), context)?.as_object() {
        let create_fn = make_fn(context, "createObjectURL", 1, url_create_object_url);
        let revoke_fn = make_fn(context, "revokeObjectURL", 1, url_revoke_object_url);
        url_ctor_obj.set(js_string!("createObjectURL"), create_fn, false, context)?;
        url_ctor_obj.set(js_string!("revokeObjectURL"), revoke_fn, false, context)?;
    }
    register_ctor(
        context,
        window_obj,
        "URLSearchParams",
        0,
        search_params_ctor,
    )?;
    Ok(())
}

fn url_ctor(_this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let input = read_str_arg(args, 0, "URL", context)?;
    let parsed = if let Some(base_val) = args.get(1).filter(|v| !v.is_undefined()) {
        let base_str = base_val.to_string(context)?.to_std_string_escaped();
        check_string_limit(&base_str, max_str_bytes(context)?, "URL base")?;
        let base = Url::parse(&base_str)
            .map_err(|_| JsNativeError::typ().with_message("Invalid base URL"))?;
        base.join(&input)
            .map_err(|_| JsNativeError::typ().with_message("Invalid URL"))?
    } else {
        Url::parse(&input).map_err(|_| JsNativeError::typ().with_message("Invalid URL"))?
    };
    Ok(build_url_object(Rc::new(RefCell::new(parsed)), context).into())
}

fn build_url_object(url: Rc<RefCell<Url>>, context: &mut Context) -> JsObject {
    let attrs = Attribute::CONFIGURABLE | Attribute::ENUMERABLE;
    let href_g = make_fn(context, "get href", 0, url_get_href);
    let href_s = make_fn(context, "set href", 1, url_set_href);
    let origin_g = make_fn(context, "get origin", 0, url_get_origin);
    let proto_g = make_fn(context, "get protocol", 0, url_get_protocol);
    let host_g = make_fn(context, "get host", 0, url_get_host);
    let hostname_g = make_fn(context, "get hostname", 0, url_get_hostname);
    let port_g = make_fn(context, "get port", 0, url_get_port);
    let path_g = make_fn(context, "get pathname", 0, url_get_pathname);
    let path_s = make_fn(context, "set pathname", 1, url_set_pathname);
    let search_g = make_fn(context, "get search", 0, url_get_search);
    let search_s = make_fn(context, "set search", 1, url_set_search);
    let hash_g = make_fn(context, "get hash", 0, url_get_hash);
    let hash_s = make_fn(context, "set hash", 1, url_set_hash);
    let params_g = make_fn(context, "get searchParams", 0, url_get_search_params);

    ObjectInitializer::with_native_data(UrlData { url }, context)
        .accessor(js_string!("href"), Some(href_g), Some(href_s), attrs)
        .accessor(js_string!("origin"), Some(origin_g), None, attrs)
        .accessor(js_string!("protocol"), Some(proto_g), None, attrs)
        .accessor(js_string!("host"), Some(host_g), None, attrs)
        .accessor(js_string!("hostname"), Some(hostname_g), None, attrs)
        .accessor(js_string!("port"), Some(port_g), None, attrs)
        .accessor(js_string!("pathname"), Some(path_g), Some(path_s), attrs)
        .accessor(js_string!("search"), Some(search_g), Some(search_s), attrs)
        .accessor(js_string!("hash"), Some(hash_g), Some(hash_s), attrs)
        .accessor(js_string!("searchParams"), Some(params_g), None, attrs)
        .function(
            NativeFunction::from_fn_ptr(url_get_href),
            js_string!("toString"),
            0,
        )
        .function(
            NativeFunction::from_fn_ptr(url_get_href),
            js_string!("toJSON"),
            0,
        )
        .build()
}

fn with_url<R>(this: &JsValue, f: impl FnOnce(&Url) -> R) -> JsResult<R> {
    let obj = this
        .as_object()
        .ok_or_else(|| JsNativeError::typ().with_message("invalid URL receiver"))?;
    let data = obj
        .downcast_ref::<UrlData>()
        .ok_or_else(|| JsNativeError::typ().with_message("invalid URL receiver"))?;
    let guard = data
        .url
        .try_borrow()
        .map_err(|_| JsNativeError::error().with_message("URL re-entrancy error"))?;
    Ok(f(&guard))
}

fn with_url_mut<R>(this: &JsValue, f: impl FnOnce(&mut Url) -> JsResult<R>) -> JsResult<R> {
    let obj = this
        .as_object()
        .ok_or_else(|| JsNativeError::typ().with_message("invalid URL receiver"))?;
    let data = obj
        .downcast_ref::<UrlData>()
        .ok_or_else(|| JsNativeError::typ().with_message("invalid URL receiver"))?;
    let mut guard = data
        .url
        .try_borrow_mut()
        .map_err(|_| JsNativeError::error().with_message("URL re-entrancy error"))?;
    f(&mut guard)
}

fn url_get_href(this: &JsValue, _args: &[JsValue], _ctx: &mut Context) -> JsResult<JsValue> {
    Ok(JsString::from(with_url(this, |u| u.as_str().to_owned())?).into())
}

fn url_set_href(this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let next = read_str_arg(args, 0, "URL.href", ctx)?;
    let parsed = Url::parse(&next).map_err(|_| JsNativeError::typ().with_message("Invalid URL"))?;
    with_url_mut(this, |u| {
        *u = parsed;
        Ok(())
    })?;
    Ok(JsValue::undefined())
}

fn url_get_origin(this: &JsValue, _args: &[JsValue], _ctx: &mut Context) -> JsResult<JsValue> {
    Ok(JsString::from(with_url(this, |u| u.origin().ascii_serialization())?).into())
}

fn url_get_protocol(this: &JsValue, _args: &[JsValue], _ctx: &mut Context) -> JsResult<JsValue> {
    Ok(JsString::from(with_url(this, |u| format!("{}:", u.scheme()))?).into())
}

fn url_get_host(this: &JsValue, _args: &[JsValue], _ctx: &mut Context) -> JsResult<JsValue> {
    let host = with_url(this, |u| match (u.host_str(), u.port()) {
        (Some(h), Some(p)) => format!("{h}:{p}"),
        (Some(h), None) => h.to_owned(),
        (None, _) => String::new(),
    })?;
    Ok(JsString::from(host).into())
}

fn url_get_hostname(this: &JsValue, _args: &[JsValue], _ctx: &mut Context) -> JsResult<JsValue> {
    Ok(JsString::from(with_url(this, |u| u.host_str().unwrap_or("").to_owned())?).into())
}

fn url_get_port(this: &JsValue, _args: &[JsValue], _ctx: &mut Context) -> JsResult<JsValue> {
    Ok(JsString::from(with_url(this, |u| {
        u.port().map(|p| p.to_string()).unwrap_or_default()
    })?)
    .into())
}

fn url_get_pathname(this: &JsValue, _args: &[JsValue], _ctx: &mut Context) -> JsResult<JsValue> {
    Ok(JsString::from(with_url(this, |u| u.path().to_owned())?).into())
}

fn url_set_pathname(this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let path = read_str_arg(args, 0, "URL.pathname", ctx)?;
    with_url_mut(this, |u| {
        u.set_path(&path);
        Ok(())
    })?;
    Ok(JsValue::undefined())
}

fn url_get_search(this: &JsValue, _args: &[JsValue], _ctx: &mut Context) -> JsResult<JsValue> {
    let s = with_url(this, |u| match u.query() {
        Some(q) if !q.is_empty() => format!("?{q}"),
        _ => String::new(),
    })?;
    Ok(JsString::from(s).into())
}

fn url_set_search(this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let raw = read_str_arg(args, 0, "URL.search", ctx)?;
    let trimmed = raw.strip_prefix('?').unwrap_or(&raw);
    with_url_mut(this, |u| {
        u.set_query((!trimmed.is_empty()).then_some(trimmed));
        Ok(())
    })?;
    Ok(JsValue::undefined())
}

fn url_get_hash(this: &JsValue, _args: &[JsValue], _ctx: &mut Context) -> JsResult<JsValue> {
    let h = with_url(this, |u| match u.fragment() {
        Some(f) if !f.is_empty() => format!("#{f}"),
        _ => String::new(),
    })?;
    Ok(JsString::from(h).into())
}

fn url_set_hash(this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let raw = read_str_arg(args, 0, "URL.hash", ctx)?;
    let trimmed = raw.strip_prefix('#').unwrap_or(&raw);
    with_url_mut(this, |u| {
        u.set_fragment((!trimmed.is_empty()).then_some(trimmed));
        Ok(())
    })?;
    Ok(JsValue::undefined())
}

fn url_get_search_params(
    this: &JsValue,
    _args: &[JsValue],
    ctx: &mut Context,
) -> JsResult<JsValue> {
    let obj = this
        .as_object()
        .ok_or_else(|| JsNativeError::typ().with_message("invalid URL receiver"))?;
    let url_rc = obj
        .downcast_ref::<UrlData>()
        .ok_or_else(|| JsNativeError::typ().with_message("invalid URL receiver"))?
        .url
        .clone();
    let entries = {
        let guard = url_rc
            .try_borrow()
            .map_err(|_| JsNativeError::error().with_message("URL re-entrancy error"))?;
        guard
            .query_pairs()
            .take(MAX_COLLECTION_ENTRIES)
            .map(|(k, v)| (k.into_owned(), v.into_owned()))
            .collect::<Vec<_>>()
    };
    Ok(build_search_params_object(entries, Some(url_rc), ctx).into())
}

fn search_params_ctor(_this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let mut entries = Vec::new();
    let max_bytes = max_str_bytes(ctx)?;
    if let Some(init) = args.first().filter(|v| !v.is_undefined() && !v.is_null()) {
        if let Some(obj) = init.as_object() {
            if let Some(existing) = obj.downcast_ref::<SearchParamsData>() {
                let guard = existing.entries.try_borrow().map_err(|_| {
                    JsNativeError::error().with_message("URLSearchParams re-entrancy error")
                })?;
                entries.clone_from(&guard);
            } else {
                collect_pairs_from_object(&obj, &mut entries, max_bytes, ctx)?;
            }
        } else {
            let raw = init.to_string(ctx)?.to_std_string_escaped();
            check_string_limit(&raw, max_bytes, "URLSearchParams")?;
            let stripped = raw.strip_prefix('?').unwrap_or(&raw);
            for (k, v) in form_urlencoded::parse(stripped.as_bytes()).take(MAX_COLLECTION_ENTRIES) {
                entries.push((k.into_owned(), v.into_owned()));
            }
        }
    }
    Ok(build_search_params_object(entries, None, ctx).into())
}

fn build_search_params_object(
    entries: Vec<(String, String)>,
    parent_url: Option<Rc<RefCell<Url>>>,
    ctx: &mut Context,
) -> JsObject {
    let size_getter = make_fn(ctx, "get size", 0, sp_size);
    ObjectInitializer::with_native_data(
        SearchParamsData {
            entries: Rc::new(RefCell::new(entries)),
            parent_url,
        },
        ctx,
    )
    .function(
        NativeFunction::from_fn_ptr(sp_append),
        js_string!("append"),
        2,
    )
    .function(
        NativeFunction::from_fn_ptr(sp_delete),
        js_string!("delete"),
        1,
    )
    .function(NativeFunction::from_fn_ptr(sp_get), js_string!("get"), 1)
    .function(
        NativeFunction::from_fn_ptr(sp_get_all),
        js_string!("getAll"),
        1,
    )
    .function(NativeFunction::from_fn_ptr(sp_has), js_string!("has"), 1)
    .function(NativeFunction::from_fn_ptr(sp_set), js_string!("set"), 2)
    .function(NativeFunction::from_fn_ptr(sp_sort), js_string!("sort"), 0)
    .function(
        NativeFunction::from_fn_ptr(sp_to_string),
        js_string!("toString"),
        0,
    )
    .function(
        NativeFunction::from_fn_ptr(sp_for_each),
        js_string!("forEach"),
        1,
    )
    .function(
        NativeFunction::from_fn_ptr(sp_entries),
        js_string!("entries"),
        0,
    )
    .function(
        NativeFunction::from_fn_ptr(sp_entries),
        boa_engine::JsSymbol::iterator(),
        0,
    )
    .function(NativeFunction::from_fn_ptr(sp_keys), js_string!("keys"), 0)
    .function(
        NativeFunction::from_fn_ptr(sp_values),
        js_string!("values"),
        0,
    )
    .accessor(
        js_string!("size"),
        Some(size_getter),
        None,
        Attribute::CONFIGURABLE | Attribute::ENUMERABLE,
    )
    .build()
}

fn sync_parent_url(data: &SearchParamsData, entries: &[(String, String)]) {
    if let Some(parent) = &data.parent_url
        && let Ok(mut u) = parent.try_borrow_mut()
    {
        if entries.is_empty() {
            u.set_query(None);
        } else {
            let encoded = serialize_search_params(entries);
            u.set_query(Some(&encoded));
        }
    }
}

fn serialize_search_params(entries: &[(String, String)]) -> String {
    let mut ser = form_urlencoded::Serializer::new(String::new());
    for (k, v) in entries {
        ser.append_pair(k, v);
    }
    ser.finish()
}

fn with_sp<R>(
    this: &JsValue,
    mutate: bool,
    f: impl FnOnce(&mut Vec<(String, String)>) -> JsResult<R>,
) -> JsResult<R> {
    let obj = this
        .as_object()
        .ok_or_else(|| JsNativeError::typ().with_message("invalid URLSearchParams receiver"))?;
    let data = obj
        .downcast_ref::<SearchParamsData>()
        .ok_or_else(|| JsNativeError::typ().with_message("invalid URLSearchParams receiver"))?;
    let mut entries = data
        .entries
        .try_borrow_mut()
        .map_err(|_| JsNativeError::error().with_message("URLSearchParams re-entrancy error"))?;
    let res = f(&mut entries)?;
    if mutate {
        sync_parent_url(&data, &entries);
    }
    Ok(res)
}

fn sp_append(this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let k = read_str_arg(args, 0, "param name", ctx)?;
    let v = read_str_arg(args, 1, "param value", ctx)?;
    with_sp(this, true, |entries| {
        if entries.len() >= MAX_COLLECTION_ENTRIES {
            return Err(JsNativeError::range()
                .with_message("URLSearchParams entry limit exceeded")
                .into());
        }
        entries.push((k, v));
        Ok(())
    })?;
    Ok(JsValue::undefined())
}

fn sp_delete(this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let k = read_str_arg(args, 0, "param name", ctx)?;
    with_sp(this, true, |entries| {
        entries.retain(|(ek, _)| ek != &k);
        Ok(())
    })?;
    Ok(JsValue::undefined())
}

fn sp_get(this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let k = read_str_arg(args, 0, "param name", ctx)?;
    let found = with_sp(this, false, |entries| {
        Ok(entries
            .iter()
            .find(|(ek, _)| ek == &k)
            .map(|(_, v)| v.clone()))
    })?;
    Ok(found.map_or_else(JsValue::null, |v| JsString::from(v).into()))
}

fn sp_get_all(this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let k = read_str_arg(args, 0, "param name", ctx)?;
    let vals = with_sp(this, false, |entries| {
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

fn sp_has(this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let k = read_str_arg(args, 0, "param name", ctx)?;
    let found = with_sp(this, false, |entries| {
        Ok(entries.iter().any(|(ek, _)| ek == &k))
    })?;
    Ok(JsValue::from(found))
}

fn sp_set(this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let k = read_str_arg(args, 0, "param name", ctx)?;
    let v = read_str_arg(args, 1, "param value", ctx)?;
    with_sp(this, true, |entries| {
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
                .with_message("URLSearchParams entry limit exceeded")
                .into());
        }
        entries.push((k, v));
        Ok(())
    })?;
    Ok(JsValue::undefined())
}

fn sp_sort(this: &JsValue, _args: &[JsValue], _ctx: &mut Context) -> JsResult<JsValue> {
    with_sp(this, true, |entries| {
        entries.sort_by(|a, b| a.0.cmp(&b.0));
        Ok(())
    })?;
    Ok(JsValue::undefined())
}

fn sp_to_string(this: &JsValue, _args: &[JsValue], _ctx: &mut Context) -> JsResult<JsValue> {
    let out = with_sp(this, false, |entries| Ok(serialize_search_params(entries)))?;
    Ok(JsString::from(out).into())
}

fn sp_size(this: &JsValue, _args: &[JsValue], _ctx: &mut Context) -> JsResult<JsValue> {
    let len = with_sp(this, false, |entries| Ok(entries.len()))?;
    Ok(JsValue::from(len as f64))
}

fn sp_for_each(this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let cb = args
        .get_or_undefined(0)
        .as_object()
        .filter(|o| o.is_callable())
        .ok_or_else(|| JsNativeError::typ().with_message("forEach requires a callable"))?;
    let snapshot = with_sp(this, false, |entries| Ok(entries.clone()))?;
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

#[derive(Clone, Copy)]
enum SpIterKind {
    Entries,
    Keys,
    Values,
}

#[derive(Trace, Finalize, JsData)]
struct SpIterState {
    #[unsafe_ignore_trace]
    items: Vec<(String, String)>,
    #[unsafe_ignore_trace]
    index: std::cell::Cell<usize>,
    #[unsafe_ignore_trace]
    kind: SpIterKind,
}

fn build_sp_iterator(this: &JsValue, kind: SpIterKind, ctx: &mut Context) -> JsResult<JsValue> {
    let snapshot = with_sp(this, false, |entries| Ok(entries.clone()))?;
    let state = SpIterState {
        items: snapshot,
        index: std::cell::Cell::new(0),
        kind,
    };
    let iter_symbol = boa_engine::JsSymbol::iterator();
    let obj = ObjectInitializer::with_native_data(state, ctx)
        .function(
            NativeFunction::from_fn_ptr(sp_iter_next),
            js_string!("next"),
            0,
        )
        .function(NativeFunction::from_fn_ptr(sp_iter_self), iter_symbol, 0)
        .build();
    Ok(obj.into())
}

fn sp_iter_self(this: &JsValue, _args: &[JsValue], _ctx: &mut Context) -> JsResult<JsValue> {
    Ok(this.clone())
}

fn sp_iter_next(this: &JsValue, _args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let obj = this
        .as_object()
        .ok_or_else(|| JsNativeError::typ().with_message("invalid iterator receiver"))?;
    let state = obj
        .downcast_ref::<SpIterState>()
        .ok_or_else(|| JsNativeError::typ().with_message("invalid iterator receiver"))?;
    let idx = state.index.get();
    let result_attrs = Attribute::WRITABLE | Attribute::CONFIGURABLE | Attribute::ENUMERABLE;
    if idx >= state.items.len() {
        let done_obj = ObjectInitializer::new(ctx)
            .property(js_string!("value"), JsValue::undefined(), result_attrs)
            .property(js_string!("done"), true, result_attrs)
            .build();
        return Ok(done_obj.into());
    }
    state.index.set(idx + 1);
    let (ref k, ref v) = state.items[idx];
    let val: JsValue = match state.kind {
        SpIterKind::Entries => {
            let pair = JsArray::new(ctx);
            pair.push(JsString::from(k.as_str()), ctx)?;
            pair.push(JsString::from(v.as_str()), ctx)?;
            pair.into()
        }
        SpIterKind::Keys => JsString::from(k.as_str()).into(),
        SpIterKind::Values => JsString::from(v.as_str()).into(),
    };
    let next_obj = ObjectInitializer::new(ctx)
        .property(js_string!("value"), val, result_attrs)
        .property(js_string!("done"), false, result_attrs)
        .build();
    Ok(next_obj.into())
}

fn sp_entries(this: &JsValue, _args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    build_sp_iterator(this, SpIterKind::Entries, ctx)
}

fn sp_keys(this: &JsValue, _args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    build_sp_iterator(this, SpIterKind::Keys, ctx)
}

fn sp_values(this: &JsValue, _args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    build_sp_iterator(this, SpIterKind::Values, ctx)
}
