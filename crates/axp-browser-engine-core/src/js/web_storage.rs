//! Bounded Web Storage (`localStorage`, `sessionStorage`) and `storage` event bindings.

use std::any::Any;
use std::collections::HashMap;

use ecmar::heap::{HeapObject, JsProxy};
use ecmar::{EcmaResult, Handle, HostData, JsValue, PropertyAttributes, PropertyKind, Vm};

use crate::js::dom_bridge::{
    DomBridgeState, check_string_limit, dispatch_window_event_obj, with_bridge,
};
use crate::js::ecmar_rt::{
    alloc_array, alloc_object, arg, arg_f64, arg_str, define_readonly_prop,
    define_stateless_method, find_property_in_chain, get_this_data, install_host_data_object,
    js_bool, js_null, js_num, js_str, js_undef, pin_internal_gc_root, set_prop,
    throw_dom_exception, type_error,
};
use crate::js::web_apis::arg_str_cow;

const MAX_STORAGE_KEYS: usize = 256;
const MAX_STORAGE_VALUE_BYTES: usize = 65_536;

#[derive(Clone, PartialEq, Eq)]
enum StorageKind {
    Local,
    Session,
}

impl HostData for StorageKind {
    fn as_any(&self) -> &dyn Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }
}

/// Install bounded `Storage`, `localStorage`, and `sessionStorage` objects onto `window` and globalThis.
pub(crate) fn install_web_storage(vm: &mut Vm, window_obj: Handle) -> EcmaResult<()> {
    let (storage_ctor, storage_proto) =
        vm.create_constructor(Box::new(|_, _, _| Err(type_error("Illegal constructor"))))?;
    let method_attrs = PropertyAttributes::new(true, true, true);
    for (name, f) in [
        (
            "getItem",
            storage_get_item as fn(&mut Vm, JsValue, &[JsValue]) -> EcmaResult<JsValue>,
        ),
        ("setItem", storage_set_item),
        ("removeItem", storage_remove_item),
        ("clear", storage_clear),
        ("key", storage_key),
    ] {
        let fn_val = vm.alloc_stateless_method(f)?;
        vm.define_property(storage_proto, name, fn_val, method_attrs)?;
    }
    let len_getter = vm.alloc_stateless_method(storage_get_length)?;
    vm.define_accessor(
        storage_proto,
        "length",
        Some(len_getter),
        None,
        PropertyAttributes::new(false, true, true),
    )?;
    if let Some(tag_key) = crate::js::live_collections::collection_sym_to_string_tag_key(vm) {
        let tag = js_str(vm, "Storage")?;
        vm.define_property(
            storage_proto,
            &tag_key,
            tag,
            PropertyAttributes::new(false, false, true),
        )?;
    }
    pin_internal_gc_root(vm, storage_ctor);
    pin_internal_gc_root(vm, storage_proto);
    let storage_ctor_val = JsValue::from_handle(storage_ctor);
    set_prop(vm, window_obj, "Storage", storage_ctor_val)?;
    vm.set_global("Storage", storage_ctor_val);

    let handler = build_storage_handler(vm)?;
    pin_internal_gc_root(vm, handler);
    let local_obj = build_storage_object(vm, storage_proto, handler, StorageKind::Local)?;
    let session_obj = build_storage_object(vm, storage_proto, handler, StorageKind::Session)?;
    let local_val = JsValue::from_handle(local_obj);
    let session_val = JsValue::from_handle(session_obj);
    set_prop(vm, window_obj, "localStorage", local_val)?;
    set_prop(vm, window_obj, "sessionStorage", session_val)?;
    vm.set_global("localStorage", local_val);
    vm.set_global("sessionStorage", session_val);
    Ok(())
}

fn storage_is_symbol(val: JsValue) -> bool {
    val.as_handle()
        .is_some_and(|h| h.kind() == ecmar::HeapKind::Symbol)
}

fn storage_symbol_key(vm: &Vm, val: JsValue) -> Option<String> {
    let h = val.as_handle()?;
    let sym = vm.heap.symbol(h)?;
    Some(format!("\u{0001}__sym_{}", sym.id))
}

fn storage_has_in_chain(vm: &Vm, cur: Handle, key: &str) -> bool {
    find_property_in_chain(vm, cur, key).is_some()
}

