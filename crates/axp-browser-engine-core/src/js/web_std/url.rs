//! `URL` and `URLSearchParams` Web API bindings for `ecmar`.

use std::any::Any;
use std::cell::{Cell, RefCell};
use std::rc::Rc;

use ecmar::{EcmaResult, Handle, HostData, JsValue, Vm};
use url::{Url, form_urlencoded};

use crate::js::dom_bridge::check_string_limit;
use crate::js::ecmar_rt::{
    alloc_array, alloc_object, arg, define_accessor, define_method, get_this_data,
    install_host_data_object, js_bool, js_null, js_num, js_str, js_undef, range_error, set_prop,
    type_error,
};
use crate::js::media_mse::{url_create_object_url, url_revoke_object_url};

use super::helpers::{
    MAX_COLLECTION_ENTRIES, collect_pairs_from_object, is_callable, max_str_bytes, read_str_arg,
    register_ctor,
};

#[derive(Clone)]
struct UrlData {
    url: Rc<RefCell<Url>>,
}

impl HostData for UrlData {
    fn as_any(&self) -> &dyn Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }
}

#[derive(Clone)]
struct SearchParamsData {
    entries: Rc<RefCell<Vec<(String, String)>>>,
    parent_url: Option<Rc<RefCell<Url>>>,
}

impl HostData for SearchParamsData {
    fn as_any(&self) -> &dyn Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }
}

pub(super) fn install_url_apis(vm: &mut Vm, window: Handle) -> EcmaResult<()> {
    let (url_ctor_handle, _proto) = register_ctor(vm, window, "URL", Box::new(url_ctor))?;
    define_method(
        vm,
        url_ctor_handle,
        "createObjectURL",
        Box::new(url_create_object_url),
    )?;
    define_method(
        vm,
        url_ctor_handle,
        "revokeObjectURL",
        Box::new(url_revoke_object_url),
    )?;
    let _ = register_ctor(vm, window, "URLSearchParams", Box::new(search_params_ctor))?;
    Ok(())
}

fn url_ctor(vm: &mut Vm, _this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let input = read_str_arg(vm, args, 0, "URL")?;
    let base_arg = arg(args, 1);
    let parsed = if !base_arg.is_undefined() {
        let base_str = vm.format_value(base_arg);
        check_string_limit(&base_str, max_str_bytes(vm)?, "URL base")?;
        let base = Url::parse(&base_str).map_err(|_| type_error("Invalid base URL"))?;
        base.join(&input).map_err(|_| type_error("Invalid URL"))?
    } else {
        Url::parse(&input).map_err(|_| type_error("Invalid URL"))?
    };
    let obj = build_url_object(vm, Rc::new(RefCell::new(parsed)))?;
    Ok(JsValue::from_handle(obj))
}

fn build_url_object(vm: &mut Vm, url: Rc<RefCell<Url>>) -> EcmaResult<Handle> {
    let obj = install_host_data_object(vm, vm.object_proto(), UrlData { url })?;
    define_accessor(
        vm,
        obj,
        "href",
        Some(Box::new(url_get_href)),
        Some(Box::new(url_set_href)),
    )?;
    define_accessor(vm, obj, "origin", Some(Box::new(url_get_origin)), None)?;
    define_accessor(vm, obj, "protocol", Some(Box::new(url_get_protocol)), None)?;
    define_accessor(vm, obj, "host", Some(Box::new(url_get_host)), None)?;
    define_accessor(vm, obj, "hostname", Some(Box::new(url_get_hostname)), None)?;
    define_accessor(vm, obj, "port", Some(Box::new(url_get_port)), None)?;
    define_accessor(
        vm,
        obj,
        "pathname",
        Some(Box::new(url_get_pathname)),
        Some(Box::new(url_set_pathname)),
    )?;
    define_accessor(
        vm,
        obj,
        "search",
        Some(Box::new(url_get_search)),
        Some(Box::new(url_set_search)),
    )?;
    define_accessor(
        vm,
        obj,
        "hash",
        Some(Box::new(url_get_hash)),
        Some(Box::new(url_set_hash)),
    )?;
    define_accessor(
        vm,
        obj,
        "searchParams",
        Some(Box::new(url_get_search_params)),
        None,
    )?;
    define_method(vm, obj, "toString", Box::new(url_get_href))?;
    define_method(vm, obj, "toJSON", Box::new(url_get_href))?;
    Ok(obj)
}

