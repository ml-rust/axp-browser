//! HTML-standard cross-origin `WindowProxy` and `Location` access enforcement.

use std::any::Any;

use ecmar::heap::{HeapObject, JsProxy};
use ecmar::value::HeapKind;
use ecmar::{EcmaResult, Handle, HostData, JsValue, Vm};

use crate::js::dom_bridge::with_bridge;
use crate::js::ecmar_rt::{
    alloc_array, alloc_object, arg, arg_str, define_stateless_method, get_this_data,
    install_host_data_object, js_bool, js_num, js_str, js_undef, set_prop, throw_dom_exception,
};
use crate::js::iframe::{
    child_window_store, get_or_create_child_window, is_iframe_tag, navigate_child_iframe,
    resolve_child_doc_id,
};
use crate::js::iframe_nav::wrap_frame_window_proxy;
use crate::js::location::{compute_next_href, validate_script_navigation_url};

const CROSS_ORIGIN_WINDOW_GET_KEYS: &[&str] = &[
    "postMessage",
    "close",
    "focus",
    "blur",
    "closed",
    "frames",
    "length",
    "opener",
    "parent",
    "self",
    "top",
    "window",
    "location",
];

#[derive(Clone, Copy)]
struct CrossOriginLocationTarget {
    target_doc_id: Option<u32>,
    target_win: Handle,
}

impl HostData for CrossOriginLocationTarget {
    fn as_any(&self) -> &dyn Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }

    fn trace(&self, visitor: &mut dyn FnMut(JsValue)) {
        visitor(JsValue::from_handle(self.target_win));
    }
}

/// Return `true` when the currently executing document is cross-origin with `target_doc_id`.
pub(crate) fn is_cross_origin_target(vm: &Vm, target_doc_id: Option<u32>) -> bool {
    !with_bridge(vm, |st| {
        st.is_same_origin_docs(st.active_doc, target_doc_id)
    })
    .unwrap_or(false)
}

/// Return `Some(target_doc_id)` when `val` is a cross-origin `Location` proxy for a cross-origin frame.
pub(crate) fn is_cross_origin_location_proxy(vm: &Vm, val: JsValue) -> Option<Option<u32>> {
    let h = val.as_handle()?;
    let handler_h = vm.heap.proxy(h)?.handler.as_handle()?;
    let data = vm.host_data::<CrossOriginLocationTarget>(handler_h)?;
    is_cross_origin_target(vm, data.target_doc_id).then_some(data.target_doc_id)
}

/// Throw a `DOMException("SecurityError")` for blocked cross-origin frame access.
pub(crate) fn throw_cross_origin_security_error(
    vm: &mut Vm,
    target_doc_id: Option<u32>,
    prop: &str,
) -> ecmar::EcmaError {
    let (src_origin, dst_origin) = with_bridge(vm, |st| {
        (
            st.active_document_origin(),
            st.document_origin_for(target_doc_id),
        )
    })
    .unwrap_or_else(|_| ("null".to_owned(), "null".to_owned()));
    throw_dom_exception(
        vm,
        "SecurityError",
        &format!(
            "Blocked a frame with origin \"{src_origin}\" from accessing a cross-origin frame (origin \"{dst_origin}\", property \"{prop}\")."
        ),
    )
}

/// Return `true` when `key` is a cross-origin-safe well-known symbol
/// (`Symbol.toStringTag`, `Symbol.hasInstance`, or `Symbol.isConcatSpreadable`).
pub(crate) fn is_allowed_cross_origin_symbol(vm: &mut Vm, key: JsValue) -> bool {
    let Some(key_h) = key.as_handle().filter(|h| h.kind() == HeapKind::Symbol) else {
        return false;
    };
    let Some(sym_ctor) = vm.get_global("Symbol") else {
        return false;
    };
    for name in ["toStringTag", "hasInstance", "isConcatSpreadable"] {
        if let Ok(val) = vm.get_property(sym_ctor, name)
            && val.as_handle() == Some(key_h)
        {
            return true;
        }
    }
    false
}

