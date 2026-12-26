//! Standard `navigator` and `window` members:
//! - `navigator`: `languages`, `cookieEnabled`, `product`, `maxTouchPoints`,
//!   `webdriver`, `plugins`, `mimeTypes`, `sendBeacon`.
//! - `window`: `reportError`, `ImageData`, `DOMRect`, `StyleSheet`, `TreeWalker`,
//!   `TextDecoderStream`, `ToggleEvent`.

use axp_browser_ipc::WireCredentialsMode;
use ecmar::heap::TypedArrayKind;
use ecmar::{EcmaResult, Handle, JsValue, Vm};

use crate::canvas2d::{MAX_CANVAS_BYTES, MAX_CANVAS_DIM};
use crate::js::dom_bridge::{JsPendingFetch, with_bridge};
use crate::js::dom_constructors::dispatch_window_event_obj;
use crate::js::ecmar_rt::{
    alloc_array, alloc_object, arg, arg_str, define_accessor, define_method, define_readonly_prop,
    get_prop, js_bool, js_null, js_num, js_str, js_undef, range_error, set_prop,
    throw_dom_exception, type_error,
};
use crate::js::http_cache::{FetchCacheMode, next_fetch_request_id};

/// Construct an instance of a JS constructor via `Reflect.construct`.
pub(super) fn construct_js(vm: &mut Vm, ctor: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    if let Some(reflect) = vm.get_global("Reflect")
        && let Some(rh) = reflect.as_handle()
        && let Ok(construct_fn) = get_prop(vm, rh, "construct")
    {
        let arr = alloc_array(vm, args.to_vec())?;
        return vm.call_value(construct_fn, reflect, &[ctor, JsValue::from_handle(arr)]);
    }
    vm.call_value(ctor, js_undef(), args)
}

const MAX_PENDING_FETCHES: usize = 256;

/// Install standard `navigator` and `window` members.
pub(super) fn install_nav_window_std_members(vm: &mut Vm, window: Handle) -> EcmaResult<()> {
    install_navigator_std_members(vm, window)?;
    install_window_std_members(vm, window)?;
    Ok(())
}

fn ensure_navigator(vm: &mut Vm, window: Handle) -> EcmaResult<Handle> {
    if let Ok(existing) = get_prop(vm, window, "navigator")
        && let Some(h) = existing.as_handle()
    {
        return Ok(h);
    }
    let nav = alloc_object(vm)?;
    let nv = JsValue::from_handle(nav);
    set_prop(vm, window, "navigator", nv)?;
    vm.set_global("navigator", nv);
    Ok(nav)
}

fn install_interface_stub_ctor(
    vm: &mut Vm,
    window: Handle,
    name: &str,
    parent_proto: Option<Handle>,
) -> EcmaResult<Handle> {
    let (ctor, proto) =
        vm.create_constructor(Box::new(|_, _, _| Err(type_error("Illegal constructor"))))?;
    if let Some(pp) = parent_proto
        && let Some(mut obj) = vm.heap.obj_mut(proto)
    {
        obj.set_proto(Some(pp));
    }
    let val = JsValue::from_handle(ctor);
    crate::js::ecmar_rt::define_ctor_meta(vm, ctor, name, 0)?;
    crate::js::ecmar_rt::define_to_string_tag(vm, proto, name)?;
    set_prop(vm, window, name, val)?;
    vm.set_global(name, val);
    Ok(proto)
}

fn alloc_empty_named_list(vm: &mut Vm, proto: Option<Handle>) -> EcmaResult<Handle> {
    let obj = crate::js::ecmar_rt::alloc_object_with_proto(vm, proto)?;
    define_readonly_prop(vm, obj, "length", js_num(0.0))?;
    define_method(vm, obj, "item", Box::new(|_, _, _| Ok(js_null())))?;
    define_method(vm, obj, "namedItem", Box::new(|_, _, _| Ok(js_null())))?;
    Ok(obj)
}

