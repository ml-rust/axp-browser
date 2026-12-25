//! Bounded Web Storage (`localStorage`, `sessionStorage`) and `storage` event bindings.

use std::any::Any;
use std::collections::HashMap;

use ecmar::{EcmaResult, Handle, HostData, JsValue, Vm};

use crate::js::dom_bridge::{
    DomBridgeState, check_string_limit, dispatch_window_event_obj, with_bridge,
};
use crate::js::ecmar_rt::{
    alloc_object, arg_f64, arg_str, define_accessor, define_method, define_readonly_prop,
    get_this_data, install_host_data_object, js_null, js_num, js_str, js_undef, set_prop,
    throw_dom_exception, type_error,
};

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

/// Install bounded `localStorage` and `sessionStorage` objects onto `window` and globalThis.
pub(crate) fn install_web_storage(vm: &mut Vm, window_obj: Handle) -> EcmaResult<()> {
    let local_obj = build_storage_object(vm, StorageKind::Local)?;
    let session_obj = build_storage_object(vm, StorageKind::Session)?;
    let local_val = JsValue::from_handle(local_obj);
    let session_val = JsValue::from_handle(session_obj);
    set_prop(vm, window_obj, "localStorage", local_val)?;
    set_prop(vm, window_obj, "sessionStorage", session_val)?;
    vm.set_global("localStorage", local_val);
    vm.set_global("sessionStorage", session_val);
    Ok(())
}

fn build_storage_object(vm: &mut Vm, kind: StorageKind) -> EcmaResult<Handle> {
    let obj = install_host_data_object(vm, vm.object_proto(), kind)?;
    define_method(vm, obj, "getItem", Box::new(storage_get_item))?;
    define_method(vm, obj, "setItem", Box::new(storage_set_item))?;
    define_method(vm, obj, "removeItem", Box::new(storage_remove_item))?;
    define_method(vm, obj, "clear", Box::new(storage_clear))?;
    define_method(vm, obj, "key", Box::new(storage_key))?;
    define_accessor(vm, obj, "length", Some(Box::new(storage_get_length)), None)?;
    Ok(obj)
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
    let kind = read_storage_kind(vm, this)?;
    let key = arg_str(vm, args, 0);
    let val = with_bridge(vm, |state| storage_map_mut(state, &kind).get(&key).cloned())?;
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
    let kind = read_storage_kind(vm, this)?;
    let key = arg_str(vm, args, 0);
    let val = arg_str(vm, args, 1);
    check_string_limit(&key, MAX_STORAGE_VALUE_BYTES, "storage key")?;
    check_string_limit(&val, MAX_STORAGE_VALUE_BYTES, "storage value")?;
    let outcome = with_bridge(vm, |state| {
        let url = current_document_url(state);
        let map = storage_map_mut(state, &kind);
        if !map.contains_key(&key) && map.len() >= MAX_STORAGE_KEYS {
            return None;
        }
        let old = map.get(&key).cloned();
        if old.as_deref() == Some(val.as_str()) {
            return Some((false, old, url));
        }
        map.insert(key.clone(), val.clone());
        Some((true, old, url))
    })?;
    let Some((changed, old, url)) = outcome else {
        return Err(throw_dom_exception(
            vm,
            "QuotaExceededError",
            "storage key limit exceeded",
        ));
    };
    if changed && kind == StorageKind::Local {
        dispatch_storage_event(vm, Some(&key), old.as_deref(), Some(&val), &url, this)?;
    }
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
    let kind = read_storage_kind(vm, this)?;
    let len = with_bridge(vm, |state| storage_map_mut(state, &kind).len())?;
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
