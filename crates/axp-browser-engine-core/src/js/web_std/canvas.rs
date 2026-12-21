//! Lazy `<canvas>.getContext('2d')` JS bindings backed by [`Canvas2D`].

use std::cell::RefCell;
use std::collections::HashMap;

use boa_engine::object::ObjectInitializer;
use boa_engine::object::builtins::JsUint8ClampedArray;
use boa_engine::property::Attribute;
use boa_engine::{
    Context, Finalize, JsArgs, JsData, JsNativeError, JsObject, JsResult, JsString, JsValue,
    NativeFunction, Trace, js_string,
};
use url::Url;

use crate::canvas2d::{Canvas2D, MAX_CANVAS_BYTES, MAX_CANVAS_DIM, MAX_TOTAL_CANVAS_BYTES};
use crate::js::dom_bridge::with_bridge;
use crate::js::element::{read_handle_from_value, require_live_handle};
use crate::js::iframe::with_doc_dom;

use super::helpers::{make_fn, read_str_arg};

const MAX_CANVAS_SURFACES: usize = 32;
const DEFAULT_CANVAS_WIDTH: u32 = 300;
const DEFAULT_CANVAS_HEIGHT: u32 = 150;

#[derive(Default, Trace, Finalize, JsData)]
struct CanvasStore {
    #[unsafe_ignore_trace]
    surfaces: RefCell<HashMap<(u32, u32), Canvas2D>>,
}

#[derive(Clone, Trace, Finalize, JsData)]
struct CanvasCtxHandle {
    #[unsafe_ignore_trace]
    slot: u32,
    #[unsafe_ignore_trace]
    generation: u32,
}

pub(super) fn install_canvas_store(context: &mut Context) {
    context.insert_data(CanvasStore::default());
    super::webgl2::install_webgl2_store(context);
}

/// Snapshot all allocated `<canvas>` 2D and WebGL2 RGBA8 buffers keyed by DOM slot index.
pub(crate) fn snapshot_canvas_frames(context: &mut Context) -> HashMap<u32, (u32, u32, Vec<u8>)> {
    let mut frames = HashMap::new();
    if let Some(store) = context.get_data::<CanvasStore>()
        && let Ok(mut map) = store.surfaces.try_borrow_mut()
    {
        for (&(slot, _gen), canvas) in map.iter_mut() {
            if let Some(frame) = canvas.snapshot_rgba() {
                frames.insert(slot, frame);
            }
        }
    }
    frames.extend(super::webgl2::snapshot_webgl2_frames(context));
    frames
}

/// Implementation of `canvas.getContext(contextId)` wired on `ElementHandle`.
///
/// Allocates the offscreen [`Canvas2D`] or [`crate::webgl2::WebGl2Context`] surface lazily
/// for live `<canvas>` elements.
pub(crate) fn element_get_context(
    this: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let handle = require_live_handle(this, context)?;
    let kind = args
        .get_or_undefined(0)
        .to_string(context)?
        .to_std_string_escaped();
    let is_webgl = kind == "webgl2" || kind == "webgl";
    if kind != "2d" && !is_webgl {
        return Ok(JsValue::null());
    }
    let dims = with_doc_dom(context, handle.doc_id, |state| {
        let node = state.dom.get_checked(handle.slot, handle.generation)?;
        if !node.tag().is_some_and(|t| t.eq_ignore_ascii_case("canvas")) {
            return None;
        }
        let width = parse_canvas_dim(node.attr("width"), DEFAULT_CANVAS_WIDTH);
        let height = parse_canvas_dim(node.attr("height"), DEFAULT_CANVAS_HEIGHT);
        Some((width, height))
    })?;
    let Some((width, height)) = dims else {
        return Ok(JsValue::null());
    };
    let key = (handle.slot, handle.generation);
    if is_webgl {
        let has_2d = context
            .get_data::<CanvasStore>()
            .and_then(|s| s.surfaces.try_borrow().ok())
            .is_some_and(|map| map.contains_key(&key));
        if has_2d {
            return Ok(JsValue::null());
        }
        return super::webgl2::get_webgl2_context(
            handle.slot,
            handle.generation,
            width,
            height,
            context,
        );
    }
    if super::webgl2::has_webgl2_context(handle.slot, handle.generation, context) {
        return Ok(JsValue::null());
    }
    {
        let store = context
            .get_data::<CanvasStore>()
            .ok_or_else(|| JsNativeError::error().with_message("canvas store not initialized"))?;
        let mut map = store
            .surfaces
            .try_borrow_mut()
            .map_err(|_| JsNativeError::error().with_message("canvas store re-entrancy error"))?;
        if !map.contains_key(&key) {
            if map.len() >= MAX_CANVAS_SURFACES {
                return Err(JsNativeError::range()
                    .with_message("maximum active canvas surfaces exceeded")
                    .into());
            }
            let surface = Canvas2D::new(width, height)
                .map_err(|e| JsNativeError::range().with_message(e.to_string()))?;
            let total_bytes: usize = map
                .values()
                .fold(0usize, |acc, c| acc.saturating_add(c.byte_len()));
            if total_bytes.saturating_add(surface.byte_len()) > MAX_TOTAL_CANVAS_BYTES {
                return Err(JsNativeError::range()
                    .with_message("maximum total canvas byte budget exceeded")
                    .into());
            }
            map.insert(key, surface);
        }
    }
    Ok(build_canvas_ctx_object(
        CanvasCtxHandle {
            slot: handle.slot,
            generation: handle.generation,
        },
        context,
    )
    .into())
}