fn install_navigator_std_members(vm: &mut Vm, window: Handle) -> EcmaResult<()> {
    let nav = ensure_navigator(vm, window)?;
    let lang = get_prop(vm, nav, "language")
        .ok()
        .filter(|v| !v.is_undefined() && !v.is_null())
        .map_or_else(|| "en-US".to_owned(), |v| vm.format_value(v));
    let lang_val = js_str(vm, &lang)?;
    let langs = alloc_array(vm, vec![lang_val])?;
    if let Some(obj_ctor) = vm.get_global("Object").and_then(|v| v.as_handle())
        && let Ok(freeze) = get_prop(vm, obj_ctor, "freeze")
    {
        let _ = vm.call_value(
            freeze,
            JsValue::from_handle(obj_ctor),
            &[JsValue::from_handle(langs)],
        );
    }
    define_readonly_prop(vm, nav, "languages", JsValue::from_handle(langs))?;
    define_readonly_prop(vm, nav, "cookieEnabled", js_bool(true))?;
    let gecko = js_str(vm, "Gecko")?;
    define_readonly_prop(vm, nav, "product", gecko)?;
    define_readonly_prop(vm, nav, "maxTouchPoints", js_num(0.0))?;
    define_readonly_prop(vm, nav, "webdriver", js_bool(false))?;
    let plugin_array_proto = install_interface_stub_ctor(vm, window, "PluginArray", None)?;
    let mime_array_proto = install_interface_stub_ctor(vm, window, "MimeTypeArray", None)?;
    let plugins = alloc_empty_named_list(vm, Some(plugin_array_proto))?;
    define_readonly_prop(vm, nav, "plugins", JsValue::from_handle(plugins))?;
    let mime_types = alloc_empty_named_list(vm, Some(mime_array_proto))?;
    define_readonly_prop(vm, nav, "mimeTypes", JsValue::from_handle(mime_types))?;
    define_method(vm, nav, "sendBeacon", Box::new(nav_send_beacon))?;
    Ok(())
}

fn nav_send_beacon(vm: &mut Vm, _this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let raw_url = arg_str(vm, args, 0);
    if raw_url.is_empty() {
        return Ok(js_bool(false));
    }
    let resolved = with_bridge(vm, |state| {
        let base = state.base_url.as_deref().unwrap_or("");
        let full = if raw_url.starts_with("http://") || raw_url.starts_with("https://") {
            raw_url.clone()
        } else if !base.is_empty() {
            url::Url::parse(base)
                .and_then(|b| b.join(&raw_url))
                .map(|u| u.to_string())
                .unwrap_or_default()
        } else {
            String::new()
        };
        if !(full.starts_with("http://") || full.starts_with("https://")) {
            return None;
        }
        let origin = url::Url::parse(&full)
            .ok()
            .map(|u| u.origin().ascii_serialization());
        Some((full, origin))
    })?;
    let Some((url, request_origin)) = resolved else {
        return Ok(js_bool(false));
    };
    let data_arg = arg(args, 1);
    let body = if data_arg.is_nullish() {
        None
    } else {
        Some(vm.format_value(data_arg).into_bytes())
    };
    let req_id = next_fetch_request_id();
    with_bridge(vm, |state| {
        if state.pending_fetches.len() < MAX_PENDING_FETCHES {
            state.pending_fetches.push(JsPendingFetch {
                request_id: req_id,
                url,
                method: "POST".to_owned(),
                headers: Vec::new(),
                body,
                credentials: WireCredentialsMode::SameOrigin,
                timeout_ms: None,
                cache_mode: FetchCacheMode::NoStore,
                revalidation_etag: None,
                request_origin,
            });
        }
    })?;
    Ok(js_bool(true))
}

