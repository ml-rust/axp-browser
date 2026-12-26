//! W3C Encrypted Media Extensions (`navigator.requestMediaKeySystemAccess`,
//! `MediaKeySystemAccess`, `MediaKeys`, `MediaKeySession`) for `ecmar`.

use std::any::Any;
use std::cell::{Cell, RefCell};
use std::rc::Rc;

use ecmar::{EcmaResult, Handle, HostData, JsValue, Vm};
use serde::Deserialize;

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
const MAX_EME_KEYS_PER_SESSION: usize = 64;

#[derive(Deserialize)]
struct ClearKeyJwkSet {
    keys: Vec<ClearKeyJwk>,
}

#[derive(Deserialize)]
struct ClearKeyJwk {
    kty: String,
    kid: String,
    k: String,
}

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

type ClearKeyEntry = ([u8; 16], [u8; 16]);

#[derive(Debug)]
struct MediaKeySessionState {
    session_id: String,
    closed: bool,
    updated: bool,
    keys: Vec<ClearKeyEntry>,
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

#[derive(Clone)]
struct MediaKeyStatusMapHandle {
    state: Rc<RefCell<MediaKeySessionState>>,
}

impl HostData for MediaKeyStatusMapHandle {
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
        keys: Vec::new(),
    }));
    let key_statuses = build_key_status_map(vm, state.clone())?;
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
    define_readonly_prop(
        vm,
        session,
        "keyStatuses",
        JsValue::from_handle(key_statuses),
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

fn build_key_status_map(
    vm: &mut Vm,
    state: Rc<RefCell<MediaKeySessionState>>,
) -> EcmaResult<Handle> {
    let map = install_host_data_object(vm, vm.object_proto(), MediaKeyStatusMapHandle { state })?;
    define_accessor(vm, map, "size", Some(Box::new(key_statuses_size)), None)?;
    define_method(vm, map, "has", Box::new(key_statuses_has))?;
    define_method(vm, map, "get", Box::new(key_statuses_get))?;
    Ok(map)
}

fn key_statuses_handle(vm: &Vm, this: JsValue) -> EcmaResult<MediaKeyStatusMapHandle> {
    get_this_data::<MediaKeyStatusMapHandle>(vm, this)
        .cloned()
        .ok_or_else(|| type_error("invalid MediaKeyStatusMap receiver"))
}

fn key_statuses_size(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let handle = key_statuses_handle(vm, this)?;
    let count = handle
        .state
        .try_borrow()
        .map_err(|_| type_error("MediaKeyStatusMap re-entrancy error"))?
        .keys
        .len();
    Ok(js_num(count as f64))
}

fn read_kid_arg(vm: &Vm, val: JsValue) -> Option<[u8; 16]> {
    if let Ok(bytes) = read_buffer_bytes(vm, val) {
        return bytes.try_into().ok();
    }
    let handle = val.as_handle()?;
    if let Some(ecmar::heap::CellRef::String(s)) = vm.heap.cell(handle) {
        return decode_base64url_16(s.as_flat_str()?).ok();
    }
    None
}

fn key_statuses_has(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let handle = key_statuses_handle(vm, this)?;
    let Some(kid) = read_kid_arg(vm, arg(args, 0)) else {
        return Ok(js_bool(false));
    };
    let found = handle
        .state
        .try_borrow()
        .map_err(|_| type_error("MediaKeyStatusMap re-entrancy error"))?
        .keys
        .iter()
        .any(|(stored_kid, _)| stored_kid == &kid);
    Ok(js_bool(found))
}

fn key_statuses_get(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let handle = key_statuses_handle(vm, this)?;
    let Some(kid) = read_kid_arg(vm, arg(args, 0)) else {
        return Ok(js_undef());
    };
    let found = handle
        .state
        .try_borrow()
        .map_err(|_| type_error("MediaKeyStatusMap re-entrancy error"))?
        .keys
        .iter()
        .any(|(stored_kid, _)| stored_kid == &kid);
    if found {
        js_str(vm, "usable")
    } else {
        Ok(js_undef())
    }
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
    let bytes = match read_buffer_bytes(vm, arg(args, 0)) {
        Ok(b) => b,
        Err(err) => {
            return reject_dom_exception(vm, "TypeError", &err.to_string());
        }
    };
    if bytes.is_empty() || bytes.len() > MAX_EME_LICENSE_BYTES {
        return reject_dom_exception(
            vm,
            "TypeError",
            "EME license payload length out of allowed range",
        );
    }
    let parsed_keys = match parse_clearkey_jwk_set(&bytes) {
        Ok(keys) => keys,
        Err(msg) => {
            return reject_dom_exception(vm, "TypeError", msg);
        }
    };
    let outcome = {
        let mut state = handle
            .state
            .try_borrow_mut()
            .map_err(|_| type_error("MediaKeySession re-entrancy error"))?;
        if state.closed {
            Err("InvalidStateError")
        } else {
            for (kid, key) in parsed_keys {
                if let Some(existing) = state.keys.iter_mut().find(|(k, _)| k == &kid) {
                    existing.1 = key;
                } else if state.keys.len() >= MAX_EME_KEYS_PER_SESSION {
                    return reject_dom_exception(
                        vm,
                        "QuotaExceededError",
                        "maximum number of keys per MediaKeySession exceeded",
                    );
                } else {
                    state.keys.push((kid, key));
                }
            }
            state.updated = true;
            Ok(())
        }
    };
    if let Err(name) = outcome {
        return reject_dom_exception(vm, name, "MediaKeySession is closed");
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
        state.keys.clear();
        handle
            .session_count
            .set(handle.session_count.get().saturating_sub(1));
    }
    make_resolved_promise(vm, js_undef())
}

fn read_buffer_bytes(vm: &Vm, val: JsValue) -> EcmaResult<Vec<u8>> {
    let handle = val
        .as_handle()
        .ok_or_else(|| type_error("expected ArrayBuffer or TypedArray"))?;
    match vm.heap.cell(handle) {
        Some(ecmar::heap::CellRef::ArrayBuffer(ab)) => Ok(ab.data.clone()),
        Some(ecmar::heap::CellRef::TypedArray(ta)) => {
            let bytes = vm
                .heap
                .buffer_bytes(ta.buffer)
                .ok_or_else(|| type_error("ArrayBuffer is detached"))?;
            let len = ta.length.saturating_mul(ta.kind.byte_width());
            let end = ta.byte_offset.saturating_add(len);
            if end > bytes.len() {
                return Err(type_error("TypedArray view out of bounds"));
            }
            Ok(bytes[ta.byte_offset..end].to_vec())
        }
        _ => Err(type_error("expected ArrayBuffer or TypedArray")),
    }
}

fn parse_clearkey_jwk_set(bytes: &[u8]) -> Result<Vec<ClearKeyEntry>, &'static str> {
    let json = std::str::from_utf8(bytes).map_err(|_| "ClearKey license must be valid UTF-8")?;
    let jwk_set: ClearKeyJwkSet =
        serde_json::from_str(json).map_err(|_| "malformed ClearKey JWK Set JSON")?;
    if jwk_set.keys.is_empty() {
        return Err("ClearKey JWK Set must contain at least one key");
    }
    if jwk_set.keys.len() > MAX_EME_KEYS_PER_SESSION {
        return Err("ClearKey JWK Set exceeded maximum key count");
    }
    let mut out = Vec::with_capacity(jwk_set.keys.len());
    for entry in jwk_set.keys {
        if entry.kty != "oct" {
            return Err("ClearKey JWK `kty` must be \"oct\"");
        }
        let kid = decode_base64url_16(&entry.kid)?;
        let key = decode_base64url_16(&entry.k)?;
        out.push((kid, key));
    }
    Ok(out)
}