fn parse_canvas_dim(raw: Option<&str>, default: u32) -> u32 {
    raw.and_then(|s| s.trim().parse::<u32>().ok())
        .unwrap_or(default)
}

fn build_canvas_ctx_object(handle: CanvasCtxHandle, ctx: &mut Context) -> JsObject {
    let attrs = Attribute::CONFIGURABLE | Attribute::ENUMERABLE;
    let fill_g = make_fn(ctx, "get fillStyle", 0, c2d_get_fill_style);
    let fill_s = make_fn(ctx, "set fillStyle", 1, c2d_set_fill_style);
    let stroke_g = make_fn(ctx, "get strokeStyle", 0, c2d_get_stroke_style);
    let stroke_s = make_fn(ctx, "set strokeStyle", 1, c2d_set_stroke_style);
    let lw_g = make_fn(ctx, "get lineWidth", 0, c2d_get_line_width);
    let lw_s = make_fn(ctx, "set lineWidth", 1, c2d_set_line_width);
    let ga_g = make_fn(ctx, "get globalAlpha", 0, c2d_get_global_alpha);
    let ga_s = make_fn(ctx, "set globalAlpha", 1, c2d_set_global_alpha);
    let mut init = ObjectInitializer::with_native_data(handle, ctx);
    init.accessor(js_string!("fillStyle"), Some(fill_g), Some(fill_s), attrs)
        .accessor(
            js_string!("strokeStyle"),
            Some(stroke_g),
            Some(stroke_s),
            attrs,
        )
        .accessor(js_string!("lineWidth"), Some(lw_g), Some(lw_s), attrs)
        .accessor(js_string!("globalAlpha"), Some(ga_g), Some(ga_s), attrs)
        .function(
            NativeFunction::from_fn_ptr(c2d_fill_rect),
            js_string!("fillRect"),
            4,
        )
        .function(
            NativeFunction::from_fn_ptr(c2d_stroke_rect),
            js_string!("strokeRect"),
            4,
        )
        .function(
            NativeFunction::from_fn_ptr(c2d_clear_rect),
            js_string!("clearRect"),
            4,
        )
        .function(
            NativeFunction::from_fn_ptr(c2d_begin_path),
            js_string!("beginPath"),
            0,
        )
        .function(
            NativeFunction::from_fn_ptr(c2d_move_to),
            js_string!("moveTo"),
            2,
        )
        .function(
            NativeFunction::from_fn_ptr(c2d_line_to),
            js_string!("lineTo"),
            2,
        )
        .function(NativeFunction::from_fn_ptr(c2d_arc), js_string!("arc"), 5);
    attach_canvas_state_and_curves(&mut init);
    init.function(
        NativeFunction::from_fn_ptr(c2d_close_path),
        js_string!("closePath"),
        0,
    )
    .function(NativeFunction::from_fn_ptr(c2d_fill), js_string!("fill"), 0)
    .function(
        NativeFunction::from_fn_ptr(c2d_stroke),
        js_string!("stroke"),
        0,
    )
    .function(
        NativeFunction::from_fn_ptr(c2d_get_image_data),
        js_string!("getImageData"),
        4,
    )
    .function(
        NativeFunction::from_fn_ptr(c2d_put_image_data),
        js_string!("putImageData"),
        3,
    )
    .function(
        NativeFunction::from_fn_ptr(c2d_draw_image),
        js_string!("drawImage"),
        3,
    )
    .build()
}

