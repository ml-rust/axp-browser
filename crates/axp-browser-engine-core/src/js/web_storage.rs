//! Bounded Web Storage (`localStorage`, `sessionStorage`) and `storage` event bindings.

use std::collections::HashMap;

use boa_engine::object::ObjectInitializer;
use boa_engine::property::Attribute;
use boa_engine::{
    Context, Finalize, JsArgs, JsData, JsNativeError, JsObject, JsResult, JsString, JsValue,
    NativeFunction, Trace, js_string,
};

use crate::js::dom_bridge::{
    DomBridgeState, check_string_limit, dispatch_window_event, make_accessor_fn, read_str_arg,
    with_bridge,
};
use crate::js::web_apis::make_dom_exception_error;

const MAX_STORAGE_KEYS: usize = 256;
const MAX_STORAGE_VALUE_BYTES: usize = 65_536;

#[derive(Clone, PartialEq, Eq, Trace, Finalize, JsData)]
enum StorageKind {
    Local,
    Session,
}

/// Install bounded `localStorage` and `sessionStorage` objects onto `window` and globalThis.
pub(crate) fn install_web_storage(context: &mut Context, window_obj: &JsObject) -> JsResult<()> {
    let local_obj = build_storage_object(StorageKind::Local, context);
    let session_obj = build_storage_object(StorageKind::Session, context);
    window_obj.set(
        js_string!("localStorage"),
        local_obj.clone(),
        false,
        context,
    )?;
    window_obj.set(
        js_string!("sessionStorage"),
        session_obj.clone(),
        false,
        context,
    )?;
    context.register_global_property(js_string!("localStorage"), local_obj, Attribute::all())?;
    context.register_global_property(
        js_string!("sessionStorage"),
        session_obj,
        Attribute::all(),
    )?;
    Ok(())
}

fn build_storage_object(kind: StorageKind, context: &mut Context) -> JsObject {
    let length_getter = make_accessor_fn(context, "get length", 0, storage_get_length);
    ObjectInitializer::with_native_data(kind, context)
        .function(
            NativeFunction::from_fn_ptr(storage_get_item),
            js_string!("getItem"),
            1,
        )
        .function(
            NativeFunction::from_fn_ptr(storage_set_item),
            js_string!("setItem"),
            2,
        )
        .function(
            NativeFunction::from_fn_ptr(storage_remove_item),
            js_string!("removeItem"),
            1,
        )
        .function(
            NativeFunction::from_fn_ptr(storage_clear),
            js_string!("clear"),
            0,
        )
        .function(
            NativeFunction::from_fn_ptr(storage_key),
            js_string!("key"),
            1,
        )
        .accessor(
            js_string!("length"),
            Some(length_getter),
            None,
            Attribute::CONFIGURABLE | Attribute::ENUMERABLE,
        )
        .build()
}

fn read_storage_kind(this: &JsValue) -> JsResult<StorageKind> {
    this.as_object()
        .and_then(|obj| obj.downcast_ref::<StorageKind>().map(|k| (*k).clone()))
        .ok_or_else(|| {
            JsNativeError::typ()
                .with_message("invalid Storage receiver")
                .into()
        })
}

fn storage_map_mut<'a>(
    state: &'a mut DomBridgeState,
    kind: &StorageKind,
) -> &'a mut HashMap<String, String> {
    match kind {
        StorageKind::Local => &mut state.local_storage,
        StorageKind::Session => &mut state.session_storage,
    }
}

fn storage_get_item(this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let kind = read_storage_kind(this)?;
    let key = read_str_arg(args, 0, context)?;
    let val = with_bridge(context, |state| {
        storage_map_mut(state, &kind).get(&key).cloned()
    })?;
    Ok(val.map_or_else(JsValue::null, |v| JsString::from(v).into()))
}

fn current_document_url(state: &DomBridgeState) -> String {
    state
        .last_url
        .clone()
        .or_else(|| state.base_url.clone())
        .unwrap_or_default()
}

