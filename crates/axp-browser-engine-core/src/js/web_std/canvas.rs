//! Lazy `<canvas>.getContext('2d')` JS bindings backed by [`Canvas2D`] for `ecmar`.

use std::any::Any;
use std::collections::HashMap;

use ecmar::heap::TypedArrayKind;
use ecmar::{EcmaResult, Handle, HostData, JsValue, Vm};
use url::Url;

use crate::canvas2d::{Canvas2D, MAX_CANVAS_BYTES, MAX_CANVAS_DIM, MAX_TOTAL_CANVAS_BYTES};
use crate::js::dom_bridge::with_bridge;
use crate::js::ecmar_rt::{
    alloc_object, arg, arg_bool, arg_f64, arg_str, define_accessor, define_method,
    define_readonly_prop, get_prop, get_this_data, get_vm_data, get_vm_data_mut,
    install_host_data_object, js_null, js_num, js_str, js_undef, range_error, set_prop,
    set_vm_data, type_error,
};
use crate::js::element::{read_handle_from_value, require_live_handle};
use crate::js::iframe::with_doc_dom;

use super::helpers::{alloc_typed_array, read_str_arg};

const MAX_CANVAS_SURFACES: usize = 32;
const DEFAULT_CANVAS_WIDTH: u32 = 300;
const DEFAULT_CANVAS_HEIGHT: u32 = 150;

#[derive(Default)]
struct CanvasStore {
    surfaces: HashMap<(u32, u32), Canvas2D>,
}

#[derive(Clone)]
struct CanvasCtxHandle {
    slot: u32,
    generation: u32,
}

impl HostData for CanvasCtxHandle {
    fn as_any(&self) -> &dyn Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }
}

pub(super) fn install_canvas_store(vm: &mut Vm) {
    set_vm_data(vm, CanvasStore::default());
    super::webgl2::install_webgl2_store(vm);
}

/// Snapshot all allocated `<canvas>` 2D and WebGL2 RGBA8 buffers keyed by DOM slot index.
pub(crate) fn snapshot_canvas_frames(vm: &mut Vm) -> HashMap<u32, (u32, u32, Vec<u8>)> {
    let mut frames = HashMap::new();
    if let Some(store) = get_vm_data_mut::<CanvasStore>(vm) {
        for (&(slot, _gen), canvas) in &mut store.surfaces {
            if let Some(frame) = canvas.snapshot_rgba() {
                frames.insert(slot, frame);
            }
        }
    }
    frames.extend(super::webgl2::snapshot_webgl2_frames(vm));
    frames
}

/// Implementation of `canvas.getContext(contextId)` wired on `ElementHandle`.
pub(crate) fn element_get_context(
    vm: &mut Vm,
    this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    let handle = require_live_handle(vm, this)?;
    let kind = arg_str(vm, args, 0);
    let is_webgl = kind == "webgl2" || kind == "webgl";
    if kind != "2d" && !is_webgl {
        return Ok(js_null());
    }
    let dims = with_doc_dom(vm, handle.doc_id, |state| {
        let node = state.dom.get_checked(handle.slot, handle.generation)?;
        if !node.tag().is_some_and(|t| t.eq_ignore_ascii_case("canvas")) {
            return None;
        }
        let width = parse_canvas_dim(node.attr("width"), DEFAULT_CANVAS_WIDTH);
        let height = parse_canvas_dim(node.attr("height"), DEFAULT_CANVAS_HEIGHT);
        Some((width, height))
    })?;
    let Some((width, height)) = dims else {
        return Ok(js_null());
    };
    let key = (handle.slot, handle.generation);
    if is_webgl {
        let has_2d = get_vm_data::<CanvasStore>(vm).is_some_and(|s| s.surfaces.contains_key(&key));
        if has_2d {
            return Ok(js_null());
        }
        return super::webgl2::get_webgl2_context(
            vm,
            handle.slot,
            handle.generation,
            width,
            height,
        );
    }
    if super::webgl2::has_webgl2_context(vm, handle.slot, handle.generation) {
        return Ok(js_null());
    }
    let store = get_vm_data_mut::<CanvasStore>(vm)
        .ok_or_else(|| type_error("canvas store not initialized"))?;
    if !store.surfaces.contains_key(&key) {
        if store.surfaces.len() >= MAX_CANVAS_SURFACES {
            return Err(range_error("maximum active canvas surfaces exceeded"));
        }
        let surface = Canvas2D::new(width, height).map_err(|e| range_error(&e.to_string()))?;
        let total_bytes = store
            .surfaces
            .values()
            .fold(0usize, |acc, c| acc.saturating_add(c.byte_len()));
        if total_bytes.saturating_add(surface.byte_len()) > MAX_TOTAL_CANVAS_BYTES {
            return Err(range_error("maximum total canvas byte budget exceeded"));
        }
        store.surfaces.insert(key, surface);
    }
    let obj = build_canvas_ctx_object(
        vm,
        CanvasCtxHandle {
            slot: handle.slot,
            generation: handle.generation,
        },
    )?;
    Ok(JsValue::from_handle(obj))
}