fn attach_canvas_state_and_curves(init: &mut ObjectInitializer<'_>) {
    init.function(
        NativeFunction::from_fn_ptr(c2d_quadratic_curve_to),
        js_string!("quadraticCurveTo"),
        4,
    )
    .function(
        NativeFunction::from_fn_ptr(c2d_bezier_curve_to),
        js_string!("bezierCurveTo"),
        6,
    )
    .function(
        NativeFunction::from_fn_ptr(c2d_create_linear_gradient),
        js_string!("createLinearGradient"),
        4,
    )
    .function(NativeFunction::from_fn_ptr(c2d_noop), js_string!("save"), 0)
    .function(
        NativeFunction::from_fn_ptr(c2d_noop),
        js_string!("restore"),
        0,
    )
    .function(
        NativeFunction::from_fn_ptr(c2d_noop),
        js_string!("translate"),
        2,
    )
    .function(
        NativeFunction::from_fn_ptr(c2d_noop),
        js_string!("rotate"),
        1,
    )
    .function(
        NativeFunction::from_fn_ptr(c2d_noop),
        js_string!("scale"),
        2,
    )
    .function(NativeFunction::from_fn_ptr(c2d_noop), js_string!("clip"), 0)
    .function(
        NativeFunction::from_fn_ptr(c2d_noop),
        js_string!("setLineDash"),
        1,
    )
    .function(
        NativeFunction::from_fn_ptr(c2d_arc_to),
        js_string!("arcTo"),
        5,
    )
    .function(
        NativeFunction::from_fn_ptr(c2d_ellipse),
        js_string!("ellipse"),
        7,
    )
    .function(NativeFunction::from_fn_ptr(c2d_rect), js_string!("rect"), 4)
    .property(js_string!("lineCap"), js_string!("butt"), Attribute::all())
    .property(
        js_string!("lineJoin"),
        js_string!("miter"),
        Attribute::all(),
    )
    .property(
        js_string!("lineDashOffset"),
        JsValue::from(0.0),
        Attribute::all(),
    );
}

fn with_canvas_mut<R>(
    this: &JsValue,
    ctx: &Context,
    f: impl FnOnce(&mut Canvas2D) -> JsResult<R>,
) -> JsResult<R> {
    let obj = this
        .as_object()
        .ok_or_else(|| JsNativeError::typ().with_message("invalid CanvasRenderingContext2D"))?;
    let handle = obj
        .downcast_ref::<CanvasCtxHandle>()
        .ok_or_else(|| JsNativeError::typ().with_message("invalid CanvasRenderingContext2D"))?;
    let key = (handle.slot, handle.generation);
    let store = ctx
        .get_data::<CanvasStore>()
        .ok_or_else(|| JsNativeError::error().with_message("canvas store not initialized"))?;
    let mut map = store
        .surfaces
        .try_borrow_mut()
        .map_err(|_| JsNativeError::error().with_message("canvas store re-entrancy error"))?;
    let canvas = map
        .get_mut(&key)
        .ok_or_else(|| JsNativeError::error().with_message("canvas surface not found"))?;
    f(canvas)
}

fn c2d_get_fill_style(this: &JsValue, _args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let s = with_canvas_mut(this, ctx, |c| Ok(c.fill_style().to_owned()))?;
    Ok(JsString::from(s).into())
}

fn read_paint_style(args: &[JsValue], label: &str, ctx: &mut Context) -> JsResult<String> {
    let val = args.get_or_undefined(0);
    if let Some(obj) = val.as_object()
        && let Ok(stop) = obj.get(js_string!("__axp_last_color"), ctx)
        && stop.is_string()
    {
        return Ok(stop.to_string(ctx)?.to_std_string_escaped());
    }
    read_str_arg(args, 0, label, ctx)
}

