//! Bounded Web Storage (`localStorage` and `sessionStorage`) bindings for `boa_engine`.

use std::collections::HashMap;

use boa_engine::object::ObjectInitializer;
use boa_engine::property::Attribute;
use boa_engine::{
    Context, Finalize, JsArgs, JsData, JsNativeError, JsObject, JsResult, JsString, JsValue,
    NativeFunction, Trace, js_string,
};

use crate::js::dom_bridge::{
    DomBridgeState, check_string_limit, make_accessor_fn, read_str_arg, with_bridge,
};

const MAX_STORAGE_KEYS: usize = 256;
const MAX_STORAGE_VALUE_BYTES: usize = 65_536;

#[derive(Clone, Trace, Finalize, JsData)]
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

fn storage_map_mut(state: &mut DomBridgeState, kind: StorageKind) -> &mut HashMap<String, String> {
    match kind {
        StorageKind::Local => &mut state.local_storage,
        StorageKind::Session => &mut state.session_storage,
    }
}

fn storage_get_item(this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let kind = read_storage_kind(this)?;
    let key = read_str_arg(args, 0, context)?;
    let val = with_bridge(context, |state| {
        storage_map_mut(state, kind).get(&key).cloned()
    })?;
    Ok(val.map_or_else(JsValue::null, |v| JsString::from(v).into()))
}

fn storage_set_item(this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let kind = read_storage_kind(this)?;
    let key = read_str_arg(args, 0, context)?;
    let val = read_str_arg(args, 1, context)?;
    check_string_limit(&key, MAX_STORAGE_VALUE_BYTES, "storage key")?;
    check_string_limit(&val, MAX_STORAGE_VALUE_BYTES, "storage value")?;
    let inserted = with_bridge(context, |state| {
        let map = storage_map_mut(state, kind);
        if !map.contains_key(&key) && map.len() >= MAX_STORAGE_KEYS {
            return false;
        }
        map.insert(key, val);
        true
    })?;
    if !inserted {
        return Err(JsNativeError::range()
            .with_message("QuotaExceededError: storage key limit exceeded")
            .into());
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
    with_bridge(context, |state| {
        storage_map_mut(state, kind).remove(&key);
    })?;
    Ok(JsValue::undefined())
}

fn storage_clear(this: &JsValue, _args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let kind = read_storage_kind(this)?;
    with_bridge(context, |state| {
        storage_map_mut(state, kind).clear();
    })?;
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
        let mut keys: Vec<&str> = storage_map_mut(state, kind)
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
    let len = with_bridge(context, |state| storage_map_mut(state, kind).len())?;
    Ok(JsValue::from(len as u32))
}
