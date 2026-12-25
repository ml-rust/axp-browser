//! W3C Encrypted Media Extensions (`navigator.requestMediaKeySystemAccess`,
//! `MediaKeySystemAccess`, `MediaKeys`, `MediaKeySession`) for `ecmar`.

use std::any::Any;
use std::cell::{Cell, RefCell};
use std::rc::Rc;

use ecmar::{EcmaResult, Handle, HostData, JsValue, Vm};

use crate::js::ecmar_rt::{
    alloc_object, arg, arg_str, define_accessor, define_method, define_readonly_prop, get_prop,
    get_this_data, install_host_data_object, js_bool, js_num, js_str, js_undef,
    make_dom_exception_obj, make_rejected_promise, make_resolved_promise, set_prop,
    throw_dom_exception, type_error,
};

use super::helpers::buffer_byte_len;

const CLEAR_KEY_SYSTEM_ID: &str = "org.w3.clearkey";
const MAX_EME_LICENSE_BYTES: usize = 64 * 1024;
const MAX_EME_INIT_DATA_BYTES: usize = 64 * 1024;
const MAX_EME_SESSIONS: usize = 64;

#[derive(Clone)]
struct MediaKeySystemAccessData {
    key_system: String,
    next_session_id: Rc<Cell<u64>>,
}

impl HostData for MediaKeySystemAccessData {
    fn as_any(&self) -> &dyn Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }
}

/// Native handle stored on `MediaKeys` objects so `HTMLMediaElement.setMediaKeys` can check them.
#[derive(Clone)]
pub(crate) struct MediaKeysHandle {
    key_system: String,
    session_count: Rc<Cell<usize>>,
    next_session_id: Rc<Cell<u64>>,
}

impl HostData for MediaKeysHandle {
    fn as_any(&self) -> &dyn Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }
}

#[derive(Debug)]
struct MediaKeySessionState {
    session_id: String,
    closed: bool,
    updated: bool,
}

#[derive(Clone)]
struct MediaKeySessionHandle {
    state: Rc<RefCell<MediaKeySessionState>>,
    session_count: Rc<Cell<usize>>,
    next_session_id: Rc<Cell<u64>>,
}

impl HostData for MediaKeySessionHandle {
    fn as_any(&self) -> &dyn Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }
}

/// Register `navigator.requestMediaKeySystemAccess` on `window` and global scope.
pub(crate) fn install_eme_apis(vm: &mut Vm, window: Handle) -> EcmaResult<()> {
    let nav_val = get_prop(vm, window, "navigator")?;
    let navigator = match nav_val.as_handle() {
        Some(h) if h.kind() == ecmar::HeapKind::Object => h,
        _ => {
            let obj = alloc_object(vm)?;
            let nav_handle_val = JsValue::from_handle(obj);
            set_prop(vm, window, "navigator", nav_handle_val)?;
            vm.set_global("navigator", nav_handle_val);
            obj
        }
    };
    let default_str_props = [
        (
            "userAgent",
            "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) Browsr/1.0 Safari/537.36",
        ),
        ("platform", "Linux x86_64"),
        ("language", "en-US"),
        ("vendor", "Browsr"),
    ];
    for (name, default_val) in default_str_props {
        if get_prop(vm, navigator, name)
            .map(|v| v.is_undefined())
            .unwrap_or(true)
        {
            let val = js_str(vm, default_val)?;
            define_readonly_prop(vm, navigator, name, val)?;
        }
    }
    if get_prop(vm, navigator, "hardwareConcurrency")
        .map(|v| v.is_undefined())
        .unwrap_or(true)
    {
        define_readonly_prop(vm, navigator, "hardwareConcurrency", js_num(8.0))?;
    }
    if get_prop(vm, navigator, "onLine")
        .map(|v| v.is_undefined())
        .unwrap_or(true)
    {
        define_readonly_prop(vm, navigator, "onLine", js_bool(true))?;
    }
    define_method(
        vm,
        navigator,
        "requestMediaKeySystemAccess",
        Box::new(navigator_request_media_key_system_access),
    )?;
    Ok(())
}

/// Check whether `val` is a valid `MediaKeys` object created by `createMediaKeys()`.
#[must_use]
pub(crate) fn is_media_keys_object(vm: &Vm, val: JsValue) -> bool {
    val.as_handle()
        .is_some_and(|h| vm.host_data::<MediaKeysHandle>(h).is_some())
}

fn reject_dom_exception(vm: &mut Vm, name: &str, message: &str) -> EcmaResult<JsValue> {
    let reason = make_dom_exception_obj(vm, name, message)?;
    make_rejected_promise(vm, reason)
}