fn c2d_set_fill_style(this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let s = read_paint_style(args, "fillStyle", ctx)?;
    with_canvas_mut(this, ctx, |c| {
        c.set_fill_style(&s);
        Ok(())
    })?;
    Ok(JsValue::undefined())
}

fn c2d_get_stroke_style(this: &JsValue, _args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let s = with_canvas_mut(this, ctx, |c| Ok(c.stroke_style().to_owned()))?;
    Ok(JsString::from(s).into())
}

fn c2d_set_stroke_style(this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let s = read_paint_style(args, "strokeStyle", ctx)?;
    with_canvas_mut(this, ctx, |c| {
        c.set_stroke_style(&s);
        Ok(())
    })?;
    Ok(JsValue::undefined())
}

fn c2d_noop(_this: &JsValue, _args: &[JsValue], _ctx: &mut Context) -> JsResult<JsValue> {
    Ok(JsValue::undefined())
}

fn c2d_quadratic_curve_to(
    this: &JsValue,
    args: &[JsValue],
    ctx: &mut Context,
) -> JsResult<JsValue> {
    let x = args.get_or_undefined(2).to_number(ctx).unwrap_or(0.0);
    let y = args.get_or_undefined(3).to_number(ctx).unwrap_or(0.0);
    with_canvas_mut(this, ctx, |c| {
        c.line_to(x, y);
        Ok(())
    })?;
    Ok(JsValue::undefined())
}

fn c2d_bezier_curve_to(this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let x = args.get_or_undefined(4).to_number(ctx).unwrap_or(0.0);
    let y = args.get_or_undefined(5).to_number(ctx).unwrap_or(0.0);
    with_canvas_mut(this, ctx, |c| {
        c.line_to(x, y);
        Ok(())
    })?;
    Ok(JsValue::undefined())
}

fn c2d_arc_to(this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let x2 = args.get_or_undefined(2).to_number(ctx).unwrap_or(0.0);
    let y2 = args.get_or_undefined(3).to_number(ctx).unwrap_or(0.0);
    with_canvas_mut(this, ctx, |c| {
        c.line_to(x2, y2);
        Ok(())
    })?;
    Ok(JsValue::undefined())
}

fn c2d_ellipse(this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let x = args.get_or_undefined(0).to_number(ctx)?;
    let y = args.get_or_undefined(1).to_number(ctx)?;
    let rx = args.get_or_undefined(2).to_number(ctx)?;
    let ry = args.get_or_undefined(3).to_number(ctx)?;
    let start = args.get_or_undefined(5).to_number(ctx)?;
    let end = args.get_or_undefined(6).to_number(ctx)?;
    let anticlockwise = args.get_or_undefined(7).to_boolean();
    let r = if rx.is_finite() && ry.is_finite() {
        rx.max(ry)
    } else {
        rx
    };
    with_canvas_mut(this, ctx, |c| {
        c.arc(x, y, r, start, end, anticlockwise);
        Ok(())
    })?;
    Ok(JsValue::undefined())
}

fn c2d_rect(this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let (x, y, w, h) = read_rect_args(args, ctx)?;
    with_canvas_mut(this, ctx, |c| {
        c.move_to(x, y);
        c.line_to(x + w, y);
        c.line_to(x + w, y + h);
        c.line_to(x, y + h);
        c.close_path();
        Ok(())
    })?;
    Ok(JsValue::undefined())
}

fn c2d_create_linear_gradient(
    _this: &JsValue,
    _args: &[JsValue],
    ctx: &mut Context,
) -> JsResult<JsValue> {
    let grad = ObjectInitializer::new(ctx)
        .property(
            js_string!("__axp_last_color"),
            js_string!("#000"),
            Attribute::all(),
        )
        .function(
            NativeFunction::from_fn_ptr(grad_add_color_stop),
            js_string!("addColorStop"),
            2,
        )
        .build();
    Ok(grad.into())
}

fn grad_add_color_stop(this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    if let Some(obj) = this.as_object() {
        let color = args.get_or_undefined(1).to_string(ctx)?;
        let _ = obj.set(js_string!("__axp_last_color"), color, false, ctx);
    }
    Ok(JsValue::undefined())
}

fn c2d_get_line_width(this: &JsValue, _args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let w = with_canvas_mut(this, ctx, |c| Ok(c.line_width()))?;
    Ok(JsValue::from(w))
}

