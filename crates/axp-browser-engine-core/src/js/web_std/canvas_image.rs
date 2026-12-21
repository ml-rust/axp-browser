//! Image-data and cross-origin `drawImage` helpers for `CanvasRenderingContext2D`.

use ecmar::heap::TypedArrayKind;
use ecmar::{EcmaResult, JsValue, Vm};
use url::Url;

use crate::js::dom_bridge::with_bridge;
use crate::js::ecmar_rt::{
    alloc_object, arg, arg_f64, define_readonly_prop, get_prop, js_num, js_undef, type_error,
};
use crate::js::element::read_handle_from_value;
use crate::js::iframe::with_doc_dom;

use super::canvas::with_canvas_mut;
use super::helpers::alloc_typed_array;

pub(super) fn c2d_get_image_data(
    vm: &mut Vm,
    this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    let sx = arg_f64(vm, args, 0).unwrap_or(0.0) as i32;
    let sy = arg_f64(vm, args, 1).unwrap_or(0.0) as i32;
    let sw = arg_f64(vm, args, 2).unwrap_or(0.0) as i32;
    let sh = arg_f64(vm, args, 3).unwrap_or(0.0) as i32;
    let img_res = with_canvas_mut(vm, this, |c| Ok(c.get_image_data(sx, sy, sw, sh)))?;
    let img = match img_res {
        Ok(img) => img,
        Err(e) => {
            let msg = e.to_string();
            if msg.contains("tainted") || msg.contains("SecurityError") {
                return Err(crate::js::ecmar_rt::throw_dom_exception(
                    vm,
                    "SecurityError",
                    &msg,
                ));
            }
            return Err(type_error(&msg));
        }
    };
    let data_arr = alloc_typed_array(vm, TypedArrayKind::Uint8Clamped, img.data)?;
    let obj = alloc_object(vm)?;
    define_readonly_prop(vm, obj, "width", js_num(f64::from(img.width)))?;
    define_readonly_prop(vm, obj, "height", js_num(f64::from(img.height)))?;
    define_readonly_prop(vm, obj, "data", JsValue::from_handle(data_arr))?;
    Ok(JsValue::from_handle(obj))
}

pub(super) fn c2d_draw_image(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    if let Some(src) = extract_image_src(vm, arg(args, 0))?
        && is_cross_origin_src(vm, &src)?
    {
        with_canvas_mut(vm, this, |c| {
            c.mark_tainted();
            Ok(())
        })?;
    }
    Ok(js_undef())
}

fn extract_image_src(vm: &mut Vm, val: JsValue) -> EcmaResult<Option<String>> {
    if let Some(handle) = read_handle_from_value(vm, val) {
        return with_doc_dom(vm, handle.doc_id, |state| {
            let node = state.dom.get_checked(handle.slot, handle.generation)?;
            node.attr("src").map(str::to_owned)
        });
    }
    if let Some(obj) = val.as_handle() {
        let src_val = get_prop(vm, obj, "src")?;
        if !src_val.is_nullish() {
            return Ok(Some(vm.format_value(src_val)));
        }
    }
    Ok(None)
}

fn is_cross_origin_src(vm: &Vm, src: &str) -> EcmaResult<bool> {
    let trimmed = src.trim();
    if trimmed.is_empty() {
        return Ok(false);
    }
    let base = with_bridge(vm, |state| state.base_url.clone())?;
    let base_parsed = base.as_deref().and_then(|b| Url::parse(b).ok());
    let parsed = match Url::parse(trimmed) {
        Ok(url) => url,
        Err(_) => {
            let Some(resolved) = base_parsed.as_ref().and_then(|b| b.join(trimmed).ok()) else {
                return Ok(false);
            };
            resolved
        }
    };
    if !matches!(parsed.scheme(), "http" | "https") {
        return Ok(false);
    }
    let Some(base_parsed) = base_parsed else {
        return Ok(true);
    };
    let same = parsed.scheme() == base_parsed.scheme()
        && parsed.host_str() == base_parsed.host_str()
        && parsed.port_or_known_default() == base_parsed.port_or_known_default();
    Ok(!same)
}