fn storage_proxy_get(vm: &mut Vm, _this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let target = arg(args, 0);
    let key_val = arg(args, 1);
    let receiver = args.get(2).copied().unwrap_or(target);
    let Some(target_h) = target.as_handle() else {
        return Ok(js_undef());
    };
    if storage_is_symbol(key_val) {
        let Some(sym_key) = storage_symbol_key(vm, key_val) else {
            return Ok(js_undef());
        };
        return crate::js::ecmar_rt::get_property_with_receiver(vm, target_h, &sym_key, receiver);
    }
    let prop_cow = arg_str_cow(vm, args, 1);
    let prop = prop_cow.as_ref();
    if let Some((val, desc)) = find_property_in_chain(vm, target_h, prop) {
        match desc.kind {
            PropertyKind::Data => {
                if !val.is_undefined() {
                    return Ok(val);
                }
            }
            PropertyKind::Accessor {
                getter: Some(g), ..
            } => {
                drop(prop_cow);
                let res = vm.call_value(g, receiver, &[])?;
                if !res.is_undefined() {
                    return Ok(res);
                }
                let kind = read_storage_kind(vm, target)?;
                let key = arg_str_cow(vm, args, 1);
                let val = with_bridge(vm, |state| {
                    state
                        .storage_map_ref(kind == StorageKind::Local)
                        .and_then(|m| m.get(key.as_ref()))
                        .cloned()
                })?;
                drop(key);
                return match val {
                    Some(v) => js_str(vm, &v),
                    None => Ok(js_undef()),
                };
            }
            PropertyKind::Accessor { getter: None, .. } => {}
        }
    }
    let Some(is_local) = get_this_data::<StorageKind>(vm, target).map(|k| *k == StorageKind::Local)
    else {
        drop(prop_cow);
        return Err(type_error("invalid Storage receiver"));
    };
    let lookup = with_bridge(vm, |state| {
        if state.active_doc_is_opaque() {
            return Err(());
        }
        Ok(state
            .storage_map_ref(is_local)
            .and_then(|m| m.get(prop))
            .cloned())
    })?;
    drop(prop_cow);
    let val = lookup.map_err(|()| {
        throw_dom_exception(
            vm,
            "SecurityError",
            "Access to storage is denied for an opaque-origin document.",
        )
    })?;
    match val {
        Some(v) => js_str(vm, &v),
        None => Ok(js_undef()),
    }
}

fn storage_proxy_set(vm: &mut Vm, _this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let target = arg(args, 0);
    let key_val = arg(args, 1);
    let value = arg(args, 2);
    if storage_is_symbol(key_val) {
        let Some(sym_key) = storage_symbol_key(vm, key_val) else {
            return Ok(js_bool(false));
        };
        vm.set_property(target, &sym_key, value)?;
        return Ok(js_bool(true));
    }
    let Some(is_local) = get_this_data::<StorageKind>(vm, target).map(|k| *k == StorageKind::Local)
    else {
        return Err(type_error("invalid Storage receiver"));
    };
    let area = if is_local {
        vm.get_global("localStorage").unwrap_or(target)
    } else {
        target
    };
    storage_write_args(vm, area, is_local, args, 1, 2)?;
    Ok(js_bool(true))
}

fn storage_proxy_has(vm: &mut Vm, _this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let target = arg(args, 0);
    let key_val = arg(args, 1);
    let Some(target_h) = target.as_handle() else {
        return Ok(js_bool(false));
    };
    if storage_is_symbol(key_val) {
        let Some(sym_key) = storage_symbol_key(vm, key_val) else {
            return Ok(js_bool(false));
        };
        return Ok(js_bool(storage_has_in_chain(vm, target_h, &sym_key)));
    }
    let prop_cow = arg_str_cow(vm, args, 1);
    let prop = prop_cow.as_ref();
    if storage_has_in_chain(vm, target_h, prop) {
        return Ok(js_bool(true));
    }
    let Some(is_local) = get_this_data::<StorageKind>(vm, target).map(|k| *k == StorageKind::Local)
    else {
        drop(prop_cow);
        return Err(type_error("invalid Storage receiver"));
    };
    let lookup = with_bridge(vm, |state| {
        if state.active_doc_is_opaque() {
            return Err(());
        }
        Ok(state
            .storage_map_ref(is_local)
            .is_some_and(|m| m.contains_key(prop)))
    })?;
    drop(prop_cow);
    let exists = lookup.map_err(|()| {
        throw_dom_exception(
            vm,
            "SecurityError",
            "Access to storage is denied for an opaque-origin document.",
        )
    })?;
    Ok(js_bool(exists))
}