fn c2d_set_line_width(this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let w = args.get_or_undefined(0).to_number(ctx)?;
    with_canvas_mut(this, ctx, |c| {
        c.set_line_width(w);
        Ok(())
    })?;
    Ok(JsValue::undefined())
}

fn c2d_get_global_alpha(this: &JsValue, _args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let a = with_canvas_mut(this, ctx, |c| Ok(c.global_alpha()))?;
    Ok(JsValue::from(a))
}

fn c2d_set_global_alpha(this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let a = args.get_or_undefined(0).to_number(ctx)?;
    with_canvas_mut(this, ctx, |c| {
        c.set_global_alpha(a);
        Ok(())
    })?;
    Ok(JsValue::undefined())
}

fn c2d_arc(this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let x = args.get_or_undefined(0).to_number(ctx)?;
    let y = args.get_or_undefined(1).to_number(ctx)?;
    let r = args.get_or_undefined(2).to_number(ctx)?;
    let start = args.get_or_undefined(3).to_number(ctx)?;
    let end = args.get_or_undefined(4).to_number(ctx)?;
    let anticlockwise = args.get_or_undefined(5).to_boolean();
    with_canvas_mut(this, ctx, |c| {
        c.arc(x, y, r, start, end, anticlockwise);
        Ok(())
    })?;
    Ok(JsValue::undefined())
}

fn c2d_put_image_data(this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let img_obj = args
        .get_or_undefined(0)
        .as_object()
        .ok_or_else(|| JsNativeError::typ().with_message("putImageData expects ImageData"))?;
    let dx = args.get_or_undefined(1).to_i32(ctx)?;
    let dy = args.get_or_undefined(2).to_i32(ctx)?;
    let w = img_obj.get(js_string!("width"), ctx)?.to_u32(ctx)?;
    let h = img_obj.get(js_string!("height"), ctx)?.to_u32(ctx)?;
    if w == 0 || h == 0 {
        return Err(JsNativeError::range()
            .with_message("ImageData width and height must be non-zero")
            .into());
    }
    if w > MAX_CANVAS_DIM || h > MAX_CANVAS_DIM {
        return Err(JsNativeError::range()
            .with_message("ImageData dimensions exceed maximum")
            .into());
    }
    let expected = w
        .checked_mul(h)
        .and_then(|px| px.checked_mul(4))
        .ok_or_else(|| JsNativeError::range().with_message("ImageData size overflow"))?;
    if (expected as usize) > MAX_CANVAS_BYTES {
        return Err(JsNativeError::range()
            .with_message("ImageData byte size exceeds maximum")
            .into());
    }
    let data_val = img_obj.get(js_string!("data"), ctx)?;
    let data_obj = data_val
        .as_object()
        .ok_or_else(|| JsNativeError::typ().with_message("ImageData.data must be array-like"))?;
    let len = data_obj.get(js_string!("length"), ctx)?.to_u32(ctx)?;
    if len < expected {
        return Err(JsNativeError::range()
            .with_message("ImageData.data length too short")
            .into());
    }
    let mut bytes = Vec::with_capacity(expected as usize);
    for idx in 0..expected {
        let v = data_obj.get(idx, ctx)?.to_u32(ctx)?;
        bytes.push(v.min(255) as u8);
    }
    with_canvas_mut(this, ctx, |c| {
        c.put_image_data(w, h, &bytes, dx, dy);
        Ok(())
    })?;
    Ok(JsValue::undefined())
}

fn read_rect_args(args: &[JsValue], ctx: &mut Context) -> JsResult<(f64, f64, f64, f64)> {
    Ok((
        args.get_or_undefined(0).to_number(ctx)?,
        args.get_or_undefined(1).to_number(ctx)?,
        args.get_or_undefined(2).to_number(ctx)?,
        args.get_or_undefined(3).to_number(ctx)?,
    ))
}

fn c2d_fill_rect(this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let (x, y, w, h) = read_rect_args(args, ctx)?;
    with_canvas_mut(this, ctx, |c| {
        c.fill_rect(x, y, w, h);
        Ok(())
    })?;
    Ok(JsValue::undefined())
}

fn c2d_stroke_rect(this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let (x, y, w, h) = read_rect_args(args, ctx)?;
    with_canvas_mut(this, ctx, |c| {
        c.stroke_rect(x, y, w, h);
        Ok(())
    })?;
    Ok(JsValue::undefined())
}