fn navigator_request_media_key_system_access(
    vm: &mut Vm,
    _this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    let key_system = arg_str(vm, args, 0);
    let Some(configs_obj) = arg(args, 1).as_handle() else {
        return reject_dom_exception(
            vm,
            "TypeError",
            "supportedConfigurations must be a sequence",
        );
    };
    let len_val = get_prop(vm, configs_obj, "length")?;
    let cfg_len = vm.to_number(len_val).max(0.0) as u32;
    if cfg_len == 0 {
        return reject_dom_exception(vm, "TypeError", "supportedConfigurations must not be empty");
    }
    if key_system != CLEAR_KEY_SYSTEM_ID {
        return reject_dom_exception(
            vm,
            "NotSupportedError",
            &format!("unsupported key system `{key_system}`"),
        );
    }
    let access = build_media_key_system_access(vm, key_system)?;
    make_resolved_promise(vm, JsValue::from_handle(access))
}

fn build_media_key_system_access(vm: &mut Vm, key_system: String) -> EcmaResult<Handle> {
    let obj = install_host_data_object(
        vm,
        vm.object_proto(),
        MediaKeySystemAccessData {
            key_system,
            next_session_id: Rc::new(Cell::new(0)),
        },
    )?;
    define_accessor(
        vm,
        obj,
        "keySystem",
        Some(Box::new(access_get_key_system)),
        None,
    )?;
    define_method(
        vm,
        obj,
        "createMediaKeys",
        Box::new(access_create_media_keys),
    )?;
    Ok(obj)
}

fn access_get_key_system(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let ks = get_this_data::<MediaKeySystemAccessData>(vm, this)
        .ok_or_else(|| type_error("invalid MediaKeySystemAccess receiver"))?
        .key_system
        .clone();
    js_str(vm, &ks)
}

fn access_create_media_keys(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let (key_system, next_session_id) = {
        let data = get_this_data::<MediaKeySystemAccessData>(vm, this)
            .ok_or_else(|| type_error("invalid MediaKeySystemAccess receiver"))?;
        (data.key_system.clone(), data.next_session_id.clone())
    };
    let media_keys = install_host_data_object(
        vm,
        vm.object_proto(),
        MediaKeysHandle {
            key_system,
            session_count: Rc::new(Cell::new(0)),
            next_session_id,
        },
    )?;
    define_accessor(
        vm,
        media_keys,
        "keySystem",
        Some(Box::new(media_keys_get_key_system)),
        None,
    )?;
    define_method(
        vm,
        media_keys,
        "createSession",
        Box::new(media_keys_create_session),
    )?;
    make_resolved_promise(vm, JsValue::from_handle(media_keys))
}

fn media_keys_get_key_system(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let ks = get_this_data::<MediaKeysHandle>(vm, this)
        .ok_or_else(|| type_error("invalid MediaKeys receiver"))?
        .key_system
        .clone();
    js_str(vm, &ks)
}

fn media_keys_create_session(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let (session_count, next_session_id) = {
        let data = get_this_data::<MediaKeysHandle>(vm, this)
            .ok_or_else(|| type_error("invalid MediaKeys receiver"))?;
        (data.session_count.clone(), data.next_session_id.clone())
    };
    if session_count.get() >= MAX_EME_SESSIONS {
        return Err(throw_dom_exception(
            vm,
            "QuotaExceededError",
            "maximum number of MediaKeySession instances exceeded",
        ));
    }
    session_count.set(session_count.get().saturating_add(1));
    let state = Rc::new(RefCell::new(MediaKeySessionState {
        session_id: String::new(),
        closed: false,
        updated: false,
    }));
    let session = install_host_data_object(
        vm,
        vm.object_proto(),
        MediaKeySessionHandle {
            state,
            session_count,
            next_session_id,
        },
    )?;
    define_accessor(
        vm,
        session,
        "sessionId",
        Some(Box::new(session_get_id)),
        None,
    )?;
    define_accessor(
        vm,
        session,
        "expiration",
        Some(Box::new(session_get_expiration)),
        None,
    )?;
    define_method(
        vm,
        session,
        "generateRequest",
        Box::new(session_generate_request),
    )?;
    define_method(vm, session, "update", Box::new(session_update))?;
    define_method(vm, session, "close", Box::new(session_close))?;
    Ok(JsValue::from_handle(session))
}

fn session_handle(vm: &Vm, this: JsValue) -> EcmaResult<MediaKeySessionHandle> {
    get_this_data::<MediaKeySessionHandle>(vm, this)
        .cloned()
        .ok_or_else(|| type_error("invalid MediaKeySession receiver"))
}