/// Return `true` when cross-origin property access must return `undefined`/`false` without throwing.
pub(crate) fn is_cross_origin_silent_key(vm: &mut Vm, key_val: JsValue, key_str: &str) -> bool {
    key_str == "then" || is_allowed_cross_origin_symbol(vm, key_val)
}

/// Parse an ASCII decimal frame index.
pub(crate) fn parse_frame_index(key: &str) -> Option<usize> {
    if key.is_empty() || !key.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    key.parse::<usize>().ok()
}

/// Return `true` when `key` is an allowed cross-origin property or valid frame index on `WindowProxy`.
pub(crate) fn is_allowed_cross_origin_window_key(
    vm: &Vm,
    target_doc_id: Option<u32>,
    key: &str,
) -> bool {
    if CROSS_ORIGIN_WINDOW_GET_KEYS.contains(&key) {
        return true;
    }
    if let Some(idx) = parse_frame_index(key) {
        return idx < connected_iframe_count(vm, target_doc_id).unwrap_or(0);
    }
    false
}

/// Allocate a fresh data property descriptor object.
pub(crate) fn make_data_desc(
    vm: &mut Vm,
    value: JsValue,
    writable: bool,
    enumerable: bool,
    configurable: bool,
) -> EcmaResult<JsValue> {
    let desc = alloc_object(vm)?;
    set_prop(vm, desc, "value", value)?;
    set_prop(vm, desc, "writable", js_bool(writable))?;
    set_prop(vm, desc, "enumerable", js_bool(enumerable))?;
    set_prop(vm, desc, "configurable", js_bool(configurable))?;
    Ok(JsValue::from_handle(desc))
}

/// Allocate a fresh accessor property descriptor object.
pub(crate) fn make_accessor_desc(
    vm: &mut Vm,
    get: JsValue,
    set: JsValue,
    enumerable: bool,
    configurable: bool,
) -> EcmaResult<JsValue> {
    let desc = alloc_object(vm)?;
    set_prop(vm, desc, "get", get)?;
    set_prop(vm, desc, "set", set)?;
    set_prop(vm, desc, "enumerable", js_bool(enumerable))?;
    set_prop(vm, desc, "configurable", js_bool(configurable))?;
    Ok(JsValue::from_handle(desc))
}

/// Resolve the live target `window` handle for `target_doc_id`, falling back to `fallback`.
fn live_window_handle(vm: &Vm, target_doc_id: Option<u32>, fallback: Handle) -> Handle {
    if let Some(doc_id) = target_doc_id
        && let Some(store) = child_window_store(vm)
        && let Some(&(_, win_h)) = store.windows.get(&doc_id)
    {
        return win_h;
    }
    fallback
}

/// Navigate `target_doc_id` from a cross-origin `location = url`, `location.href = url`, or `location.replace(url)`.
pub(crate) fn navigate_target_window_location(
    vm: &mut Vm,
    target_doc_id: Option<u32>,
    target_win: Handle,
    raw_url: String,
    replace: bool,
) -> EcmaResult<()> {
    let caller_base = with_bridge(vm, |st| {
        st.document_base_url_for(st.active_doc)
            .unwrap_or("about:blank")
            .to_owned()
    })?;
    let next = compute_next_href(&caller_base, raw_url);
    let Some(valid) = validate_script_navigation_url(&caller_base, &next) else {
        return Ok(());
    };
    if target_doc_id.is_some() {
        navigate_child_iframe(vm, JsValue::from_handle(target_win), &valid)?;
    } else {
        crate::js::location::record_pending_navigation(vm, valid, replace);
    }
    Ok(())
}

/// Allocate a fresh host `postMessage` function bound to `(target_doc_id, target_win)`.
pub(crate) fn make_cross_origin_post_message_fn(
    vm: &mut Vm,
    target_doc_id: Option<u32>,
    target_win: Handle,
) -> EcmaResult<JsValue> {
    vm.alloc_host_method(Box::new(move |vm, _this, call_args| {
        let win_h = live_window_handle(vm, target_doc_id, target_win);
        crate::js::post_message::window_post_message(vm, JsValue::from_handle(win_h), call_args)
    }))
}