fn storage_proxy_delete(vm: &mut Vm, _this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let target = arg(args, 0);
    let key = arg_str(vm, args, 1);
    let kind = read_storage_kind(vm, target)?;
    let (removed, url) = with_bridge(vm, |state| {
        let url = current_document_url(state);
        let removed = storage_map_mut(state, &kind).remove(&key);
        (removed, url)
    })?;
    if let Some(old) = removed
        && kind == StorageKind::Local
    {
        let area = vm.get_global("localStorage").unwrap_or(target);
        dispatch_storage_event(vm, Some(&key), Some(&old), None, &url, area)?;
    }
    Ok(js_bool(true))
}

fn storage_proxy_own_keys(vm: &mut Vm, _this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let target = arg(args, 0);
    let kind = read_storage_kind(vm, target)?;
    let keys = with_bridge(vm, |state| {
        storage_map_mut(state, &kind)
            .keys()
            .cloned()
            .collect::<Vec<_>>()
    })?;
    let mut vals = Vec::with_capacity(keys.len());
    for k in keys {
        vals.push(js_str(vm, &k)?);
    }
    Ok(JsValue::from_handle(alloc_array(vm, vals)?))
}

fn storage_proxy_get_own_prop_desc(
    vm: &mut Vm,
    _this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    let target = arg(args, 0);
    let prop = arg_str(vm, args, 1);
    let kind = read_storage_kind(vm, target)?;
    let val = with_bridge(vm, |state| {
        storage_map_mut(state, &kind).get(&prop).cloned()
    })?;
    let Some(v) = val else {
        return Ok(js_undef());
    };
    let desc = alloc_object(vm)?;
    let js_v = js_str(vm, &v)?;
    set_prop(vm, desc, "value", js_v)?;
    set_prop(vm, desc, "writable", js_bool(true))?;
    set_prop(vm, desc, "enumerable", js_bool(true))?;
    set_prop(vm, desc, "configurable", js_bool(true))?;
    Ok(JsValue::from_handle(desc))
}

fn build_storage_handler(vm: &mut Vm) -> EcmaResult<Handle> {
    let handler = alloc_object(vm)?;
    define_stateless_method(vm, handler, "get", storage_proxy_get)?;
    define_stateless_method(vm, handler, "set", storage_proxy_set)?;
    define_stateless_method(vm, handler, "has", storage_proxy_has)?;
    define_stateless_method(vm, handler, "deleteProperty", storage_proxy_delete)?;
    define_stateless_method(vm, handler, "ownKeys", storage_proxy_own_keys)?;
    define_stateless_method(
        vm,
        handler,
        "getOwnPropertyDescriptor",
        storage_proxy_get_own_prop_desc,
    )?;
    Ok(handler)
}

fn build_storage_object(
    vm: &mut Vm,
    proto: Handle,
    handler: Handle,
    kind: StorageKind,
) -> EcmaResult<Handle> {
    let target = install_host_data_object(vm, Some(proto), kind)?;
    vm.heap.alloc(HeapObject::Proxy(JsProxy {
        target: JsValue::from_handle(target),
        handler: JsValue::from_handle(handler),
        revoked: false,
        callable: false,
        private_bag: None,
    }))
}

