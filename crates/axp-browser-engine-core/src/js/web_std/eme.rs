//! W3C Encrypted Media Extensions (`navigator.requestMediaKeySystemAccess`,
//! `MediaKeySystemAccess`, `MediaKeys`, `MediaKeySession`) for `boa_engine`.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use boa_engine::object::ObjectInitializer;
use boa_engine::object::builtins::{JsArrayBuffer, JsPromise, JsTypedArray};
use boa_engine::property::Attribute;
use boa_engine::{
    Context, Finalize, JsArgs, JsData, JsNativeError, JsObject, JsResult, JsString, JsValue,
    NativeFunction, Trace, js_string,
};

use crate::js::dom_bridge::make_accessor_fn;
use crate::js::web_apis::make_dom_exception_error;

const CLEAR_KEY_SYSTEM_ID: &str = "org.w3.clearkey";
const MAX_EME_LICENSE_BYTES: usize = 64 * 1024;
const MAX_EME_INIT_DATA_BYTES: usize = 64 * 1024;
const MAX_EME_SESSIONS: usize = 64;

#[derive(Clone, Trace, Finalize, JsData)]
struct MediaKeySystemAccessData {
    #[unsafe_ignore_trace]
    key_system: String,
    #[unsafe_ignore_trace]
    next_session_id: Rc<Cell<u64>>,
}

/// Native handle stored on `MediaKeys` objects so `HTMLMediaElement.setMediaKeys` can verify them.
#[derive(Clone, Trace, Finalize, JsData)]
pub(crate) struct MediaKeysHandle {
    #[unsafe_ignore_trace]
    key_system: String,
    #[unsafe_ignore_trace]
    session_count: Rc<Cell<usize>>,
    #[unsafe_ignore_trace]
    next_session_id: Rc<Cell<u64>>,
}

#[derive(Debug)]
struct MediaKeySessionState {
    session_id: String,
    closed: bool,
    updated: bool,
}

#[derive(Clone, Trace, Finalize, JsData)]
struct MediaKeySessionHandle {
    #[unsafe_ignore_trace]
    state: Rc<RefCell<MediaKeySessionState>>,
    #[unsafe_ignore_trace]
    session_count: Rc<Cell<usize>>,
    #[unsafe_ignore_trace]
    next_session_id: Rc<Cell<u64>>,
}

/// Register `navigator.requestMediaKeySystemAccess` on `window_obj` and global scope.
pub(crate) fn install_eme_apis(context: &mut Context, window_obj: &JsObject) -> JsResult<()> {
    let navigator = match window_obj.get(js_string!("navigator"), context)? {
        val if val.is_object() => val
            .as_object()
            .ok_or_else(|| JsNativeError::error().with_message("navigator is not an object"))?,
        _ => {
            let obj = ObjectInitializer::new(context)
                .property(
                    js_string!("userAgent"),
                    js_string!("Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) Browsr/1.0 Safari/537.36"),
                    Attribute::READONLY | Attribute::ENUMERABLE,
                )
                .property(
                    js_string!("platform"),
                    js_string!("Linux x86_64"),
                    Attribute::READONLY | Attribute::ENUMERABLE,
                )
                .property(
                    js_string!("language"),
                    js_string!("en-US"),
                    Attribute::READONLY | Attribute::ENUMERABLE,
                )
                .property(
                    js_string!("vendor"),
                    js_string!("Browsr"),
                    Attribute::READONLY | Attribute::ENUMERABLE,
                )
                .property(
                    js_string!("hardwareConcurrency"),
                    8,
                    Attribute::READONLY | Attribute::ENUMERABLE,
                )
                .build();
            window_obj.set(js_string!("navigator"), obj.clone(), false, context)?;
            context.register_global_property(
                js_string!("navigator"),
                obj.clone(),
                Attribute::CONFIGURABLE | Attribute::ENUMERABLE | Attribute::WRITABLE,
            )?;
            obj
        }
    };
    let req_fn = make_accessor_fn(
        context,
        "requestMediaKeySystemAccess",
        2,
        navigator_request_media_key_system_access,
    );
    navigator.set(
        js_string!("requestMediaKeySystemAccess"),
        req_fn,
        false,
        context,
    )?;
    Ok(())
}

/// Check whether `val` is a valid `MediaKeys` object created by `createMediaKeys()`.
pub(crate) fn is_media_keys_object(val: &JsValue) -> bool {
    val.as_object()
        .is_some_and(|obj| obj.downcast_ref::<MediaKeysHandle>().is_some())
}

fn reject_dom_exception(context: &mut Context, message: &str, name: &str) -> JsValue {
    let err = make_dom_exception_error(context, message, name);
    JsPromise::reject(err, context).into()
}