fn decode_base64url_16(input: &str) -> Result<[u8; 16], &'static str> {
    let trimmed = input.trim_end_matches('=');
    if trimmed.len() != 22 {
        return Err("ClearKey JWK base64url field must encode exactly 16 bytes");
    }
    let mut out = Vec::with_capacity(16);
    let mut buf = 0u32;
    let mut bits = 0u8;
    for byte in trimmed.bytes() {
        let val = match byte {
            b'A'..=b'Z' => u32::from(byte - b'A'),
            b'a'..=b'z' => u32::from(byte - b'a' + 26),
            b'0'..=b'9' => u32::from(byte - b'0' + 52),
            b'-' => 62,
            b'_' => 63,
            _ => return Err("invalid base64url character in ClearKey JWK"),
        };
        buf = (buf << 6) | val;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push(((buf >> bits) & 0xFF) as u8);
        }
    }
    out.try_into()
        .map_err(|_| "ClearKey JWK base64url field must encode exactly 16 bytes")
}

/// Apply pure-Rust AES-128-CTR keystream XOR in place for W3C ClearKey CENC decryption.
#[cfg_attr(not(test), allow(dead_code))]
pub(crate) fn decrypt_clearkey_cenc(key: &[u8; 16], iv: &[u8; 16], data: &mut [u8]) {
    let round_keys = aes128_cenc::expand_key(key);
    let mut counter = *iv;
    for chunk in data.chunks_mut(16) {
        let keystream = aes128_cenc::encrypt_block(&round_keys, &counter);
        for (dst, ks) in chunk.iter_mut().zip(keystream.iter()) {
            *dst ^= *ks;
        }
        aes128_cenc::increment_be128(&mut counter);
    }
}

