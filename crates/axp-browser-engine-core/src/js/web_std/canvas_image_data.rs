//! `ImageData` creation, readback, and writeback helpers for `CanvasRenderingContext2D`.

use ecmar::heap::TypedArrayKind;
use ecmar::{EcmaResult, JsValue, Vm};

use crate::canvas2d::{MAX_CANVAS_BYTES, MAX_CANVAS_DIM};
use crate::js::ecmar_rt::{
    alloc_object, arg, arg_f64, define_readonly_prop, get_prop, js_num, js_str, js_undef,
    range_error, throw_dom_exception, type_error,
};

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
                return Err(throw_dom_exception(vm, "SecurityError", &msg));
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

pub(super) fn c2d_create_image_data(
    vm: &mut Vm,
    _this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    let (wf, hf) = if args.len() == 1 {
        let Some(src) = arg(args, 0).as_handle() else {
            return Err(type_error(
                "createImageData expects ImageData or dimensions",
            ));
        };
        let w_val = get_prop(vm, src, "width")?;
        let h_val = get_prop(vm, src, "height")?;
        (vm.to_number(w_val), vm.to_number(h_val))
    } else {
        (
            arg_f64(vm, args, 0).unwrap_or(f64::NAN),
            arg_f64(vm, args, 1).unwrap_or(f64::NAN),
        )
    };
    let (w, h) = (wf.abs().trunc() as u32, hf.abs().trunc() as u32);
    if !wf.is_finite() || !hf.is_finite() || w == 0 || h == 0 {
        return Err(throw_dom_exception(
            vm,
            "IndexSizeError",
            "ImageData width and height must be non-zero",
        ));
    }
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
    let data = alloc_typed_array(vm, TypedArrayKind::Uint8Clamped, vec![0u8; bytes as usize])?;
    let obj = alloc_object(vm)?;
    define_readonly_prop(vm, obj, "width", js_num(f64::from(w)))?;
    define_readonly_prop(vm, obj, "height", js_num(f64::from(h)))?;
    define_readonly_prop(vm, obj, "data", JsValue::from_handle(data))?;
    let cs = js_str(vm, "srgb")?;
    define_readonly_prop(vm, obj, "colorSpace", cs)?;
    Ok(JsValue::from_handle(obj))
}

pub(super) fn c2d_put_image_data(
    vm: &mut Vm,
    this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    let img_obj = arg(args, 0)
        .as_handle()
        .ok_or_else(|| type_error("putImageData expects ImageData"))?;
    let dx = arg_f64(vm, args, 1).unwrap_or(0.0) as i32;
    let dy = arg_f64(vm, args, 2).unwrap_or(0.0) as i32;
    let w_val = get_prop(vm, img_obj, "width")?;
    let h_val = get_prop(vm, img_obj, "height")?;
    let w = vm.to_number(w_val).max(0.0) as u32;
    let h = vm.to_number(h_val).max(0.0) as u32;
    if w == 0 || h == 0 {
        return Err(range_error("ImageData width and height must be non-zero"));
    }
    if w > MAX_CANVAS_DIM || h > MAX_CANVAS_DIM {
        return Err(range_error("ImageData dimensions exceed maximum"));
    }
    let expected = w
        .checked_mul(h)
        .and_then(|px| px.checked_mul(4))
        .ok_or_else(|| range_error("ImageData size overflow"))?;
    if (expected as usize) > MAX_CANVAS_BYTES {
        return Err(range_error("ImageData byte size exceeds maximum"));
    }
    let data_obj = get_prop(vm, img_obj, "data")?
        .as_handle()
        .ok_or_else(|| type_error("ImageData.data must be array-like"))?;
    let len_val = get_prop(vm, data_obj, "length")?;
    let len = vm.to_number(len_val).max(0.0) as u32;
    if len < expected {
        return Err(range_error("ImageData.data length too short"));
    }
    let mut bytes = Vec::with_capacity(expected as usize);
    for idx in 0..expected {
        let v = get_prop(vm, data_obj, &idx.to_string())?;
        bytes.push(vm.to_number(v).clamp(0.0, 255.0) as u8);
    }
    with_canvas_mut(vm, this, |c| {
        c.put_image_data(w, h, &bytes, dx, dy);
        Ok(())
    })?;
    Ok(js_undef())
}