/// Return the cross-origin-allowed value (or fresh calling-frame host function) for `key` on `WindowProxy`.
pub(crate) fn cross_origin_window_get_value(
    vm: &mut Vm,
    target_doc_id: Option<u32>,
    target_win: Handle,
    receiver: JsValue,
    key: &str,
) -> EcmaResult<JsValue> {
    match key {
        "location" => make_cross_origin_location_proxy(vm, target_doc_id, target_win),
        "closed" => {
            let is_closed = target_doc_id.is_some_and(|id| {
                with_bridge(vm, |st| !st.child_frames.contains_key(&id)).unwrap_or(true)
            });
            Ok(js_bool(is_closed))
        }
        "close" | "focus" | "blur" => vm.alloc_stateless_method(cross_origin_noop_fn),
        "postMessage" => make_cross_origin_post_message_fn(vm, target_doc_id, target_win),
        "window" | "self" | "frames" => {
            if receiver.is_undefined() {
                wrap_frame_window_proxy(vm, target_win, target_doc_id)
            } else {
                Ok(receiver)
            }
        }
        "parent" | "top" if target_doc_id.is_none() => {
            if receiver.is_undefined() {
                wrap_frame_window_proxy(vm, target_win, target_doc_id)
            } else {
                Ok(receiver)
            }
        }
        "parent" | "top" => vm.get_property(JsValue::from_handle(target_win), key),
        "length" => Ok(js_num(connected_iframe_count(vm, target_doc_id)? as f64)),
        "opener" => {
            let val = vm.get_property(JsValue::from_handle(target_win), "opener")?;
            Ok(if val.is_undefined() {
                JsValue::null()
            } else {
                val
            })
        }
        other => match parse_frame_index(other) {
            Some(idx) => connected_iframe_window_at(vm, target_doc_id, idx),
            None => Err(throw_cross_origin_security_error(vm, target_doc_id, other)),
        },
    }
}

/// Build a fresh accessor descriptor for cross-origin `WindowProxy.location`.
pub(crate) fn make_cross_origin_window_location_desc(
    vm: &mut Vm,
    target_doc_id: Option<u32>,
    target_win: Handle,
) -> EcmaResult<JsValue> {
    let getter = vm.alloc_host_method(Box::new(move |vm, _this, _args| {
        let win_h = live_window_handle(vm, target_doc_id, target_win);
        make_cross_origin_location_proxy(vm, target_doc_id, win_h)
    }))?;
    let setter = vm.alloc_host_method(Box::new(move |vm, _this, args| {
        let raw = arg_str(vm, args, 0);
        let win_h = live_window_handle(vm, target_doc_id, target_win);
        navigate_target_window_location(vm, target_doc_id, win_h, raw, false)?;
        Ok(js_undef())
    }))?;
    make_accessor_desc(vm, getter, setter, false, true)
}

/// Build a cross-origin restricted `Location` proxy allowing ONLY `href` assignment and `replace(url)`.
pub(crate) fn make_cross_origin_location_proxy(
    vm: &mut Vm,
    target_doc_id: Option<u32>,
    target_win: Handle,
) -> EcmaResult<JsValue> {
    let target_obj = vm.heap.alloc_object(vm.object_proto())?;
    let data = CrossOriginLocationTarget {
        target_doc_id,
        target_win,
    };
    let handler = install_host_data_object(vm, vm.object_proto(), data)?;
    define_stateless_method(vm, handler, "get", cross_origin_loc_get)?;
    define_stateless_method(vm, handler, "set", cross_origin_loc_set)?;
    define_stateless_method(vm, handler, "has", cross_origin_loc_has)?;
    define_stateless_method(
        vm,
        handler,
        "getOwnPropertyDescriptor",
        cross_origin_loc_get_own_desc,
    )?;
    define_stateless_method(vm, handler, "defineProperty", cross_origin_loc_deny)?;
    define_stateless_method(vm, handler, "deleteProperty", cross_origin_loc_deny)?;
    define_stateless_method(vm, handler, "getPrototypeOf", cross_origin_loc_get_proto)?;
    define_stateless_method(vm, handler, "setPrototypeOf", cross_origin_loc_set_proto)?;
    define_stateless_method(vm, handler, "isExtensible", cross_origin_loc_is_extensible)?;
    define_stateless_method(
        vm,
        handler,
        "preventExtensions",
        cross_origin_loc_prevent_extensions,
    )?;
    define_stateless_method(vm, handler, "ownKeys", cross_origin_loc_own_keys)?;
    let proxy = vm.heap.alloc(HeapObject::Proxy(JsProxy {
        target: JsValue::from_handle(target_obj),
        handler: JsValue::from_handle(handler),
        revoked: false,
        callable: false,
        private_bag: None,
    }))?;
    Ok(JsValue::from_handle(proxy))
}