#[cfg_attr(not(test), allow(dead_code))]
mod aes128_cenc {
    pub(super) fn increment_be128(counter: &mut [u8; 16]) {
        for byte in counter.iter_mut().rev() {
            let (next, carry) = byte.overflowing_add(1);
            *byte = next;
            if !carry {
                break;
            }
        }
    }

    const SBOX: [u8; 256] = [
        0x63, 0x7c, 0x77, 0x7b, 0xf2, 0x6b, 0x6f, 0xc5, 0x30, 0x01, 0x67, 0x2b, 0xfe, 0xd7, 0xab,
        0x76, 0xca, 0x82, 0xc9, 0x7d, 0xfa, 0x59, 0x47, 0xf0, 0xad, 0xd4, 0xa2, 0xaf, 0x9c, 0xa4,
        0x72, 0xc0, 0xb7, 0xfd, 0x93, 0x26, 0x36, 0x3f, 0xf7, 0xcc, 0x34, 0xa5, 0xe5, 0xf1, 0x71,
        0xd8, 0x31, 0x15, 0x04, 0xc7, 0x23, 0xc3, 0x18, 0x96, 0x05, 0x9a, 0x07, 0x12, 0x80, 0xe2,
        0xeb, 0x27, 0xb2, 0x75, 0x09, 0x83, 0x2c, 0x1a, 0x1b, 0x6e, 0x5a, 0xa0, 0x52, 0x3b, 0xd6,
        0xb3, 0x29, 0xe3, 0x2f, 0x84, 0x53, 0xd1, 0x00, 0xed, 0x20, 0xfc, 0xb1, 0x5b, 0x6a, 0xcb,
        0xbe, 0x39, 0x4a, 0x4c, 0x58, 0xcf, 0xd0, 0xef, 0xaa, 0xfb, 0x43, 0x4d, 0x33, 0x85, 0x45,
        0xf9, 0x02, 0x7f, 0x50, 0x3c, 0x9f, 0xa8, 0x51, 0xa3, 0x40, 0x8f, 0x92, 0x9d, 0x38, 0xf5,
        0xbc, 0xb6, 0xda, 0x21, 0x10, 0xff, 0xf3, 0xd2, 0xcd, 0x0c, 0x13, 0xec, 0x5f, 0x97, 0x44,
        0x17, 0xc4, 0xa7, 0x7e, 0x3d, 0x64, 0x5d, 0x19, 0x73, 0x60, 0x81, 0x4f, 0xdc, 0x22, 0x2a,
        0x90, 0x88, 0x46, 0xee, 0xb8, 0x14, 0xde, 0x5e, 0x0b, 0xdb, 0xe0, 0x32, 0x3a, 0x0a, 0x49,
        0x06, 0x24, 0x5c, 0xc2, 0xd3, 0xac, 0x62, 0x91, 0x95, 0xe4, 0x79, 0xe7, 0xc8, 0x37, 0x6d,
        0x8d, 0xd5, 0x4e, 0xa9, 0x6c, 0x56, 0xf4, 0xea, 0x65, 0x7a, 0xae, 0x08, 0xba, 0x78, 0x25,
        0x2e, 0x1c, 0xa6, 0xb4, 0xc6, 0xe8, 0xdd, 0x74, 0x1f, 0x4b, 0xbd, 0x8b, 0x8a, 0x70, 0x3e,
        0xb5, 0x66, 0x48, 0x03, 0xf6, 0x0e, 0x61, 0x35, 0x57, 0xb9, 0x86, 0xc1, 0x1d, 0x9e, 0xe1,
        0xf8, 0x98, 0x11, 0x69, 0xd9, 0x8e, 0x94, 0x9b, 0x1e, 0x87, 0xe9, 0xce, 0x55, 0x28, 0xdf,
        0x8c, 0xa1, 0x89, 0x0d, 0xbf, 0xe6, 0x42, 0x68, 0x41, 0x99, 0x2d, 0x0f, 0xb0, 0x54, 0xbb,
        0x16,
    ];

