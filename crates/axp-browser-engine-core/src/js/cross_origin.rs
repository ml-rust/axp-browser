//! HTML-standard cross-origin `WindowProxy` and `Location` access enforcement.

use std::any::Any;

use ecmar::heap::{HeapObject, JsProxy};
use ecmar::{EcmaResult, Handle, HostData, JsValue, Vm};

use crate::js::dom_bridge::with_bridge;
use crate::js::ecmar_rt::{
    alloc_array, arg_str, define_stateless_method, get_this_data, install_host_data_object,
    js_bool, js_str, js_undef, set_prop, throw_dom_exception,
};
use crate::js::iframe::{
    get_or_create_child_window, is_iframe_tag, navigate_child_iframe, resolve_child_doc_id,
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

/// Return `true` when `key` is permitted for cross-origin GET on `WindowProxy` per HTML spec.
pub(crate) fn is_allowed_cross_origin_window_get(key: &str) -> bool {
    CROSS_ORIGIN_WINDOW_GET_KEYS.contains(&key)
        || key == "then"
        || (!key.is_empty() && key.bytes().all(|b| b.is_ascii_digit()))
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
    define_stateless_method(vm, handler, "deleteProperty", cross_origin_loc_deny)?;
    define_stateless_method(vm, handler, "ownKeys", cross_origin_loc_own_keys)?;
    let proxy = vm.heap.alloc(HeapObject::Proxy(JsProxy {
        target: JsValue::from_handle(target_obj),
        handler: JsValue::from_handle(handler),
        revoked: false,
        callable: false,
    }))?;
    Ok(JsValue::from_handle(proxy))
}

fn cross_origin_loc_get(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let Some(data) = get_this_data::<CrossOriginLocationTarget>(vm, this).copied() else {
        return Ok(js_undef());
    };
    let key = arg_str(vm, args, 1);
    if key == "replace" {
        let holder = install_host_data_object(vm, vm.object_proto(), data)?;
        let f = vm.alloc_host_method(Box::new(move |vm, _this, call_args| {
            let raw = arg_str(vm, call_args, 0);
            navigate_target_window_location(vm, data.target_doc_id, data.target_win, raw, true)?;
            Ok(js_undef())
        }))?;
        let _ = set_prop(vm, holder, "replace", f);
        return Ok(f);
    }
    if key == "then" {
        return Ok(js_undef());
    }
    Err(throw_cross_origin_security_error(
        vm,
        data.target_doc_id,
        &format!("location.{key}"),
    ))
}

fn cross_origin_loc_set(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let Some(data) = get_this_data::<CrossOriginLocationTarget>(vm, this).copied() else {
        return Ok(js_bool(false));
    };
    let key = arg_str(vm, args, 1);
    if key == "href" {
        let raw = arg_str(vm, args, 2);
        navigate_target_window_location(vm, data.target_doc_id, data.target_win, raw, false)?;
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
    let key = arg_str(vm, args, 1);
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
pub(crate) fn cross_origin_window_own_keys(vm: &mut Vm) -> EcmaResult<JsValue> {
    let mut keys = Vec::with_capacity(CROSS_ORIGIN_WINDOW_GET_KEYS.len());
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