fn c2d_clear_rect(this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let (x, y, w, h) = read_rect_args(args, ctx)?;
    with_canvas_mut(this, ctx, |c| {
        c.clear_rect(x, y, w, h);
        Ok(())
    })?;
    Ok(JsValue::undefined())
}

fn c2d_begin_path(this: &JsValue, _args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    with_canvas_mut(this, ctx, |c| {
        c.begin_path();
        Ok(())
    })?;
    Ok(JsValue::undefined())
}

fn c2d_move_to(this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let x = args.get_or_undefined(0).to_number(ctx)?;
    let y = args.get_or_undefined(1).to_number(ctx)?;
    with_canvas_mut(this, ctx, |c| {
        c.move_to(x, y);
        Ok(())
    })?;
    Ok(JsValue::undefined())
}

fn c2d_line_to(this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let x = args.get_or_undefined(0).to_number(ctx)?;
    let y = args.get_or_undefined(1).to_number(ctx)?;
    with_canvas_mut(this, ctx, |c| {
        c.line_to(x, y);
        Ok(())
    })?;
    Ok(JsValue::undefined())
}

fn c2d_close_path(this: &JsValue, _args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    with_canvas_mut(this, ctx, |c| {
        c.close_path();
        Ok(())
    })?;
    Ok(JsValue::undefined())
}

fn c2d_fill(this: &JsValue, _args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    with_canvas_mut(this, ctx, |c| {
        c.fill();
        Ok(())
    })?;
    Ok(JsValue::undefined())
}

fn c2d_stroke(this: &JsValue, _args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    with_canvas_mut(this, ctx, |c| {
        c.stroke();
        Ok(())
    })?;
    Ok(JsValue::undefined())
}

fn c2d_get_image_data(this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let sx = args.get_or_undefined(0).to_i32(ctx)?;
    let sy = args.get_or_undefined(1).to_i32(ctx)?;
    let sw = args.get_or_undefined(2).to_i32(ctx)?;
    let sh = args.get_or_undefined(3).to_i32(ctx)?;
    let img = with_canvas_mut(this, ctx, |c| {
        c.get_image_data(sx, sy, sw, sh)
            .map_err(|e| JsNativeError::error().with_message(e.to_string()).into())
    })?;
    let data_arr = JsUint8ClampedArray::from_iter(img.data, ctx)?;
    Ok(ObjectInitializer::new(ctx)
        .property(
            js_string!("width"),
            JsValue::from(img.width),
            Attribute::READONLY | Attribute::ENUMERABLE,
        )
        .property(
            js_string!("height"),
            JsValue::from(img.height),
            Attribute::READONLY | Attribute::ENUMERABLE,
        )
        .property(
            js_string!("data"),
            data_arr,
            Attribute::READONLY | Attribute::ENUMERABLE,
        )
        .build()
        .into())
}

fn c2d_draw_image(this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let img_arg = args.get_or_undefined(0);
    if let Some(src) = extract_image_src(img_arg, ctx)?
        && is_cross_origin_src(&src, ctx)?
    {
        with_canvas_mut(this, ctx, |c| {
            c.mark_tainted();
            Ok(())
        })?;
    }
    Ok(JsValue::undefined())
}

fn extract_image_src(val: &JsValue, ctx: &mut Context) -> JsResult<Option<String>> {
    if let Some(handle) = read_handle_from_value(val) {
        return with_doc_dom(ctx, handle.doc_id, |state| {
            let node = state.dom.get_checked(handle.slot, handle.generation)?;
            node.attr("src").map(str::to_owned)
        });
    }
    if let Some(obj) = val.as_object() {
        let src_val = obj.get(js_string!("src"), ctx)?;
        if !src_val.is_undefined() && !src_val.is_null() {
            let src = src_val.to_string(ctx)?.to_std_string_escaped();
            return Ok(Some(src));
        }
    }
    Ok(None)
}

fn is_cross_origin_src(src: &str, ctx: &Context) -> JsResult<bool> {
    let trimmed = src.trim();
    if trimmed.is_empty() {
        return Ok(false);
    }
    let base = with_bridge(ctx, |state| state.base_url.clone())?;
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
