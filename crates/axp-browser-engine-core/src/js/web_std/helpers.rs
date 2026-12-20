//! Shared registration and argument helpers for standard Web API bindings.

use boa_engine::object::FunctionObjectBuilder;
use boa_engine::object::builtins::JsFunction;
use boa_engine::property::Attribute;
use boa_engine::{
    Context, JsArgs, JsNativeError, JsObject, JsResult, JsString, JsValue, NativeFunction,
    js_string,
};

use crate::js::dom_bridge::{check_string_limit, with_bridge};
use crate::js::indexed_db::install_indexed_db;
use crate::js::media_api::install_media_store;
use crate::js::media_mse::install_media_source_api;
use crate::js::realtime::install_realtime_apis;

use super::abort_sched::install_abort_and_sched;
use super::canvas::install_canvas_store;
use super::collections::install_collections;
use super::eme::install_eme_apis;
use super::url::install_url_apis;

pub(super) const MAX_COLLECTION_ENTRIES: usize = 256;

/// Register all standard Web API globals and stores on `context` and `window_obj`.
pub(crate) fn install_web_std_apis(context: &mut Context, window_obj: &JsObject) -> JsResult<()> {
    install_canvas_store(context);
    install_media_store(context);
    install_url_apis(context, window_obj)?;
    install_media_source_api(context, window_obj)?;
    install_eme_apis(context, window_obj)?;
    install_collections(context, window_obj)?;
    install_abort_and_sched(context, window_obj)?;
    install_indexed_db(context, window_obj)?;
    install_realtime_apis(context, window_obj)?;
    Ok(())
}

pub(super) fn make_fn(
    context: &mut Context,
    name: &str,
    length: usize,
    ptr: fn(&JsValue, &[JsValue], &mut Context) -> JsResult<JsValue>,
) -> JsFunction {
    FunctionObjectBuilder::new(context.realm(), NativeFunction::from_fn_ptr(ptr))
        .name(JsString::from(name))
        .length(length)
        .constructor(false)
        .build()
}

pub(super) fn register_ctor(
    context: &mut Context,
    window_obj: &JsObject,
    name: &str,
    length: usize,
    ptr: fn(&JsValue, &[JsValue], &mut Context) -> JsResult<JsValue>,
) -> JsResult<()> {
    let ctor = FunctionObjectBuilder::new(context.realm(), NativeFunction::from_fn_ptr(ptr))
        .name(JsString::from(name))
        .length(length)
        .constructor(true)
        .build();
    window_obj.set(JsString::from(name), ctor.clone(), false, context)?;
    context.register_global_property(JsString::from(name), ctor, Attribute::all())?;
    Ok(())
}

pub(super) fn register_fn(
    context: &mut Context,
    window_obj: &JsObject,
    name: &str,
    length: usize,
    ptr: fn(&JsValue, &[JsValue], &mut Context) -> JsResult<JsValue>,
) -> JsResult<()> {
    let func = make_fn(context, name, length, ptr);
    window_obj.set(JsString::from(name), func.clone(), false, context)?;
    context.register_global_property(JsString::from(name), func, Attribute::all())?;
    Ok(())
}

pub(super) fn max_str_bytes(context: &Context) -> JsResult<usize> {
    with_bridge(context, |state| state.limits.max_string_bytes)
}

pub(super) fn read_str_arg(
    args: &[JsValue],
    idx: usize,
    label: &str,
    context: &mut Context,
) -> JsResult<String> {
    let val = args
        .get_or_undefined(idx)
        .to_string(context)?
        .to_std_string_escaped();
    check_string_limit(&val, max_str_bytes(context)?, label)?;
    Ok(val)
}

pub(super) fn collect_pairs_from_object(
    obj: &JsObject,
    out: &mut Vec<(String, String)>,
    max_bytes: usize,
    ctx: &mut Context,
) -> JsResult<()> {
    if obj.is_array() {
        let len = obj.get(js_string!("length"), ctx)?.to_u32(ctx)? as usize;
        for idx in 0..len.min(MAX_COLLECTION_ENTRIES) {
            let pair = obj.get(idx, ctx)?;
            let pair_obj = pair.as_object().ok_or_else(|| {
                JsNativeError::typ().with_message("entry sequence item must be a [key, value] pair")
            })?;
            let k = pair_obj
                .get(0, ctx)?
                .to_string(ctx)?
                .to_std_string_escaped();
            let v = pair_obj
                .get(1, ctx)?
                .to_string(ctx)?
                .to_std_string_escaped();
            check_string_limit(&k, max_bytes, "key")?;
            check_string_limit(&v, max_bytes, "value")?;
            out.push((k, v));
        }
        return Ok(());
    }
    let keys = obj.own_property_keys(ctx)?;
    for key in keys.into_iter().take(MAX_COLLECTION_ENTRIES) {
        let k = key.to_string();
        let v = obj.get(key, ctx)?.to_string(ctx)?.to_std_string_escaped();
        check_string_limit(&k, max_bytes, "key")?;
        check_string_limit(&v, max_bytes, "value")?;
        out.push((k, v));
    }
    Ok(())
}