fn install_window_std_members(vm: &mut Vm, window: Handle) -> EcmaResult<()> {
    define_method(vm, window, "reportError", Box::new(window_report_error))?;
    vm.register_host_fn(
        "reportError",
        Box::new(|vm, args| window_report_error(vm, js_undef(), args)),
    )?;
    let node_proto = crate::js::element::dom_prototypes(vm).map(|p| p.node_proto);
    install_interface_stub_ctor(vm, window, "Attr", node_proto)?;
    install_interface_stub_ctor(vm, window, "FileList", None)?;
    install_interface_stub_ctor(vm, window, "ElementInternals", None)?;
    install_image_data_ctor(vm, window)?;
    install_dom_rect_ctor(vm, window)?;
    install_style_sheet_ctor(vm, window)?;
    install_tree_walker_ctor(vm, window)?;
    install_text_decoder_stream_ctor(vm, window)?;
    install_toggle_event_ctor(vm, window)?;
    Ok(())
}

fn window_report_error(vm: &mut Vm, _this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let err_val = arg(args, 0);
    let msg = if let Some(eh) = err_val.as_handle()
        && let Ok(m) = get_prop(vm, eh, "message")
        && !m.is_undefined()
    {
        vm.format_value(m)
    } else {
        vm.format_value(err_val)
    };
    let ev_val = if let Some(ev_ctor) = vm.get_global("Event") {
        let ev_init = alloc_object(vm)?;
        set_prop(vm, ev_init, "bubbles", js_bool(false))?;
        set_prop(vm, ev_init, "cancelable", js_bool(true))?;
        let ev_type = js_str(vm, "error")?;
        construct_js(vm, ev_ctor, &[ev_type, JsValue::from_handle(ev_init)])?
    } else {
        let obj = alloc_object(vm)?;
        let ev_type = js_str(vm, "error")?;
        set_prop(vm, obj, "type", ev_type)?;
        set_prop(vm, obj, "bubbles", js_bool(false))?;
        set_prop(vm, obj, "cancelable", js_bool(true))?;
        JsValue::from_handle(obj)
    };
    if let Some(ev) = ev_val.as_handle() {
        let ev_msg = js_str(vm, &msg)?;
        set_prop(vm, ev, "error", err_val)?;
        set_prop(vm, ev, "message", ev_msg)?;
    }
    dispatch_window_event_obj(vm, "error", ev_val)?;
    Ok(js_undef())
}

fn install_image_data_ctor(vm: &mut Vm, window: Handle) -> EcmaResult<()> {
    let (ctor, proto) = vm.create_constructor(Box::new(image_data_ctor))?;
    crate::js::ecmar_rt::define_to_string_tag(vm, proto, "ImageData")?;
    let val = JsValue::from_handle(ctor);
    set_prop(vm, window, "ImageData", val)?;
    vm.set_global("ImageData", val);
    Ok(())
}