fn storage_write_args(
    vm: &mut Vm,
    storage_area: JsValue,
    is_local: bool,
    args: &[JsValue],
    key_idx: usize,
    val_idx: usize,
) -> EcmaResult<()> {
    let key_cow = arg_str_cow(vm, args, key_idx);
    let val_cow = arg_str_cow(vm, args, val_idx);
    let key = key_cow.as_ref();
    let val = val_cow.as_ref();
    check_string_limit(key, MAX_STORAGE_VALUE_BYTES, "storage key")?;
    check_string_limit(val, MAX_STORAGE_VALUE_BYTES, "storage value")?;
    let outcome = with_bridge(vm, |state| {
        if state.active_doc_is_opaque() {
            return Err(());
        }
        Ok(state.with_storage_map_mut(is_local, |map| {
            if let Some(existing) = map.get(key) {
                if existing == val {
                    return Some((false, None));
                }
                let old = Some(existing.clone());
                map.insert(key.to_owned(), val.to_owned());
                return Some((true, old));
            }
            if map.len() >= MAX_STORAGE_KEYS {
                return None;
            }
            map.insert(key.to_owned(), val.to_owned());
            Some((true, None))
        }))
    })?;
    let outcome = match outcome {
        Ok(o) => o,
        Err(()) => {
            drop(val_cow);
            drop(key_cow);
            return Err(throw_dom_exception(
                vm,
                "SecurityError",
                "Access to storage is denied for an opaque-origin document.",
            ));
        }
    };
    let Some((changed, old)) = outcome else {
        drop(val_cow);
        drop(key_cow);
        return Err(throw_dom_exception(
            vm,
            "QuotaExceededError",
            "storage key limit exceeded",
        ));
    };
    if changed && is_local {
        let key_owned = key_cow.into_owned();
        let val_owned = val_cow.into_owned();
        let url = with_bridge(vm, |state| current_document_url(state))?;
        dispatch_storage_event(
            vm,
            Some(&key_owned),
            old.as_deref(),
            Some(&val_owned),
            &url,
            storage_area,
        )?;
    }
    Ok(())
}

fn read_storage_kind(vm: &mut Vm, this: JsValue) -> EcmaResult<StorageKind> {
    if with_bridge(vm, |state| state.active_doc_is_opaque())? {
        return Err(throw_dom_exception(
            vm,
            "SecurityError",
            "Access to storage is denied for an opaque-origin document.",
        ));
    }
    get_this_data::<StorageKind>(vm, this)
        .cloned()
        .ok_or_else(|| type_error("invalid Storage receiver"))
}

fn storage_map_mut<'a>(
    state: &'a mut DomBridgeState,
    kind: &StorageKind,
) -> &'a mut HashMap<String, String> {
    let origin = state.active_document_origin();
    match kind {
        StorageKind::Local => state.local_storage_by_origin.entry(origin).or_default(),
        StorageKind::Session => state.session_storage_by_origin.entry(origin).or_default(),
    }
}

fn storage_get_item(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let Some(is_local) = get_this_data::<StorageKind>(vm, this).map(|k| *k == StorageKind::Local)
    else {
        return Err(type_error("invalid Storage receiver"));
    };
    let key_cow = arg_str_cow(vm, args, 0);
    let lookup = with_bridge(vm, |state| {
        if state.active_doc_is_opaque() {
            return Err(());
        }
        Ok(state
            .storage_map_ref(is_local)
            .and_then(|m| m.get(key_cow.as_ref()))
            .cloned())
    })?;
    drop(key_cow);
    let val = lookup.map_err(|()| {
        throw_dom_exception(
            vm,
            "SecurityError",
            "Access to storage is denied for an opaque-origin document.",
        )
    })?;
    match val {
        Some(v) => js_str(vm, &v),
        None => Ok(js_null()),
    }
}

fn current_document_url(state: &DomBridgeState) -> String {
    state
        .document_base_url_for(state.active_doc)
        .unwrap_or_default()
        .to_owned()
}

fn dispatch_storage_event(
    vm: &mut Vm,
    key: Option<&str>,
    old_value: Option<&str>,
    new_value: Option<&str>,
    url: &str,
    storage_area: JsValue,
) -> EcmaResult<()> {
    let event_obj = alloc_object(vm)?;
    let ev_type = js_str(vm, "storage")?;
    let key_js = match key {
        Some(k) => js_str(vm, k)?,
        None => js_null(),
    };
    let old_js = match old_value {
        Some(v) => js_str(vm, v)?,
        None => js_null(),
    };
    let new_js = match new_value {
        Some(v) => js_str(vm, v)?,
        None => js_null(),
    };
    let url_js = js_str(vm, url)?;
    define_readonly_prop(vm, event_obj, "type", ev_type)?;
    define_readonly_prop(vm, event_obj, "key", key_js)?;
    define_readonly_prop(vm, event_obj, "oldValue", old_js)?;
    define_readonly_prop(vm, event_obj, "newValue", new_js)?;
    define_readonly_prop(vm, event_obj, "url", url_js)?;
    define_readonly_prop(vm, event_obj, "storageArea", storage_area)?;
    dispatch_window_event_obj(vm, "storage", JsValue::from_handle(event_obj))
}