    const RCON: [u8; 10] = [0x01, 0x02, 0x04, 0x08, 0x10, 0x20, 0x40, 0x80, 0x1b, 0x36];

    pub(super) fn expand_key(key: &[u8; 16]) -> [[u8; 16]; 11] {
        let mut round_keys = [[0u8; 16]; 11];
        round_keys[0] = *key;
        for round in 1..=10 {
            let prev = round_keys[round - 1];
            let mut next = [0u8; 16];
            let temp = [
                SBOX[usize::from(prev[13])] ^ RCON[round - 1],
                SBOX[usize::from(prev[14])],
                SBOX[usize::from(prev[15])],
                SBOX[usize::from(prev[12])],
            ];
            for i in 0..4 {
                next[i] = prev[i] ^ temp[i];
            }
            for i in 4..16 {
                next[i] = prev[i] ^ next[i - 4];
            }
            round_keys[round] = next;
        }
        round_keys
    }

    pub(super) fn encrypt_block(round_keys: &[[u8; 16]; 11], input: &[u8; 16]) -> [u8; 16] {
        let mut state = *input;
        add_round_key(&mut state, &round_keys[0]);
        for rk in &round_keys[1..10] {
            sub_bytes(&mut state);
            shift_rows(&mut state);
            mix_columns(&mut state);
            add_round_key(&mut state, rk);
        }
        sub_bytes(&mut state);
        shift_rows(&mut state);
        add_round_key(&mut state, &round_keys[10]);
        state
    }

    fn add_round_key(state: &mut [u8; 16], round_key: &[u8; 16]) {
        for (s, k) in state.iter_mut().zip(round_key.iter()) {
            *s ^= *k;
        }
    }

    fn sub_bytes(state: &mut [u8; 16]) {
        for s in state.iter_mut() {
            *s = SBOX[usize::from(*s)];
        }
    }

    fn shift_rows(state: &mut [u8; 16]) {
        let s = *state;
        state[1] = s[5];
        state[5] = s[9];
        state[9] = s[13];
        state[13] = s[1];

        state[2] = s[10];
        state[6] = s[14];
        state[10] = s[2];
        state[14] = s[6];

        state[3] = s[15];
        state[7] = s[3];
        state[11] = s[7];
        state[15] = s[11];
    }

    fn xtime(b: u8) -> u8 {
        let shifted = b << 1;
        if (b & 0x80) != 0 {
            shifted ^ 0x1b
        } else {
            shifted
        }
    }