fn image_data_ctor(vm: &mut Vm, _this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let first = arg(args, 0);
    let is_data_arg = first
        .as_handle()
        .is_some_and(|h| matches!(h.kind(), ecmar::HeapKind::TypedArray));
    let (w, h, data_handle) = if is_data_arg {
        let dh = first
            .as_handle()
            .ok_or_else(|| type_error("ImageData data must be a Uint8ClampedArray"))?;
        let len_val = get_prop(vm, dh, "length")?;
        let byte_len = vm.to_number(len_val).max(0.0) as usize;
        if byte_len == 0 || !byte_len.is_multiple_of(4) {
            return Err(throw_dom_exception(
                vm,
                "InvalidStateError",
                "The input data length is not a multiple of 4.",
            ));
        }
        let sw = vm.to_number(arg(args, 1));
        if !sw.is_finite() || sw < 1.0 {
            return Err(throw_dom_exception(
                vm,
                "IndexSizeError",
                "The source width is zero or not a number.",
            ));
        }
        let w = sw.trunc() as u32;
        let expected_h = byte_len / 4 / (w as usize);
        let h = if args.len() >= 3 && !arg(args, 2).is_undefined() {
            let sh = vm.to_number(arg(args, 2));
            if !sh.is_finite() || sh < 1.0 {
                return Err(throw_dom_exception(
                    vm,
                    "IndexSizeError",
                    "The source height is zero or not a number.",
                ));
            }
            sh.trunc() as u32
        } else {
            expected_h as u32
        };
        let expected_bytes = (w as usize)
            .checked_mul(h as usize)
            .and_then(|px| px.checked_mul(4))
            .ok_or_else(|| range_error("ImageData size overflow"))?;
        if byte_len != expected_bytes {
            return Err(throw_dom_exception(
                vm,
                "IndexSizeError",
                "The input data length is not equal to (4 * width * height).",
            ));
        }
        (w, h, dh)
    } else {
        let wf = vm.to_number(first);
        let hf = vm.to_number(arg(args, 1));
        if !wf.is_finite() || !hf.is_finite() || wf < 1.0 || hf < 1.0 {
            return Err(throw_dom_exception(
                vm,
                "IndexSizeError",
                "ImageData width and height must be positive.",
            ));
        }
        let w = wf.trunc() as u32;
        let h = hf.trunc() as u32;
        if w > MAX_CANVAS_DIM || h > MAX_CANVAS_DIM {
            return Err(range_error("ImageData dimensions exceed maximum"));
        }
        let bytes = w
            .checked_mul(h)
            .and_then(|px| px.checked_mul(4))
            .ok_or_else(|| range_error("ImageData size overflow"))?;
        if (bytes as usize) > MAX_CANVAS_BYTES {
            return Err(range_error("ImageData byte size exceeds maximum"));
        }
        let buf = crate::js::web_std::alloc_typed_array(
            vm,
            TypedArrayKind::Uint8Clamped,
            vec![0u8; bytes as usize],
        )?;
        (w, h, buf)
    };
    let obj = alloc_object(vm)?;
    define_readonly_prop(vm, obj, "width", js_num(f64::from(w)))?;
    define_readonly_prop(vm, obj, "height", js_num(f64::from(h)))?;
    define_readonly_prop(vm, obj, "data", JsValue::from_handle(data_handle))?;
    let cs = js_str(vm, "srgb")?;
    define_readonly_prop(vm, obj, "colorSpace", cs)?;
    Ok(JsValue::from_handle(obj))
}

fn read_opt_num(vm: &mut Vm, val: JsValue) -> f64 {
    if val.is_undefined() {
        0.0
    } else {
        vm.to_number(val)
    }
}

fn make_dom_rect(vm: &mut Vm, x: f64, y: f64, w: f64, h: f64) -> EcmaResult<JsValue> {
    let rect = alloc_object(vm)?;
    set_prop(vm, rect, "x", js_num(x))?;
    set_prop(vm, rect, "y", js_num(y))?;
    set_prop(vm, rect, "width", js_num(w))?;
    set_prop(vm, rect, "height", js_num(h))?;
    define_accessor(
        vm,
        rect,
        "left",
        Some(Box::new(|vm, this, _| {
            let Some(h) = this.as_handle() else {
                return Ok(js_num(0.0));
            };
            let x_val = get_prop(vm, h, "x")?;
            let w_val = get_prop(vm, h, "width")?;
            let x = vm.to_number(x_val);
            let w = vm.to_number(w_val);
            Ok(js_num(x.min(x + w)))
        })),
        None,
    )?;
    define_accessor(
        vm,
        rect,
        "right",
        Some(Box::new(|vm, this, _| {
            let Some(h) = this.as_handle() else {
                return Ok(js_num(0.0));
            };
            let x_val = get_prop(vm, h, "x")?;
            let w_val = get_prop(vm, h, "width")?;
            let x = vm.to_number(x_val);
            let w = vm.to_number(w_val);
            Ok(js_num(x.max(x + w)))
        })),
        None,
    )?;
    define_accessor(
        vm,
        rect,
        "top",
        Some(Box::new(|vm, this, _| {
            let Some(h) = this.as_handle() else {
                return Ok(js_num(0.0));
            };
            let y_val = get_prop(vm, h, "y")?;
            let ht_val = get_prop(vm, h, "height")?;
            let y = vm.to_number(y_val);
            let ht = vm.to_number(ht_val);
            Ok(js_num(y.min(y + ht)))
        })),
        None,
    )?;
    define_accessor(
        vm,
        rect,
        "bottom",
        Some(Box::new(|vm, this, _| {
            let Some(h) = this.as_handle() else {
                return Ok(js_num(0.0));
            };
            let y_val = get_prop(vm, h, "y")?;
            let ht_val = get_prop(vm, h, "height")?;
            let y = vm.to_number(y_val);
            let ht = vm.to_number(ht_val);
            Ok(js_num(y.max(y + ht)))
        })),
        None,
    )?;
    define_method(
        vm,
        rect,
        "toJSON",
        Box::new(|vm, this, _| {
            let Some(h) = this.as_handle() else {
                return alloc_object(vm).map(JsValue::from_handle);
            };
            let out = alloc_object(vm)?;
            for k in [
                "x", "y", "width", "height", "top", "right", "bottom", "left",
            ] {
                let v = get_prop(vm, h, k)?;
                set_prop(vm, out, k, v)?;
            }
            Ok(JsValue::from_handle(out))
        }),
    )?;
    crate::js::idl_core_ctors::set_instance_proto(vm, rect, "DOMRect");
    Ok(JsValue::from_handle(rect))
}