fn dispatch_storage_event(
    context: &mut Context,
    key: Option<&str>,
    old_value: Option<&str>,
    new_value: Option<&str>,
    url: &str,
    storage_area: JsValue,
) -> JsResult<()> {
    let attrs = Attribute::READONLY | Attribute::ENUMERABLE;
    let key_js = key.map_or_else(JsValue::null, |k| JsString::from(k).into());
    let old_js = old_value.map_or_else(JsValue::null, |v| JsString::from(v).into());
    let new_js = new_value.map_or_else(JsValue::null, |v| JsString::from(v).into());
    let event_obj: JsValue = ObjectInitializer::new(context)
        .property(js_string!("type"), js_string!("storage"), attrs)
        .property(js_string!("key"), key_js, attrs)
        .property(js_string!("oldValue"), old_js, attrs)
        .property(js_string!("newValue"), new_js, attrs)
        .property(js_string!("url"), JsString::from(url), attrs)
        .property(js_string!("storageArea"), storage_area, attrs)
        .build()
        .into();
    dispatch_window_event(context, "storage", event_obj)
}

fn storage_set_item(this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let kind = read_storage_kind(this)?;
    let key = read_str_arg(args, 0, context)?;
    let val = read_str_arg(args, 1, context)?;
    check_string_limit(&key, MAX_STORAGE_VALUE_BYTES, "storage key")?;
    check_string_limit(&val, MAX_STORAGE_VALUE_BYTES, "storage value")?;
    let outcome = with_bridge(context, |state| {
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
        return Err(make_dom_exception_error(
            context,
            "QuotaExceededError: storage key limit exceeded",
            "QuotaExceededError",
        ));
    };
    if changed && kind == StorageKind::Local {
        dispatch_storage_event(
            context,
            Some(&key),
            old.as_deref(),
            Some(&val),
            &url,
            this.clone(),
        )?;
    }
    Ok(JsValue::undefined())
}

fn storage_remove_item(
    this: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let kind = read_storage_kind(this)?;
    let key = read_str_arg(args, 0, context)?;
    let (removed, url) = with_bridge(context, |state| {
        let url = current_document_url(state);
        let removed = storage_map_mut(state, &kind).remove(&key);
        (removed, url)
    })?;
    if let Some(old) = removed
        && kind == StorageKind::Local
    {
        dispatch_storage_event(context, Some(&key), Some(&old), None, &url, this.clone())?;
    }
    Ok(JsValue::undefined())
}

fn storage_clear(this: &JsValue, _args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let kind = read_storage_kind(this)?;
    let (was_non_empty, url) = with_bridge(context, |state| {
        let url = current_document_url(state);
        let map = storage_map_mut(state, &kind);
        let non_empty = !map.is_empty();
        map.clear();
        (non_empty, url)
    })?;
    if was_non_empty && kind == StorageKind::Local {
        dispatch_storage_event(context, None, None, None, &url, this.clone())?;
    }
    Ok(JsValue::undefined())
}

fn storage_key(this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let kind = read_storage_kind(this)?;
    let raw = args.get_or_undefined(0).to_number(context)?;
    if !raw.is_finite() || raw < 0.0 {
        return Ok(JsValue::null());
    }
    let idx = raw as usize;
    let found = with_bridge(context, |state| {
        let mut keys: Vec<&str> = storage_map_mut(state, &kind)
            .keys()
            .map(String::as_str)
            .collect();
        keys.sort_unstable();
        keys.get(idx).map(|k| (*k).to_owned())
    })?;
    Ok(found.map_or_else(JsValue::null, |k| JsString::from(k).into()))
}

fn storage_get_length(
    this: &JsValue,
    _args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let kind = read_storage_kind(this)?;
    let len = with_bridge(context, |state| storage_map_mut(state, &kind).len())?;
    Ok(JsValue::from(len as u32))
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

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
            &HashMap::new(),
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