fn parse_canvas_dim(raw: Option<&str>, default: u32) -> u32 {
    raw.and_then(|s| s.trim().parse::<u32>().ok())
        .unwrap_or(default)
}

fn build_canvas_ctx_object(vm: &mut Vm, handle: CanvasCtxHandle) -> EcmaResult<Handle> {
    let obj = install_host_data_object(vm, vm.object_proto(), handle)?;
    define_accessor(
        vm,
        obj,
        "fillStyle",
        Some(Box::new(c2d_get_fill_style)),
        Some(Box::new(c2d_set_fill_style)),
    )?;
    define_accessor(
        vm,
        obj,
        "strokeStyle",
        Some(Box::new(c2d_get_stroke_style)),
        Some(Box::new(c2d_set_stroke_style)),
    )?;
    define_accessor(
        vm,
        obj,
        "lineWidth",
        Some(Box::new(c2d_get_line_width)),
        Some(Box::new(c2d_set_line_width)),
    )?;
    define_accessor(
        vm,
        obj,
        "globalAlpha",
        Some(Box::new(c2d_get_global_alpha)),
        Some(Box::new(c2d_set_global_alpha)),
    )?;
    attach_canvas_methods(vm, obj)?;
    let butt = js_str(vm, "butt")?;
    let miter = js_str(vm, "miter")?;
    set_prop(vm, obj, "lineCap", butt)?;
    set_prop(vm, obj, "lineJoin", miter)?;
    set_prop(vm, obj, "lineDashOffset", js_num(0.0))?;
    Ok(obj)
}

fn attach_canvas_methods(vm: &mut Vm, obj: Handle) -> EcmaResult<()> {
    define_method(vm, obj, "fillRect", Box::new(c2d_fill_rect))?;
    define_method(vm, obj, "strokeRect", Box::new(c2d_stroke_rect))?;
    define_method(vm, obj, "clearRect", Box::new(c2d_clear_rect))?;
    define_method(vm, obj, "beginPath", Box::new(c2d_begin_path))?;
    define_method(vm, obj, "moveTo", Box::new(c2d_move_to))?;
    define_method(vm, obj, "lineTo", Box::new(c2d_line_to))?;
    define_method(vm, obj, "arc", Box::new(c2d_arc))?;
    define_method(
        vm,
        obj,
        "quadraticCurveTo",
        Box::new(c2d_quadratic_curve_to),
    )?;
    define_method(vm, obj, "bezierCurveTo", Box::new(c2d_bezier_curve_to))?;
    define_method(
        vm,
        obj,
        "createLinearGradient",
        Box::new(c2d_create_linear_gradient),
    )?;
    define_method(vm, obj, "save", Box::new(c2d_noop))?;
    define_method(vm, obj, "restore", Box::new(c2d_noop))?;
    define_method(vm, obj, "translate", Box::new(c2d_noop))?;
    define_method(vm, obj, "rotate", Box::new(c2d_noop))?;
    define_method(vm, obj, "scale", Box::new(c2d_noop))?;
    define_method(vm, obj, "clip", Box::new(c2d_noop))?;
    define_method(vm, obj, "setLineDash", Box::new(c2d_noop))?;
    define_method(vm, obj, "arcTo", Box::new(c2d_arc_to))?;
    define_method(vm, obj, "ellipse", Box::new(c2d_ellipse))?;
    define_method(vm, obj, "rect", Box::new(c2d_rect))?;
    define_method(vm, obj, "closePath", Box::new(c2d_close_path))?;
    define_method(vm, obj, "fill", Box::new(c2d_fill))?;
    define_method(vm, obj, "stroke", Box::new(c2d_stroke))?;
    define_method(vm, obj, "getImageData", Box::new(c2d_get_image_data))?;
    define_method(vm, obj, "putImageData", Box::new(c2d_put_image_data))?;
    define_method(vm, obj, "drawImage", Box::new(c2d_draw_image))?;
    Ok(())
}