fn install_dom_rect_ctor(vm: &mut Vm, window: Handle) -> EcmaResult<()> {
    let (ctor, proto) = vm.create_constructor(Box::new(|vm, _, args| {
        let x = read_opt_num(vm, arg(args, 0));
        let y = read_opt_num(vm, arg(args, 1));
        let w = read_opt_num(vm, arg(args, 2));
        let h = read_opt_num(vm, arg(args, 3));
        make_dom_rect(vm, x, y, w, h)
    }))?;
    crate::js::ecmar_rt::define_to_string_tag(vm, proto, "DOMRect")?;
    define_method(
        vm,
        ctor,
        "fromRect",
        Box::new(|vm, _, args| {
            let (mut x, mut y, mut w, mut h) = (0.0, 0.0, 0.0, 0.0);
            if let Some(o) = arg(args, 0).as_handle() {
                let xv = get_prop(vm, o, "x")?;
                let yv = get_prop(vm, o, "y")?;
                let wv = get_prop(vm, o, "width")?;
                let hv = get_prop(vm, o, "height")?;
                x = read_opt_num(vm, xv);
                y = read_opt_num(vm, yv);
                w = read_opt_num(vm, wv);
                h = read_opt_num(vm, hv);
            }
            make_dom_rect(vm, x, y, w, h)
        }),
    )?;
    let val = JsValue::from_handle(ctor);
    crate::js::ecmar_rt::define_ctor_meta(vm, ctor, "DOMRect", 0)?;
    set_prop(vm, window, "DOMRect", val)?;
    vm.set_global("DOMRect", val);
    Ok(())
}

fn install_style_sheet_ctor(vm: &mut Vm, window: Handle) -> EcmaResult<()> {
    let (ctor, ss_proto) =
        vm.create_constructor(Box::new(|_, _, _| Err(type_error("Illegal constructor"))))?;
    crate::js::ecmar_rt::define_to_string_tag(vm, ss_proto, "StyleSheet")?;
    if let Some(css_ctor) = vm.get_global("CSSStyleSheet").and_then(|v| v.as_handle())
        && let Ok(css_proto_val) = get_prop(vm, css_ctor, "prototype")
        && let Some(css_proto) = css_proto_val.as_handle()
        && let Some(mut obj) = vm.heap.obj_mut(css_proto)
    {
        obj.set_proto(Some(ss_proto));
    }
    let val = JsValue::from_handle(ctor);
    crate::js::ecmar_rt::define_ctor_meta(vm, ctor, "StyleSheet", 0)?;
    set_prop(vm, window, "StyleSheet", val)?;
    vm.set_global("StyleSheet", val);
    Ok(())
}