fn session_get_id(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let handle = session_handle(vm, this)?;
    let id = handle
        .state
        .try_borrow()
        .map_err(|_| type_error("MediaKeySession re-entrancy error"))?
        .session_id
        .clone();
    js_str(vm, &id)
}

fn session_get_expiration(_vm: &mut Vm, _this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    Ok(js_num(f64::NAN))
}

fn session_generate_request(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let handle = session_handle(vm, this)?;
    let init_data_type = arg_str(vm, args, 0);
    if init_data_type.is_empty() {
        return reject_dom_exception(vm, "TypeError", "initDataType must not be empty");
    }
    let len = buffer_byte_len(vm, arg(args, 1))?;
    if len == 0 || len > MAX_EME_INIT_DATA_BYTES {
        return reject_dom_exception(vm, "TypeError", "initData length out of allowed range");
    }
    let closed = {
        let mut state = handle
            .state
            .try_borrow_mut()
            .map_err(|_| type_error("MediaKeySession re-entrancy error"))?;
        if state.closed {
            true
        } else {
            let id = handle.next_session_id.get().wrapping_add(1);
            handle.next_session_id.set(id);
            state.session_id = format!("clearkey-{id}");
            false
        }
    };
    if closed {
        return reject_dom_exception(vm, "InvalidStateError", "MediaKeySession is closed");
    }
    make_resolved_promise(vm, js_undef())
}

fn session_update(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let handle = session_handle(vm, this)?;
    let len = buffer_byte_len(vm, arg(args, 0))?;
    if len == 0 || len > MAX_EME_LICENSE_BYTES {
        return reject_dom_exception(
            vm,
            "TypeError",
            "EME license payload length out of allowed range",
        );
    }
    let closed = {
        let mut state = handle
            .state
            .try_borrow_mut()
            .map_err(|_| type_error("MediaKeySession re-entrancy error"))?;
        if state.closed {
            true
        } else {
            state.updated = true;
            false
        }
    };
    if closed {
        return reject_dom_exception(vm, "InvalidStateError", "MediaKeySession is closed");
    }
    make_resolved_promise(vm, js_undef())
}

fn session_close(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let handle = session_handle(vm, this)?;
    let mut state = handle
        .state
        .try_borrow_mut()
        .map_err(|_| type_error("MediaKeySession re-entrancy error"))?;
    if !state.closed {
        state.closed = true;
        handle
            .session_count
            .set(handle.session_count.get().saturating_sub(1));
    }
    make_resolved_promise(vm, js_undef())
}

#[cfg(test)]
mod tests {
    use crate::dom::parse_html_chunked;
    use crate::js::{FetchCacheMap, FrameJsRealm, JsLimits};

    #[test]
    fn navigator_online_is_true() {
        let mut dom =
            parse_html_chunked(r#"<!doctype html><html><body><div id="out"></div></body></html>"#);
        let mut realm = FrameJsRealm::new(1);
        let cache = FetchCacheMap::default();
        realm
            .eval_script(
                &mut dom,
                r#"document.getElementById("out").textContent = String(navigator.onLine === true);"#,
                JsLimits::default(),
                Some("https://example.test/"),
                None,
                &cache,
            )
            .expect("eval navigator.onLine");
        let out_slot = dom
            .iter_slots()
            .find(|s| s.attr("id") == Some("out"))
            .expect("out div");
        assert_eq!(dom.text_content(out_slot.slot_index), "true");
    }

    #[test]
    fn navigator_default_identity_props_are_populated() {
        let mut dom =
            parse_html_chunked(r#"<!doctype html><html><body><div id="out"></div></body></html>"#);
        let mut realm = FrameJsRealm::new(1);
        let cache = FetchCacheMap::default();
        realm
            .eval_script(
                &mut dom,
                r#"document.getElementById("out").textContent = [
                    typeof navigator.userAgent === "string" && navigator.userAgent.length > 0,
                    typeof navigator.platform === "string" && navigator.platform.length > 0,
                    typeof navigator.language === "string" && navigator.language.length > 0,
                    typeof navigator.vendor === "string" && navigator.vendor.length > 0,
                    typeof navigator.hardwareConcurrency === "number" && navigator.hardwareConcurrency > 0
                ].join("|");"#,
                JsLimits::default(),
                Some("https://example.test/"),
                None,
                &cache,
            )
            .expect("eval navigator defaults");
        let out_slot = dom
            .iter_slots()
            .find(|s| s.attr("id") == Some("out"))
            .expect("out div");
        assert_eq!(
            dom.text_content(out_slot.slot_index),
            "true|true|true|true|true"
        );
    }
}