    fn mix_columns(state: &mut [u8; 16]) {
        for col in state.as_chunks_mut::<4>().0 {
            let (a0, a1, a2, a3) = (col[0], col[1], col[2], col[3]);
            let t = a0 ^ a1 ^ a2 ^ a3;
            col[0] ^= t ^ xtime(a0 ^ a1);
            col[1] ^= t ^ xtime(a1 ^ a2);
            col[2] ^= t ^ xtime(a2 ^ a3);
            col[3] ^= t ^ xtime(a3 ^ a0);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::collections::HashMap;
    use std::rc::Rc;

    use ecmar::Realm;

    use super::decrypt_clearkey_cenc;
    use crate::dom::parse_html_chunked;
    use crate::js::dom_bridge::{DomBridgeState, install_dom_globals};
    use crate::js::ecmar_rt::make_vm_config;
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

    fn make_eme_realm() -> Realm {
        let dom = parse_html_chunked("<!doctype html><html><body></body></html>");
        let state = Rc::new(RefCell::new(DomBridgeState::new(
            dom,
            JsLimits::default(),
            Some("https://example.com/".to_owned()),
            FetchCacheMap::default(),
            HashMap::new(),
            HashMap::new(),
        )));
        let mut realm = Realm::with_config(make_vm_config(JsLimits::default())).unwrap();
        let _window = install_dom_globals(realm.vm_mut(), Rc::clone(&state)).unwrap();
        realm
    }

    #[test]
    fn clearkey_jwk_license_parsing_and_key_statuses() {
        let mut realm = make_eme_realm();
        let js = r#"
            var enc = function(s) {
                var a = new Uint8Array(s.length);
                for (var i = 0; i < s.length; i++) a[i] = s.charCodeAt(i);
                return a;
            };
            var status = 'pending';
            var rejected = [];
            navigator.requestMediaKeySystemAccess('org.w3.clearkey', [{ initDataTypes: ['cenc'] }])
                .then(function(access) { return access.createMediaKeys(); })
                .then(function(keys) {
                    var session = keys.createSession();
                    return session.generateRequest('cenc', new Uint8Array([1, 2, 3, 4]))
                        .then(function() {
                            var badJson = enc('not-json');
                            return session.update(badJson).then(
                                function() { throw new Error('bad json must reject'); },
                                function(e) { rejected.push(e.name); }
                            );
                        })
                        .then(function() {
                            var shortKey = enc('{"keys":[{"kty":"oct","kid":"AAEC","k":"EBESExQVFhcYGRobHB0eHw"}]}');
                            return session.update(shortKey).then(
                                function() { throw new Error('short kid must reject'); },
                                function(e) { rejected.push(e.name); }
                            );
                        })
                        .then(function() {
                            var valid = enc('{"keys":[{"kty":"oct","kid":"AAECAwQFBgcICQoLDA0ODw","k":"EBESExQVFhcYGRobHB0eHw"}]}');
                            return session.update(valid);
                        })
                        .then(function() {
                            var kid = new Uint8Array([0,1,2,3,4,5,6,7,8,9,10,11,12,13,14,15]);
                            var other = new Uint8Array([15,14,13,12,11,10,9,8,7,6,5,4,3,2,1,0]);
                            if (session.keyStatuses.size !== 1) {
                                throw new Error('expected size 1, got ' + session.keyStatuses.size);
                            }
                            if (!session.keyStatuses.has(kid)) {
                                throw new Error('expected has(kid) true');
                            }
                            if (session.keyStatuses.get(kid) !== 'usable') {
                                throw new Error('expected usable, got ' + session.keyStatuses.get(kid));
                            }
                            if (session.keyStatuses.has(other)) {
                                throw new Error('expected has(other) false');
                            }
                            if (session.keyStatuses.get(other) !== undefined) {
                                throw new Error('expected undefined for unknown kid');
                            }
                            status = 'ok:' + rejected.join(',');
                        });
                });
        "#;
        realm.eval(js).unwrap();
        realm.drain_microtasks().unwrap();
        let val = realm.eval("status").unwrap();
        assert_eq!(realm.format_value(val), "ok:TypeError,TypeError");
    }

    #[test]
    fn aes128_ctr_cenc_round_trip_decryption() {
        let key: [u8; 16] = [
            0x2b, 0x7e, 0x15, 0x16, 0x28, 0xae, 0xd2, 0xa6, 0xab, 0xf7, 0x15, 0x88, 0x09, 0xcf,
            0x4f, 0x3c,
        ];
        let iv: [u8; 16] = [
            0xf0, 0xf1, 0xf2, 0xf3, 0xf4, 0xf5, 0xf6, 0xf7, 0xf8, 0xf9, 0xfa, 0xfb, 0xfc, 0xfd,
            0xfe, 0xff,
        ];
        let plaintext = b"ClearKey AES-128-CTR CENC sample across multiple blocks!";
        let mut buf = plaintext.to_vec();
        decrypt_clearkey_cenc(&key, &iv, &mut buf);
        assert_ne!(buf.as_slice(), plaintext);
        decrypt_clearkey_cenc(&key, &iv, &mut buf);
        assert_eq!(buf.as_slice(), plaintext);
    }
}