fn install_tree_walker_ctor(vm: &mut Vm, window: Handle) -> EcmaResult<()> {
    let (ctor, proto) =
        vm.create_constructor(Box::new(|_, _, _| Err(type_error("Illegal constructor"))))?;
    crate::js::ecmar_rt::define_to_string_tag(vm, proto, "TreeWalker")?;
    crate::js::focus_forms::set_tree_walker_proto(vm, proto);
    let val = JsValue::from_handle(ctor);
    crate::js::ecmar_rt::define_ctor_meta(vm, ctor, "TreeWalker", 0)?;
    set_prop(vm, window, "TreeWalker", val)?;
    vm.set_global("TreeWalker", val);
    Ok(())
}

fn install_text_decoder_stream_ctor(vm: &mut Vm, window: Handle) -> EcmaResult<()> {
    let (ctor, proto) = vm.create_constructor(Box::new(|vm, _, args| {
        let Some(td_ctor) = vm.get_global("TextDecoder") else {
            return Err(type_error("TextDecoder is not available"));
        };
        let Some(ts_ctor) = vm.get_global("TransformStream") else {
            return Err(type_error("TransformStream is not available"));
        };
        let decoder = construct_js(vm, td_ctor, args)?;
        let dec_for_t = decoder;
        let dec_for_f = decoder;
        let transformer = alloc_object(vm)?;
        define_method(
            vm,
            transformer,
            "transform",
            Box::new(move |vm, _, t_args| {
                let chunk = arg(t_args, 0);
                let ctrl = arg(t_args, 1);
                let dh = dec_for_t
                    .as_handle()
                    .ok_or_else(|| type_error("invalid TextDecoder"))?;
                let decode_fn = get_prop(vm, dh, "decode")?;
                let opts = alloc_object(vm)?;
                set_prop(vm, opts, "stream", js_bool(true))?;
                let text =
                    vm.call_value(decode_fn, dec_for_t, &[chunk, JsValue::from_handle(opts)])?;
                if let Some(ch) = ctrl.as_handle() {
                    let enq = get_prop(vm, ch, "enqueue")?;
                    let s = vm.format_value(text);
                    if !s.is_empty() {
                        let _ = vm.call_value(enq, ctrl, &[text])?;
                    }
                }
                Ok(js_undef())
            }),
        )?;
        define_method(
            vm,
            transformer,
            "flush",
            Box::new(move |vm, _, f_args| {
                let ctrl = arg(f_args, 0);
                let dh = dec_for_f
                    .as_handle()
                    .ok_or_else(|| type_error("invalid TextDecoder"))?;
                let decode_fn = get_prop(vm, dh, "decode")?;
                let text = vm.call_value(decode_fn, dec_for_f, &[])?;
                let s = vm.format_value(text);
                if !s.is_empty()
                    && let Some(ch) = ctrl.as_handle()
                {
                    let enq = get_prop(vm, ch, "enqueue")?;
                    let _ = vm.call_value(enq, ctrl, &[text])?;
                }
                Ok(js_undef())
            }),
        )?;
        let ts = construct_js(vm, ts_ctor, &[JsValue::from_handle(transformer)])?;
        if let Some(th) = ts.as_handle()
            && let Some(dh) = decoder.as_handle()
        {
            for k in ["encoding", "fatal", "ignoreBOM"] {
                if let Ok(v) = get_prop(vm, dh, k) {
                    let _ = set_prop(vm, th, k, v);
                }
            }
        }
        Ok(ts)
    }))?;
    let val = JsValue::from_handle(ctor);
    crate::js::ecmar_rt::define_ctor_meta(vm, ctor, "TextDecoderStream", 0)?;
    crate::js::ecmar_rt::define_to_string_tag(vm, proto, "TextDecoderStream")?;
    set_prop(vm, window, "TextDecoderStream", val)?;
    vm.set_global("TextDecoderStream", val);
    Ok(())
}