fn storage_set_item(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let Some(is_local) = get_this_data::<StorageKind>(vm, this).map(|k| *k == StorageKind::Local)
    else {
        return Err(type_error("invalid Storage receiver"));
    };
    storage_write_args(vm, this, is_local, args, 0, 1)?;
    Ok(js_undef())
}

fn storage_remove_item(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let kind = read_storage_kind(vm, this)?;
    let key = arg_str(vm, args, 0);
    let (removed, url) = with_bridge(vm, |state| {
        let url = current_document_url(state);
        let removed = storage_map_mut(state, &kind).remove(&key);
        (removed, url)
    })?;
    if let Some(old) = removed
        && kind == StorageKind::Local
    {
        dispatch_storage_event(vm, Some(&key), Some(&old), None, &url, this)?;
    }
    Ok(js_undef())
}

fn storage_clear(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let kind = read_storage_kind(vm, this)?;
    let (was_non_empty, url) = with_bridge(vm, |state| {
        let url = current_document_url(state);
        let map = storage_map_mut(state, &kind);
        let non_empty = !map.is_empty();
        map.clear();
        (non_empty, url)
    })?;
    if was_non_empty && kind == StorageKind::Local {
        dispatch_storage_event(vm, None, None, None, &url, this)?;
    }
    Ok(js_undef())
}

fn storage_key(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let kind = read_storage_kind(vm, this)?;
    let raw = arg_f64(vm, args, 0).unwrap_or(f64::NAN);
    if !raw.is_finite() || raw < 0.0 {
        return Ok(js_null());
    }
    let idx = raw as usize;
    let found = with_bridge(vm, |state| {
        let mut keys: Vec<&str> = storage_map_mut(state, &kind)
            .keys()
            .map(String::as_str)
            .collect();
        keys.sort_unstable();
        keys.get(idx).map(|k| (*k).to_owned())
    })?;
    match found {
        Some(k) => js_str(vm, &k),
        None => Ok(js_null()),
    }
}

fn storage_get_length(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let Some(is_local) = get_this_data::<StorageKind>(vm, this).map(|k| *k == StorageKind::Local)
    else {
        return Err(type_error("invalid Storage receiver"));
    };
    let lookup = with_bridge(vm, |state| {
        if state.active_doc_is_opaque() {
            return Err(());
        }
        Ok(state.storage_map_ref(is_local).map_or(0, HashMap::len))
    })?;
    let len = lookup.map_err(|()| {
        throw_dom_exception(
            vm,
            "SecurityError",
            "Access to storage is denied for an opaque-origin document.",
        )
    })?;
    Ok(js_num(len as f64))
}

#[cfg(test)]
mod tests {

    use crate::dom::parse_html_chunked;
    use crate::js::{JsLimits, eval_script_on_dom_with_fetch};

    #[test]
    fn storage_event_exposes_local_storage_as_storage_area() {
        let html = r#"<!doctype html><html><body><div id="out">init</div></body></html>"#;
        let mut dom = parse_html_chunked(html);
        let script = r#"
            var checks = [];
            window.addEventListener('storage', function(e) {
                checks.push(
                    String(e.storageArea === localStorage) + ':' +
                    String(e.storageArea === window.localStorage) + ':' +
                    String(e.key) + ':' +
                    String(e.storageArea.getItem('k'))
                );
            });
            localStorage.setItem('k', 'v1');
            localStorage.removeItem('k');
            localStorage.setItem('k', 'v2');
            localStorage.clear();
            document.getElementById('out').textContent = checks.join('|');
        "#;
        let (_outcome, err) = eval_script_on_dom_with_fetch(
            &mut dom,
            script,
            Some("https://example.test/"),
            JsLimits::default(),
            &crate::js::FetchCacheMap::default(),
            None,
        );
        assert!(err.is_none(), "unexpected script error: {err:?}");
        let slot = dom
            .iter_slots()
            .find(|s| s.attr("id") == Some("out"))
            .expect("out slot")
            .slot_index;
        assert_eq!(
            dom.text_content(slot),
            "true:true:k:v1|true:true:k:null|true:true:k:v2|true:true:null:null"
        );
    }
}