fn navigator_request_media_key_system_access(
    _this: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let key_system = args
        .get_or_undefined(0)
        .to_string(context)?
        .to_std_string_escaped();
    let configs = args.get_or_undefined(1);
    let Some(configs_obj) = configs.as_object() else {
        return Ok(reject_dom_exception(
            context,
            "supportedConfigurations must be a sequence",
            "TypeError",
        ));
    };
    let cfg_len = configs_obj
        .get(js_string!("length"), context)?
        .to_u32(context)?;
    if cfg_len == 0 {
        return Ok(reject_dom_exception(
            context,
            "supportedConfigurations must not be empty",
            "TypeError",
        ));
    }
    if key_system != CLEAR_KEY_SYSTEM_ID {
        return Ok(reject_dom_exception(
            context,
            &format!("unsupported key system `{key_system}`"),
            "NotSupportedError",
        ));
    }
    let access = build_media_key_system_access(key_system, context);
    Ok(JsPromise::resolve(access, context).into())
}

fn build_media_key_system_access(key_system: String, context: &mut Context) -> JsObject {
    let attrs = Attribute::CONFIGURABLE | Attribute::ENUMERABLE;
    let ks_g = make_accessor_fn(context, "get keySystem", 0, access_get_key_system);
    ObjectInitializer::with_native_data(
        MediaKeySystemAccessData {
            key_system,
            next_session_id: Rc::new(Cell::new(0)),
        },
        context,
    )
    .accessor(js_string!("keySystem"), Some(ks_g), None, attrs)
    .function(
        NativeFunction::from_fn_ptr(access_create_media_keys),
        js_string!("createMediaKeys"),
        0,
    )
    .build()
}

fn access_get_key_system(
    this: &JsValue,
    _args: &[JsValue],
    _ctx: &mut Context,
) -> JsResult<JsValue> {
    let obj = this.as_object().ok_or_else(|| {
        JsNativeError::typ().with_message("invalid MediaKeySystemAccess receiver")
    })?;
    let data = obj
        .downcast_ref::<MediaKeySystemAccessData>()
        .ok_or_else(|| {
            JsNativeError::typ().with_message("invalid MediaKeySystemAccess receiver")
        })?;
    Ok(JsString::from(data.key_system.clone()).into())
}

fn access_create_media_keys(
    this: &JsValue,
    _args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let (key_system, next_session_id) = {
        let obj = this.as_object().ok_or_else(|| {
            JsNativeError::typ().with_message("invalid MediaKeySystemAccess receiver")
        })?;
        let data = obj
            .downcast_ref::<MediaKeySystemAccessData>()
            .ok_or_else(|| {
                JsNativeError::typ().with_message("invalid MediaKeySystemAccess receiver")
            })?;
        (data.key_system.clone(), data.next_session_id.clone())
    };
    let attrs = Attribute::CONFIGURABLE | Attribute::ENUMERABLE;
    let ks_g = make_accessor_fn(context, "get keySystem", 0, media_keys_get_key_system);
    let media_keys = ObjectInitializer::with_native_data(
        MediaKeysHandle {
            key_system,
            session_count: Rc::new(Cell::new(0)),
            next_session_id,
        },
        context,
    )
    .accessor(js_string!("keySystem"), Some(ks_g), None, attrs)
    .function(
        NativeFunction::from_fn_ptr(media_keys_create_session),
        js_string!("createSession"),
        0,
    )
    .build();
    Ok(JsPromise::resolve(media_keys, context).into())
}

fn media_keys_get_key_system(
    this: &JsValue,
    _args: &[JsValue],
    _ctx: &mut Context,
) -> JsResult<JsValue> {
    let obj = this
        .as_object()
        .ok_or_else(|| JsNativeError::typ().with_message("invalid MediaKeys receiver"))?;
    let data = obj
        .downcast_ref::<MediaKeysHandle>()
        .ok_or_else(|| JsNativeError::typ().with_message("invalid MediaKeys receiver"))?;
    Ok(JsString::from(data.key_system.clone()).into())
}

fn media_keys_create_session(
    this: &JsValue,
    _args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let (session_count, next_session_id) = {
        let obj = this
            .as_object()
            .ok_or_else(|| JsNativeError::typ().with_message("invalid MediaKeys receiver"))?;
        let data = obj
            .downcast_ref::<MediaKeysHandle>()
            .ok_or_else(|| JsNativeError::typ().with_message("invalid MediaKeys receiver"))?;
        (data.session_count.clone(), data.next_session_id.clone())
    };
    if session_count.get() >= MAX_EME_SESSIONS {
        return Err(make_dom_exception_error(
            context,
            "maximum number of MediaKeySession instances exceeded",
            "QuotaExceededError",
        ));
    }
    session_count.set(session_count.get().saturating_add(1));
    let state = Rc::new(RefCell::new(MediaKeySessionState {
        session_id: String::new(),
        closed: false,
        updated: false,
    }));
    let attrs = Attribute::CONFIGURABLE | Attribute::ENUMERABLE;
    let id_g = make_accessor_fn(context, "get sessionId", 0, session_get_id);
    let exp_g = make_accessor_fn(context, "get expiration", 0, session_get_expiration);
    let session = ObjectInitializer::with_native_data(
        MediaKeySessionHandle {
            state,
            session_count,
            next_session_id,
        },
        context,
    )
    .accessor(js_string!("sessionId"), Some(id_g), None, attrs)
    .accessor(js_string!("expiration"), Some(exp_g), None, attrs)
    .function(
        NativeFunction::from_fn_ptr(session_generate_request),
        js_string!("generateRequest"),
        2,
    )
    .function(
        NativeFunction::from_fn_ptr(session_update),
        js_string!("update"),
        1,
    )
    .function(
        NativeFunction::from_fn_ptr(session_close),
        js_string!("close"),
        0,
    )
    .build();
    Ok(session.into())
}