fn with_url<R>(vm: &Vm, this: JsValue, f: impl FnOnce(&Url) -> R) -> EcmaResult<R> {
    let data =
        get_this_data::<UrlData>(vm, this).ok_or_else(|| type_error("invalid URL receiver"))?;
    let guard = data
        .url
        .try_borrow()
        .map_err(|_| type_error("URL re-entrancy error"))?;
    Ok(f(&guard))
}

fn with_url_mut<R>(
    vm: &Vm,
    this: JsValue,
    f: impl FnOnce(&mut Url) -> EcmaResult<R>,
) -> EcmaResult<R> {
    let data =
        get_this_data::<UrlData>(vm, this).ok_or_else(|| type_error("invalid URL receiver"))?;
    let mut guard = data
        .url
        .try_borrow_mut()
        .map_err(|_| type_error("URL re-entrancy error"))?;
    f(&mut guard)
}

fn url_get_href(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let s = with_url(vm, this, |u| u.as_str().to_owned())?;
    js_str(vm, &s)
}

fn url_set_href(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let next = read_str_arg(vm, args, 0, "URL.href")?;
    let parsed = Url::parse(&next).map_err(|_| type_error("Invalid URL"))?;
    with_url_mut(vm, this, |u| {
        *u = parsed;
        Ok(())
    })?;
    Ok(js_undef())
}

fn url_get_origin(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let s = with_url(vm, this, |u| u.origin().ascii_serialization())?;
    js_str(vm, &s)
}

fn url_get_protocol(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let s = with_url(vm, this, |u| format!("{}:", u.scheme()))?;
    js_str(vm, &s)
}

fn url_get_host(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let s = with_url(vm, this, |u| match (u.host_str(), u.port()) {
        (Some(h), Some(p)) => format!("{h}:{p}"),
        (Some(h), None) => h.to_owned(),
        (None, _) => String::new(),
    })?;
    js_str(vm, &s)
}

fn url_get_hostname(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let s = with_url(vm, this, |u| u.host_str().unwrap_or("").to_owned())?;
    js_str(vm, &s)
}

fn url_get_port(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let s = with_url(vm, this, |u| {
        u.port().map(|p| p.to_string()).unwrap_or_default()
    })?;
    js_str(vm, &s)
}

fn url_get_pathname(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let s = with_url(vm, this, |u| u.path().to_owned())?;
    js_str(vm, &s)
}

fn url_set_pathname(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let path = read_str_arg(vm, args, 0, "URL.pathname")?;
    with_url_mut(vm, this, |u| {
        u.set_path(&path);
        Ok(())
    })?;
    Ok(js_undef())
}

fn url_get_search(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let s = with_url(vm, this, |u| match u.query() {
        Some(q) if !q.is_empty() => format!("?{q}"),
        _ => String::new(),
    })?;
    js_str(vm, &s)
}

fn url_set_search(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let raw = read_str_arg(vm, args, 0, "URL.search")?;
    let trimmed = raw.strip_prefix('?').unwrap_or(&raw);
    with_url_mut(vm, this, |u| {
        u.set_query((!trimmed.is_empty()).then_some(trimmed));
        Ok(())
    })?;
    Ok(js_undef())
}

fn url_get_hash(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let s = with_url(vm, this, |u| match u.fragment() {
        Some(f) if !f.is_empty() => format!("#{f}"),
        _ => String::new(),
    })?;
    js_str(vm, &s)
}

fn url_set_hash(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let raw = read_str_arg(vm, args, 0, "URL.hash")?;
    let trimmed = raw.strip_prefix('#').unwrap_or(&raw);
    with_url_mut(vm, this, |u| {
        u.set_fragment((!trimmed.is_empty()).then_some(trimmed));
        Ok(())
    })?;
    Ok(js_undef())
}

fn url_get_search_params(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let url_rc = get_this_data::<UrlData>(vm, this)
        .ok_or_else(|| type_error("invalid URL receiver"))?
        .url
        .clone();
    let entries = url_rc
        .try_borrow()
        .map_err(|_| type_error("URL re-entrancy error"))?
        .query_pairs()
        .take(MAX_COLLECTION_ENTRIES)
        .map(|(k, v)| (k.into_owned(), v.into_owned()))
        .collect::<Vec<_>>();
    let obj = build_search_params_object(vm, entries, Some(url_rc))?;
    Ok(JsValue::from_handle(obj))
}