/// Construct a `ToggleEvent` object with `type`, `oldState`, and `newState`.
pub(crate) fn make_toggle_event(
    vm: &mut Vm,
    event_type: &str,
    old_state: &str,
    new_state: &str,
) -> EcmaResult<JsValue> {
    let init = alloc_object(vm)?;
    let old_js = js_str(vm, old_state)?;
    let new_js = js_str(vm, new_state)?;
    set_prop(vm, init, "oldState", old_js)?;
    set_prop(vm, init, "newState", new_js)?;
    if let Some(ctor) = vm.get_global("ToggleEvent") {
        let ev_type = js_str(vm, event_type)?;
        return construct_js(vm, ctor, &[ev_type, JsValue::from_handle(init)]);
    }
    let ev = alloc_object(vm)?;
    let ev_type = js_str(vm, event_type)?;
    set_prop(vm, ev, "type", ev_type)?;
    set_prop(vm, ev, "oldState", old_js)?;
    set_prop(vm, ev, "newState", new_js)?;
    set_prop(vm, ev, "bubbles", js_bool(false))?;
    set_prop(vm, ev, "cancelable", js_bool(false))?;
    Ok(JsValue::from_handle(ev))
}

fn install_toggle_event_ctor(vm: &mut Vm, window: Handle) -> EcmaResult<()> {
    let (ctor, proto) = vm.create_constructor(Box::new(|vm, _, args| {
        let ev_type = arg_str(vm, args, 0);
        let init = arg(args, 1).as_handle();
        let old_state = init
            .and_then(|o| get_prop(vm, o, "oldState").ok())
            .filter(|v| !v.is_undefined())
            .map_or_else(String::new, |v| vm.format_value(v));
        let new_state = init
            .and_then(|o| get_prop(vm, o, "newState").ok())
            .filter(|v| !v.is_undefined())
            .map_or_else(String::new, |v| vm.format_value(v));
        let bubbles = init
            .and_then(|o| get_prop(vm, o, "bubbles").ok())
            .is_some_and(|v| vm.is_truthy(v));
        let cancelable = init
            .and_then(|o| get_prop(vm, o, "cancelable").ok())
            .is_some_and(|v| vm.is_truthy(v));
        let ev = if let Some(ev_ctor) = vm.get_global("Event") {
            let ev_init = alloc_object(vm)?;
            set_prop(vm, ev_init, "bubbles", js_bool(bubbles))?;
            set_prop(vm, ev_init, "cancelable", js_bool(cancelable))?;
            let ev_type_js = js_str(vm, &ev_type)?;
            construct_js(vm, ev_ctor, &[ev_type_js, JsValue::from_handle(ev_init)])?
        } else {
            let obj = alloc_object(vm)?;
            let ev_type_js = js_str(vm, &ev_type)?;
            set_prop(vm, obj, "type", ev_type_js)?;
            set_prop(vm, obj, "bubbles", js_bool(bubbles))?;
            set_prop(vm, obj, "cancelable", js_bool(cancelable))?;
            JsValue::from_handle(obj)
        };
        if let Some(h) = ev.as_handle() {
            let old_js = js_str(vm, &old_state)?;
            let new_js = js_str(vm, &new_state)?;
            define_readonly_prop(vm, h, "oldState", old_js)?;
            define_readonly_prop(vm, h, "newState", new_js)?;
            if let Some(tg_ctor) = vm.get_global("ToggleEvent").and_then(|v| v.as_handle())
                && let Ok(tg_proto_val) = get_prop(vm, tg_ctor, "prototype")
                && let Some(tg_proto) = tg_proto_val.as_handle()
                && let Some(mut obj) = vm.heap.obj_mut(h)
            {
                obj.set_proto(Some(tg_proto));
            }
        }
        Ok(ev)
    }))?;
    if let Some(ev_ctor) = vm.get_global("Event").and_then(|v| v.as_handle())
        && let Ok(ev_proto_val) = get_prop(vm, ev_ctor, "prototype")
        && let Some(ev_proto) = ev_proto_val.as_handle()
        && let Some(mut obj) = vm.heap.obj_mut(proto)
    {
        obj.set_proto(Some(ev_proto));
    }
    let val = JsValue::from_handle(ctor);
    crate::js::ecmar_rt::define_ctor_meta(vm, ctor, "ToggleEvent", 1)?;
    crate::js::ecmar_rt::define_to_string_tag(vm, proto, "ToggleEvent")?;
    set_prop(vm, window, "ToggleEvent", val)?;
    vm.set_global("ToggleEvent", val);
    Ok(())
}