fn session_handle(this: &JsValue) -> JsResult<MediaKeySessionHandle> {
    let obj = this
        .as_object()
        .ok_or_else(|| JsNativeError::typ().with_message("invalid MediaKeySession receiver"))?;
    let handle = obj
        .downcast_ref::<MediaKeySessionHandle>()
        .ok_or_else(|| JsNativeError::typ().with_message("invalid MediaKeySession receiver"))?;
    Ok(handle.clone())
}

fn session_get_id(this: &JsValue, _args: &[JsValue], _ctx: &mut Context) -> JsResult<JsValue> {
    let handle = session_handle(this)?;
    let state = handle
        .state
        .try_borrow()
        .map_err(|_| JsNativeError::error().with_message("MediaKeySession re-entrancy error"))?;
    Ok(JsString::from(state.session_id.clone()).into())
}

fn session_get_expiration(
    _this: &JsValue,
    _args: &[JsValue],
    _ctx: &mut Context,
) -> JsResult<JsValue> {
    Ok(JsValue::from(f64::NAN))
}

fn buffer_byte_len(val: &JsValue, context: &mut Context) -> JsResult<usize> {
    let Some(obj) = val.as_object() else {
        return Err(JsNativeError::typ()
            .with_message("expected ArrayBuffer or TypedArray")
            .into());
    };
    if let Ok(ab) = JsArrayBuffer::from_object(obj.clone()) {
        let data = ab
            .data()
            .ok_or_else(|| JsNativeError::typ().with_message("ArrayBuffer is detached"))?;
        return Ok(data.len());
    }
    let typed = JsTypedArray::from_object(obj)?;
    typed.byte_length(context)
}

fn session_generate_request(
    this: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let handle = session_handle(this)?;
    let init_data_type = args
        .get_or_undefined(0)
        .to_string(context)?
        .to_std_string_escaped();
    if init_data_type.is_empty() {
        return Ok(reject_dom_exception(
            context,
            "initDataType must not be empty",
            "TypeError",
        ));
    }
    let len = buffer_byte_len(args.get_or_undefined(1), context)?;
    if len == 0 || len > MAX_EME_INIT_DATA_BYTES {
        return Ok(reject_dom_exception(
            context,
            "initData length out of allowed range",
            "TypeError",
        ));
    }
    let mut state = handle
        .state
        .try_borrow_mut()
        .map_err(|_| JsNativeError::error().with_message("MediaKeySession re-entrancy error"))?;
    if state.closed {
        return Ok(reject_dom_exception(
            context,
            "MediaKeySession is closed",
            "InvalidStateError",
        ));
    }
    let id = handle.next_session_id.get().wrapping_add(1);
    handle.next_session_id.set(id);
    state.session_id = format!("clearkey-{id}");
    Ok(JsPromise::resolve(JsValue::undefined(), context).into())
}

fn session_update(this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let handle = session_handle(this)?;
    let len = buffer_byte_len(args.get_or_undefined(0), context)?;
    if len == 0 || len > MAX_EME_LICENSE_BYTES {
        return Ok(reject_dom_exception(
            context,
            "EME license payload length out of allowed range",
            "TypeError",
        ));
    }
    let mut state = handle
        .state
        .try_borrow_mut()
        .map_err(|_| JsNativeError::error().with_message("MediaKeySession re-entrancy error"))?;
    if state.closed {
        return Ok(reject_dom_exception(
            context,
            "MediaKeySession is closed",
            "InvalidStateError",
        ));
    }
    state.updated = true;
    Ok(JsPromise::resolve(JsValue::undefined(), context).into())
}

fn session_close(this: &JsValue, _args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let handle = session_handle(this)?;
    let mut state = handle
        .state
        .try_borrow_mut()
        .map_err(|_| JsNativeError::error().with_message("MediaKeySession re-entrancy error"))?;
    if !state.closed {
        state.closed = true;
        handle
            .session_count
            .set(handle.session_count.get().saturating_sub(1));
    }
    Ok(JsPromise::resolve(JsValue::undefined(), context).into())
}