fn search_params_ctor(vm: &mut Vm, _this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let mut entries = Vec::new();
    let max_bytes = max_str_bytes(vm)?;
    let init = arg(args, 0);
    if !init.is_nullish() {
        if let Some(obj) = init.as_handle()
            && obj.kind() == ecmar::HeapKind::Object
        {
            if let Some(existing) = vm.host_data::<SearchParamsData>(obj) {
                let guard = existing
                    .entries
                    .try_borrow()
                    .map_err(|_| type_error("URLSearchParams re-entrancy error"))?;
                entries.clone_from(&guard);
            } else {
                collect_pairs_from_object(vm, obj, &mut entries, max_bytes)?;
            }
        } else {
            let raw = vm.format_value(init);
            check_string_limit(&raw, max_bytes, "URLSearchParams")?;
            let stripped = raw.strip_prefix('?').unwrap_or(&raw);
            for (k, v) in form_urlencoded::parse(stripped.as_bytes()).take(MAX_COLLECTION_ENTRIES) {
                entries.push((k.into_owned(), v.into_owned()));
            }
        }
    }
    let obj = build_search_params_object(vm, entries, None)?;
    Ok(JsValue::from_handle(obj))
}

fn build_search_params_object(
    vm: &mut Vm,
    entries: Vec<(String, String)>,
    parent_url: Option<Rc<RefCell<Url>>>,
) -> EcmaResult<Handle> {
    let obj = install_host_data_object(
        vm,
        vm.object_proto(),
        SearchParamsData {
            entries: Rc::new(RefCell::new(entries)),
            parent_url,
        },
    )?;
    define_method(vm, obj, "append", Box::new(sp_append))?;
    define_method(vm, obj, "delete", Box::new(sp_delete))?;
    define_method(vm, obj, "get", Box::new(sp_get))?;
    define_method(vm, obj, "getAll", Box::new(sp_get_all))?;
    define_method(vm, obj, "has", Box::new(sp_has))?;
    define_method(vm, obj, "set", Box::new(sp_set))?;
    define_method(vm, obj, "sort", Box::new(sp_sort))?;
    define_method(vm, obj, "toString", Box::new(sp_to_string))?;
    define_method(vm, obj, "forEach", Box::new(sp_for_each))?;
    define_method(vm, obj, "entries", Box::new(sp_entries))?;
    define_method(vm, obj, "keys", Box::new(sp_keys))?;
    define_method(vm, obj, "values", Box::new(sp_values))?;
    define_accessor(vm, obj, "size", Some(Box::new(sp_size)), None)?;
    Ok(obj)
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
    vm: &Vm,
    this: JsValue,
    mutate: bool,
    f: impl FnOnce(&mut Vec<(String, String)>) -> EcmaResult<R>,
) -> EcmaResult<R> {
    let data = get_this_data::<SearchParamsData>(vm, this)
        .ok_or_else(|| type_error("invalid URLSearchParams receiver"))?;
    let mut entries = data
        .entries
        .try_borrow_mut()
        .map_err(|_| type_error("URLSearchParams re-entrancy error"))?;
    let res = f(&mut entries)?;
    if mutate {
        sync_parent_url(data, &entries);
    }
    Ok(res)
}

fn sp_append(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let k = read_str_arg(vm, args, 0, "param name")?;
    let v = read_str_arg(vm, args, 1, "param value")?;
    with_sp(vm, this, true, |entries| {
        if entries.len() >= MAX_COLLECTION_ENTRIES {
            return Err(range_error("URLSearchParams entry limit exceeded"));
        }
        entries.push((k, v));
        Ok(())
    })?;
    Ok(js_undef())
}

fn sp_delete(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let k = read_str_arg(vm, args, 0, "param name")?;
    with_sp(vm, this, true, |entries| {
        entries.retain(|(ek, _)| ek != &k);
        Ok(())
    })?;
    Ok(js_undef())
}

fn sp_get(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let k = read_str_arg(vm, args, 0, "param name")?;
    let found = with_sp(vm, this, false, |entries| {
        Ok(entries
            .iter()
            .find(|(ek, _)| ek == &k)
            .map(|(_, v)| v.clone()))
    })?;
    match found {
        Some(v) => js_str(vm, &v),
        None => Ok(js_null()),
    }
}

fn sp_get_all(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let k = read_str_arg(vm, args, 0, "param name")?;
    let vals = with_sp(vm, this, false, |entries| {
        Ok(entries
            .iter()
            .filter(|(ek, _)| ek == &k)
            .map(|(_, v)| v.clone())
            .collect::<Vec<_>>())
    })?;
    let mut elems = Vec::with_capacity(vals.len());
    for v in vals {
        elems.push(js_str(vm, &v)?);
    }
    let arr = alloc_array(vm, elems)?;
    Ok(JsValue::from_handle(arr))
}