fn make_loc_replace_fn(vm: &mut Vm, data: CrossOriginLocationTarget) -> EcmaResult<JsValue> {
    vm.alloc_host_method(Box::new(move |vm, _this, call_args| {
        let raw = arg_str(vm, call_args, 0);
        let win_h = live_window_handle(vm, data.target_doc_id, data.target_win);
        navigate_target_window_location(vm, data.target_doc_id, win_h, raw, true)?;
        Ok(js_undef())
    }))
}

fn cross_origin_loc_get(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let Some(data) = get_this_data::<CrossOriginLocationTarget>(vm, this).copied() else {
        return Ok(js_undef());
    };
    let key_val = arg(args, 1);
    let key = arg_str(vm, args, 1);
    if is_cross_origin_silent_key(vm, key_val, &key) {
        return Ok(js_undef());
    }
    if key == "replace" {
        return make_loc_replace_fn(vm, data);
    }
    Err(throw_cross_origin_security_error(
        vm,
        data.target_doc_id,
        &format!("location.{key}"),
    ))
}

fn cross_origin_loc_get_own_desc(
    vm: &mut Vm,
    this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    let Some(data) = get_this_data::<CrossOriginLocationTarget>(vm, this).copied() else {
        return Ok(js_undef());
    };
    let key_val = arg(args, 1);
    let key = arg_str(vm, args, 1);
    if is_cross_origin_silent_key(vm, key_val, &key) {
        return Ok(js_undef());
    }
    match key.as_str() {
        "href" => {
            let setter = vm.alloc_host_method(Box::new(move |vm, _this, call_args| {
                let raw = arg_str(vm, call_args, 0);
                let win_h = live_window_handle(vm, data.target_doc_id, data.target_win);
                navigate_target_window_location(vm, data.target_doc_id, win_h, raw, false)?;
                Ok(js_undef())
            }))?;
            make_accessor_desc(vm, js_undef(), setter, false, true)
        }
        "replace" => {
            let f = make_loc_replace_fn(vm, data)?;
            make_data_desc(vm, f, false, false, true)
        }
        _ => Err(throw_cross_origin_security_error(
            vm,
            data.target_doc_id,
            &format!("location.{key}"),
        )),
    }
}

fn cross_origin_loc_set(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let Some(data) = get_this_data::<CrossOriginLocationTarget>(vm, this).copied() else {
        return Ok(js_bool(false));
    };
    let key = arg_str(vm, args, 1);
    if key == "href" {
        let raw = arg_str(vm, args, 2);
        let win_h = live_window_handle(vm, data.target_doc_id, data.target_win);
        navigate_target_window_location(vm, data.target_doc_id, win_h, raw, false)?;
        return Ok(js_bool(true));
    }
    Err(throw_cross_origin_security_error(
        vm,
        data.target_doc_id,
        &format!("location.{key}"),
    ))
}

fn cross_origin_loc_has(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let Some(data) = get_this_data::<CrossOriginLocationTarget>(vm, this).copied() else {
        return Ok(js_bool(false));
    };
    let key_val = arg(args, 1);
    let key = arg_str(vm, args, 1);
    if is_cross_origin_silent_key(vm, key_val, &key) {
        return Ok(js_bool(false));
    }
    if matches!(key.as_str(), "href" | "replace") {
        return Ok(js_bool(true));
    }
    Err(throw_cross_origin_security_error(
        vm,
        data.target_doc_id,
        &format!("location.{key}"),
    ))
}