#[cfg(test)]
mod tests {
    use crate::dom::parse_html_chunked;
    use crate::js::backend::JsLimits;
    use crate::js::realm::FrameJsRealm;

    #[test]
    fn navigator_and_window_standard_members() {
        let mut dom =
            parse_html_chunked(r#"<!doctype html><html><body><div id="out"></div></body></html>"#);
        let mut realm = FrameJsRealm::new(1);
        let cache = crate::js::FetchCacheMap::default();
        let outcome = realm
            .eval_script(
                &mut dom,
                r#"
                var navOk = Object.isFrozen(navigator.languages)
                    && navigator.languages.length === 1
                    && navigator.cookieEnabled === true
                    && navigator.product === "Gecko"
                    && navigator.maxTouchPoints === 0
                    && navigator.webdriver === false
                    && navigator.plugins.length === 0
                    && navigator.plugins.item(0) === null
                    && navigator.mimeTypes.length === 0
                    && navigator.mimeTypes.namedItem("x") === null;
                var bOk = navigator.sendBeacon("/beacon", "ping") === true
                    && navigator.sendBeacon("javascript:alert(1)") === false;
                var errMsg = "";
                window.addEventListener("error", function(e) { errMsg = e.message; });
                window.reportError(new Error("boom"));
                var img = new ImageData(2, 2);
                var img2 = new ImageData(new Uint8ClampedArray(16), 2, 2);
                var imgOk = img.width === 2 && img.height === 2 && img.data.length === 16 && img2.height === 2;
                var r = DOMRect.fromRect({ x: 10, y: 20, width: -5, height: 15 });
                var rectOk = r.left === 5 && r.right === 10 && r.top === 20 && r.bottom === 35 && r.toJSON().width === -5;
                var ssOk = (new CSSStyleSheet()) instanceof StyleSheet;
                var tw = document.createTreeWalker(document.body);
                var twOk = tw instanceof TreeWalker;
                var tds = new TextDecoderStream("utf-8");
                var tdsOk = tds instanceof TransformStream && tds.encoding === "utf-8";
                var te = new ToggleEvent("toggle", { oldState: "closed", newState: "open" });
                var teOk = te instanceof Event && te.oldState === "closed" && te.newState === "open";
                document.getElementById("out").textContent = [
                    navOk, bOk, errMsg, imgOk, rectOk, ssOk, twOk, tdsOk, teOk
                ].join("|");
                "#,
                JsLimits::default(),
                Some("http://127.0.0.1:8080/index.html"),
                None,
                &cache,
            )
            .expect("eval nav_window_std test");
        let out_slot = dom
            .iter_slots()
            .find(|s| s.attr("id") == Some("out"))
            .expect("out div");
        assert_eq!(
            dom.text_content(out_slot.slot_index),
            "true|true|boom|true|true|true|true|true|true"
        );
        assert_eq!(outcome.pending_fetches.len(), 1);
        assert_eq!(outcome.pending_fetches[0].method, "POST");
        assert_eq!(
            outcome.pending_fetches[0].url,
            "http://127.0.0.1:8080/beacon"
        );
    }
}