fn with_canvas_mut<R>(
    vm: &mut Vm,
    this: JsValue,
    f: impl FnOnce(&mut Canvas2D) -> EcmaResult<R>,
) -> EcmaResult<R> {
    let handle = get_this_data::<CanvasCtxHandle>(vm, this)
        .ok_or_else(|| type_error("invalid CanvasRenderingContext2D"))?;
    let key = (handle.slot, handle.generation);
    let store = get_vm_data_mut::<CanvasStore>(vm)
        .ok_or_else(|| type_error("canvas store not initialized"))?;
    let canvas = store
        .surfaces
        .get_mut(&key)
        .ok_or_else(|| type_error("canvas surface not found"))?;
    f(canvas)
}

fn read_paint_style(vm: &mut Vm, args: &[JsValue], label: &str) -> EcmaResult<String> {
    if let Some(obj) = arg(args, 0).as_handle() {
        let stop = get_prop(vm, obj, "__axp_last_color")?;
        if stop.is_string() {
            return Ok(vm.format_value(stop));
        }
    }
    read_str_arg(vm, args, 0, label)
}

fn c2d_get_fill_style(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let s = with_canvas_mut(vm, this, |c| Ok(c.fill_style().to_owned()))?;
    js_str(vm, &s)
}

fn c2d_set_fill_style(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let s = read_paint_style(vm, args, "fillStyle")?;
    with_canvas_mut(vm, this, |c| {
        c.set_fill_style(&s);
        Ok(())
    })?;
    Ok(js_undef())
}

fn c2d_get_stroke_style(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let s = with_canvas_mut(vm, this, |c| Ok(c.stroke_style().to_owned()))?;
    js_str(vm, &s)
}

fn c2d_set_stroke_style(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let s = read_paint_style(vm, args, "strokeStyle")?;
    with_canvas_mut(vm, this, |c| {
        c.set_stroke_style(&s);
        Ok(())
    })?;
    Ok(js_undef())
}

fn c2d_noop(_vm: &mut Vm, _this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    Ok(js_undef())
}

fn c2d_quadratic_curve_to(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let x = arg_f64(vm, args, 2).unwrap_or(0.0);
    let y = arg_f64(vm, args, 3).unwrap_or(0.0);
    with_canvas_mut(vm, this, |c| {
        c.line_to(x, y);
        Ok(())
    })?;
    Ok(js_undef())
}

fn c2d_bezier_curve_to(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let x = arg_f64(vm, args, 4).unwrap_or(0.0);
    let y = arg_f64(vm, args, 5).unwrap_or(0.0);
    with_canvas_mut(vm, this, |c| {
        c.line_to(x, y);
        Ok(())
    })?;
    Ok(js_undef())
}

fn c2d_arc_to(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let x2 = arg_f64(vm, args, 2).unwrap_or(0.0);
    let y2 = arg_f64(vm, args, 3).unwrap_or(0.0);
    with_canvas_mut(vm, this, |c| {
        c.line_to(x2, y2);
        Ok(())
    })?;
    Ok(js_undef())
}

fn c2d_ellipse(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let x = arg_f64(vm, args, 0).unwrap_or(f64::NAN);
    let y = arg_f64(vm, args, 1).unwrap_or(f64::NAN);
    let rx = arg_f64(vm, args, 2).unwrap_or(f64::NAN);
    let ry = arg_f64(vm, args, 3).unwrap_or(f64::NAN);
    let start = arg_f64(vm, args, 5).unwrap_or(f64::NAN);
    let end = arg_f64(vm, args, 6).unwrap_or(f64::NAN);
    let anticlockwise = arg_bool(vm, args, 7);
    let r = if rx.is_finite() && ry.is_finite() {
        rx.max(ry)
    } else {
        rx
    };
    with_canvas_mut(vm, this, |c| {
        c.arc(x, y, r, start, end, anticlockwise);
        Ok(())
    })?;
    Ok(js_undef())
}

fn c2d_rect(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let (x, y, w, h) = read_rect_args(vm, args);
    with_canvas_mut(vm, this, |c| {
        c.move_to(x, y);
        c.line_to(x + w, y);
        c.line_to(x + w, y + h);
        c.line_to(x, y + h);
        c.close_path();
        Ok(())
    })?;
    Ok(js_undef())
}

fn c2d_create_linear_gradient(
    vm: &mut Vm,
    _this: JsValue,
    _args: &[JsValue],
) -> EcmaResult<JsValue> {
    let grad = alloc_object(vm)?;
    let black = js_str(vm, "#000")?;
    set_prop(vm, grad, "__axp_last_color", black)?;
    define_method(vm, grad, "addColorStop", Box::new(grad_add_color_stop))?;
    Ok(JsValue::from_handle(grad))
}