fn sp_has(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let k = read_str_arg(vm, args, 0, "param name")?;
    let found = with_sp(vm, this, false, |entries| {
        Ok(entries.iter().any(|(ek, _)| ek == &k))
    })?;
    Ok(js_bool(found))
}

fn sp_set(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let k = read_str_arg(vm, args, 0, "param name")?;
    let v = read_str_arg(vm, args, 1, "param value")?;
    with_sp(vm, this, true, |entries| {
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
            return Err(range_error("URLSearchParams entry limit exceeded"));
        }
        entries.push((k, v));
        Ok(())
    })?;
    Ok(js_undef())
}

fn sp_sort(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    with_sp(vm, this, true, |entries| {
        entries.sort_by(|a, b| a.0.cmp(&b.0));
        Ok(())
    })?;
    Ok(js_undef())
}

fn sp_to_string(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let out = with_sp(vm, this, false, |entries| {
        Ok(serialize_search_params(entries))
    })?;
    js_str(vm, &out)
}

fn sp_size(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let len = with_sp(vm, this, false, |entries| Ok(entries.len()))?;
    Ok(js_num(len as f64))
}

fn sp_for_each(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let cb = arg(args, 0);
    if !is_callable(vm, cb) {
        return Err(type_error("forEach requires a callable"));
    }
    let snapshot = with_sp(vm, this, false, |entries| Ok(entries.clone()))?;
    for (k, v) in snapshot {
        let v_js = js_str(vm, &v)?;
        let k_js = js_str(vm, &k)?;
        let _ = vm.call_value(cb, js_undef(), &[v_js, k_js, this])?;
    }
    Ok(js_undef())
}

#[derive(Clone, Copy)]
enum SpIterKind {
    Entries,
    Keys,
    Values,
}

struct SpIterState {
    items: Vec<(String, String)>,
    index: Cell<usize>,
    kind: SpIterKind,
}

impl HostData for SpIterState {
    fn as_any(&self) -> &dyn Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }
}

fn build_sp_iterator(vm: &mut Vm, this: JsValue, kind: SpIterKind) -> EcmaResult<JsValue> {
    let snapshot = with_sp(vm, this, false, |entries| Ok(entries.clone()))?;
    let state = SpIterState {
        items: snapshot,
        index: Cell::new(0),
        kind,
    };
    let obj = install_host_data_object(vm, vm.object_proto(), state)?;
    define_method(vm, obj, "next", Box::new(sp_iter_next))?;
    Ok(JsValue::from_handle(obj))
}

fn sp_iter_next(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let (done, kind, pair) = {
        let state = get_this_data::<SpIterState>(vm, this)
            .ok_or_else(|| type_error("invalid iterator receiver"))?;
        let idx = state.index.get();
        if idx >= state.items.len() {
            (true, state.kind, None)
        } else {
            state.index.set(idx + 1);
            (false, state.kind, Some(state.items[idx].clone()))
        }
    };
    let next_obj = alloc_object(vm)?;
    if done {
        set_prop(vm, next_obj, "value", js_undef())?;
        set_prop(vm, next_obj, "done", js_bool(true))?;
        return Ok(JsValue::from_handle(next_obj));
    }
    let Some((k, v)) = pair else {
        set_prop(vm, next_obj, "value", js_undef())?;
        set_prop(vm, next_obj, "done", js_bool(true))?;
        return Ok(JsValue::from_handle(next_obj));
    };
    let val = match kind {
        SpIterKind::Entries => {
            let k_js = js_str(vm, &k)?;
            let v_js = js_str(vm, &v)?;
            JsValue::from_handle(alloc_array(vm, vec![k_js, v_js])?)
        }
        SpIterKind::Keys => js_str(vm, &k)?,
        SpIterKind::Values => js_str(vm, &v)?,
    };
    set_prop(vm, next_obj, "value", val)?;
    set_prop(vm, next_obj, "done", js_bool(false))?;
    Ok(JsValue::from_handle(next_obj))
}

fn sp_entries(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    build_sp_iterator(vm, this, SpIterKind::Entries)
}

fn sp_keys(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    build_sp_iterator(vm, this, SpIterKind::Keys)
}

fn sp_values(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    build_sp_iterator(vm, this, SpIterKind::Values)
}