fn cross_origin_loc_deny(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let target_doc_id =
        get_this_data::<CrossOriginLocationTarget>(vm, this).and_then(|d| d.target_doc_id);
    let key = arg_str(vm, args, 1);
    Err(throw_cross_origin_security_error(
        vm,
        target_doc_id,
        &format!("location.{key}"),
    ))
}

fn cross_origin_loc_get_proto(
    _vm: &mut Vm,
    _this: JsValue,
    _args: &[JsValue],
) -> EcmaResult<JsValue> {
    Ok(JsValue::null())
}

fn cross_origin_loc_set_proto(
    _vm: &mut Vm,
    _this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    Ok(js_bool(arg(args, 1).is_null()))
}

fn cross_origin_loc_is_extensible(
    _vm: &mut Vm,
    _this: JsValue,
    _args: &[JsValue],
) -> EcmaResult<JsValue> {
    Ok(js_bool(true))
}

fn cross_origin_loc_prevent_extensions(
    _vm: &mut Vm,
    _this: JsValue,
    _args: &[JsValue],
) -> EcmaResult<JsValue> {
    Ok(js_bool(false))
}

fn cross_origin_loc_own_keys(
    vm: &mut Vm,
    _this: JsValue,
    _args: &[JsValue],
) -> EcmaResult<JsValue> {
    let k1 = js_str(vm, "href")?;
    let k2 = js_str(vm, "replace")?;
    Ok(JsValue::from_handle(alloc_array(vm, vec![k1, k2])?))
}

/// Build the cross-origin allowed `ownKeys` array for a `WindowProxy`.
pub(crate) fn cross_origin_window_own_keys(
    vm: &mut Vm,
    target_doc_id: Option<u32>,
) -> EcmaResult<JsValue> {
    let count = connected_iframe_count(vm, target_doc_id)?;
    let mut keys = Vec::with_capacity(CROSS_ORIGIN_WINDOW_GET_KEYS.len() + count);
    for idx in 0..count {
        keys.push(js_str(vm, &idx.to_string())?);
    }
    for &k in CROSS_ORIGIN_WINDOW_GET_KEYS {
        keys.push(js_str(vm, k)?);
    }
    Ok(JsValue::from_handle(alloc_array(vm, keys)?))
}

/// No-op handler for cross-origin-allowed `Window.prototype.{close,focus,blur}`.
pub(crate) fn cross_origin_noop_fn(
    _vm: &mut Vm,
    _this: JsValue,
    _args: &[JsValue],
) -> EcmaResult<JsValue> {
    Ok(js_undef())
}

/// Count connected `<iframe>` elements inside `doc_id` (used for `window.length` / `frames.length`).
pub(crate) fn connected_iframe_count(vm: &Vm, doc_id: Option<u32>) -> EcmaResult<usize> {
    with_bridge(vm, |st| {
        let Some(dom) = st.dom_for(doc_id) else {
            return 0;
        };
        dom.iter_slots()
            .filter(|s| s.tag().is_some_and(is_iframe_tag) && dom.is_connected(s.slot_index))
            .count()
    })
}

/// Return the `WindowProxy` for the `index`-th connected `<iframe>` inside `doc_id`, or `undefined`.
pub(crate) fn connected_iframe_window_at(
    vm: &mut Vm,
    doc_id: Option<u32>,
    index: usize,
) -> EcmaResult<JsValue> {
    let target = with_bridge(vm, |st| {
        let dom = st.dom_for(doc_id)?;
        dom.iter_slots()
            .filter(|s| s.tag().is_some_and(is_iframe_tag) && dom.is_connected(s.slot_index))
            .nth(index)
            .map(|s| (s.slot_index, s.generation))
    })?;
    let Some((slot, generation)) = target else {
        return Ok(js_undef());
    };
    let child_doc_id = resolve_child_doc_id(vm, doc_id, slot);
    let win = get_or_create_child_window(vm, child_doc_id, generation)?;
    wrap_frame_window_proxy(vm, win, Some(child_doc_id))
}