fn grad_add_color_stop(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    if let Some(obj) = this.as_handle() {
        let color = js_str(vm, &arg_str(vm, args, 1))?;
        set_prop(vm, obj, "__axp_last_color", color)?;
    }
    Ok(js_undef())
}

fn c2d_get_line_width(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let w = with_canvas_mut(vm, this, |c| Ok(c.line_width()))?;
    Ok(js_num(w))
}

fn c2d_set_line_width(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let w = arg_f64(vm, args, 0).unwrap_or(f64::NAN);
    with_canvas_mut(vm, this, |c| {
        c.set_line_width(w);
        Ok(())
    })?;
    Ok(js_undef())
}

fn c2d_get_global_alpha(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let a = with_canvas_mut(vm, this, |c| Ok(c.global_alpha()))?;
    Ok(js_num(a))
}

fn c2d_set_global_alpha(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let a = arg_f64(vm, args, 0).unwrap_or(f64::NAN);
    with_canvas_mut(vm, this, |c| {
        c.set_global_alpha(a);
        Ok(())
    })?;
    Ok(js_undef())
}

fn c2d_arc(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let x = arg_f64(vm, args, 0).unwrap_or(f64::NAN);
    let y = arg_f64(vm, args, 1).unwrap_or(f64::NAN);
    let r = arg_f64(vm, args, 2).unwrap_or(f64::NAN);
    let start = arg_f64(vm, args, 3).unwrap_or(f64::NAN);
    let end = arg_f64(vm, args, 4).unwrap_or(f64::NAN);
    let anticlockwise = arg_bool(vm, args, 5);
    with_canvas_mut(vm, this, |c| {
        c.arc(x, y, r, start, end, anticlockwise);
        Ok(())
    })?;
    Ok(js_undef())
}

fn c2d_put_image_data(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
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

fn read_rect_args(vm: &Vm, args: &[JsValue]) -> (f64, f64, f64, f64) {
    (
        arg_f64(vm, args, 0).unwrap_or(f64::NAN),
        arg_f64(vm, args, 1).unwrap_or(f64::NAN),
        arg_f64(vm, args, 2).unwrap_or(f64::NAN),
        arg_f64(vm, args, 3).unwrap_or(f64::NAN),
    )
}

fn c2d_fill_rect(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let (x, y, w, h) = read_rect_args(vm, args);
    with_canvas_mut(vm, this, |c| {
        c.fill_rect(x, y, w, h);
        Ok(())
    })?;
    Ok(js_undef())
}

fn c2d_stroke_rect(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let (x, y, w, h) = read_rect_args(vm, args);
    with_canvas_mut(vm, this, |c| {
        c.stroke_rect(x, y, w, h);
        Ok(())
    })?;
    Ok(js_undef())
}

fn c2d_clear_rect(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let (x, y, w, h) = read_rect_args(vm, args);
    with_canvas_mut(vm, this, |c| {
        c.clear_rect(x, y, w, h);
        Ok(())
    })?;
    Ok(js_undef())
}

fn c2d_begin_path(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    with_canvas_mut(vm, this, |c| {
        c.begin_path();
        Ok(())
    })?;
    Ok(js_undef())
}

fn c2d_move_to(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let x = arg_f64(vm, args, 0).unwrap_or(f64::NAN);
    let y = arg_f64(vm, args, 1).unwrap_or(f64::NAN);
    with_canvas_mut(vm, this, |c| {
        c.move_to(x, y);
        Ok(())
    })?;
    Ok(js_undef())
}

fn c2d_line_to(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let x = arg_f64(vm, args, 0).unwrap_or(f64::NAN);
    let y = arg_f64(vm, args, 1).unwrap_or(f64::NAN);
    with_canvas_mut(vm, this, |c| {
        c.line_to(x, y);
        Ok(())
    })?;
    Ok(js_undef())
}

fn c2d_close_path(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    with_canvas_mut(vm, this, |c| {
        c.close_path();
        Ok(())
    })?;
    Ok(js_undef())
}

fn c2d_fill(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    with_canvas_mut(vm, this, |c| {
        c.fill();
        Ok(())
    })?;
    Ok(js_undef())
}

fn c2d_stroke(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    with_canvas_mut(vm, this, |c| {
        c.stroke();
        Ok(())
    })?;
    Ok(js_undef())
}

fn c2d_get_image_data(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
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

fn c2d_draw_image(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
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
