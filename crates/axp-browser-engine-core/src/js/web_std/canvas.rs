//! Lazy `<canvas>.getContext('2d')` JS bindings backed by [`Canvas2D`] for `ecmar`.

use std::any::Any;
use std::collections::HashMap;

use ecmar::heap::TypedArrayKind;
use ecmar::{EcmaResult, Handle, HostData, JsValue, Vm};
use url::Url;

use crate::canvas2d::{Canvas2D, MAX_CANVAS_BYTES, MAX_CANVAS_DIM, MAX_TOTAL_CANVAS_BYTES};
use crate::js::dom_bridge::with_bridge;
use crate::js::ecmar_rt::{
    alloc_array, alloc_object, arg, arg_bool, arg_f64, arg_str, define_accessor, define_method,
    define_readonly_prop, get_prop, get_this_data, get_this_data_mut, get_vm_data, get_vm_data_mut,
    install_host_data_object, js_null, js_num, js_str, js_undef, range_error, set_prop,
    set_vm_data, type_error,
};
use crate::js::element::{read_handle_from_value, require_live_handle};
use crate::js::iframe::with_doc_dom;

use super::helpers::{alloc_typed_array, read_str_arg};

const MAX_CANVAS_SURFACES: usize = 32;
const MAX_LINE_DASH_SEGMENTS: usize = 256;
const DEFAULT_CANVAS_WIDTH: u32 = 300;
const DEFAULT_CANVAS_HEIGHT: u32 = 150;
const IDENTITY_TRANSFORM: [f64; 6] = [1.0, 0.0, 0.0, 1.0, 0.0, 0.0];

#[derive(Default)]
struct CanvasStore {
    surfaces: HashMap<(u32, u32), Canvas2D>,
}

#[derive(Clone)]
struct CanvasCtxHandle {
    slot: u32,
    generation: u32,
    transform: [f64; 6],
    line_dash: Vec<f64>,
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
        this,
        CanvasCtxHandle {
            slot: handle.slot,
            generation: handle.generation,
            transform: IDENTITY_TRANSFORM,
            line_dash: Vec::new(),
        },
    )?;
    Ok(JsValue::from_handle(obj))
}

fn parse_canvas_dim(raw: Option<&str>, default: u32) -> u32 {
    raw.and_then(|s| s.trim().parse::<u32>().ok())
        .unwrap_or(default)
}

fn build_canvas_ctx_object(
    vm: &mut Vm,
    canvas_val: JsValue,
    handle: CanvasCtxHandle,
) -> EcmaResult<Handle> {
    let obj = install_host_data_object(vm, vm.object_proto(), handle)?;
    define_readonly_prop(vm, obj, "canvas", canvas_val)?;
    type Method = fn(&mut Vm, JsValue, &[JsValue]) -> EcmaResult<JsValue>;
    let accessors: &[(&str, Method, Method)] = &[
        ("fillStyle", c2d_get_fill_style, c2d_set_fill_style),
        ("strokeStyle", c2d_get_stroke_style, c2d_set_stroke_style),
        ("lineWidth", c2d_get_line_width, c2d_set_line_width),
        ("globalAlpha", c2d_get_global_alpha, c2d_set_global_alpha),
    ];
    for &(name, get, set) in accessors {
        define_accessor(vm, obj, name, Some(Box::new(get)), Some(Box::new(set)))?;
    }
    attach_canvas_methods(vm, obj)?;
    init_canvas_props(vm, obj)?;
    Ok(obj)
}

fn init_canvas_props(vm: &mut Vm, obj: Handle) -> EcmaResult<()> {
    for (name, val) in [
        ("lineCap", "butt"),
        ("lineJoin", "miter"),
        ("font", "10px sans-serif"),
        ("textAlign", "start"),
        ("textBaseline", "alphabetic"),
        ("direction", "ltr"),
        ("shadowColor", "rgba(0, 0, 0, 0)"),
    ] {
        let s = js_str(vm, val)?;
        set_prop(vm, obj, name, s)?;
    }
    for name in [
        "lineDashOffset",
        "shadowBlur",
        "shadowOffsetX",
        "shadowOffsetY",
    ] {
        set_prop(vm, obj, name, js_num(0.0))?;
    }
    Ok(())
}

fn attach_canvas_methods(vm: &mut Vm, obj: Handle) -> EcmaResult<()> {
    type Method = fn(&mut Vm, JsValue, &[JsValue]) -> EcmaResult<JsValue>;
    let methods: &[(&str, Method)] = &[
        ("fillRect", c2d_fill_rect),
        ("strokeRect", c2d_stroke_rect),
        ("clearRect", c2d_clear_rect),
        ("beginPath", c2d_begin_path),
        ("moveTo", c2d_move_to),
        ("lineTo", c2d_line_to),
        ("arc", c2d_arc),
        ("quadraticCurveTo", c2d_quadratic_curve_to),
        ("bezierCurveTo", c2d_bezier_curve_to),
        ("createLinearGradient", c2d_create_linear_gradient),
        ("save", c2d_noop),
        ("restore", c2d_noop),
        ("translate", c2d_noop),
        ("rotate", c2d_noop),
        ("scale", c2d_noop),
        ("clip", c2d_noop),
        ("setLineDash", c2d_set_line_dash),
        ("getLineDash", c2d_get_line_dash),
        ("measureText", c2d_measure_text),
        ("fillText", c2d_fill_or_stroke_text),
        ("strokeText", c2d_fill_or_stroke_text),
        ("setTransform", c2d_set_transform),
        ("resetTransform", c2d_reset_transform),
        ("transform", c2d_transform),
        ("getTransform", c2d_get_transform),
        ("arcTo", c2d_arc_to),
        ("ellipse", c2d_ellipse),
        ("rect", c2d_rect),
        ("closePath", c2d_close_path),
        ("fill", c2d_fill),
        ("stroke", c2d_stroke),
        ("getImageData", c2d_get_image_data),
        ("putImageData", c2d_put_image_data),
        ("drawImage", c2d_draw_image),
    ];
    for &(name, f) in methods {
        define_method(vm, obj, name, Box::new(f))?;
    }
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

fn with_canvas_void(
    vm: &mut Vm,
    this: JsValue,
    f: impl FnOnce(&mut Canvas2D),
) -> EcmaResult<JsValue> {
    with_canvas_mut(vm, this, |c| {
        f(c);
        Ok(())
    })?;
    Ok(js_undef())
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
    with_canvas_void(vm, this, |c| {
        let _ = c.set_fill_style(&s);
    })
}

fn c2d_get_stroke_style(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let s = with_canvas_mut(vm, this, |c| Ok(c.stroke_style().to_owned()))?;
    js_str(vm, &s)
}

fn c2d_set_stroke_style(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let s = read_paint_style(vm, args, "strokeStyle")?;
    with_canvas_void(vm, this, |c| {
        let _ = c.set_stroke_style(&s);
    })
}

fn c2d_noop(_vm: &mut Vm, _this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    Ok(js_undef())
}

fn ctx_ref(vm: &Vm, this: JsValue) -> EcmaResult<&CanvasCtxHandle> {
    get_this_data(vm, this).ok_or_else(|| type_error("invalid CanvasRenderingContext2D"))
}

fn ctx_mut(vm: &mut Vm, this: JsValue) -> EcmaResult<&mut CanvasCtxHandle> {
    get_this_data_mut(vm, this).ok_or_else(|| type_error("invalid CanvasRenderingContext2D"))
}

fn parse_font_px(font: &str) -> f64 {
    for token in font.split([' ', '\t', '/']) {
        let idx = token
            .find(|c: char| !c.is_ascii_digit() && c != '.')
            .unwrap_or(token.len());
        let Ok(num) = token[..idx].parse::<f64>() else {
            continue;
        };
        let scale = match token[idx..].to_ascii_lowercase().as_str() {
            "px" => 1.0,
            "pt" => 96.0 / 72.0,
            "em" | "rem" => 16.0,
            "%" => 0.16,
            _ => continue,
        };
        if (num * scale).is_finite() && num > 0.0 {
            return num * scale;
        }
    }
    10.0
}

fn set_num_props(vm: &mut Vm, obj: Handle, pairs: &[(&str, f64)]) -> EcmaResult<()> {
    for &(k, v) in pairs {
        set_prop(vm, obj, k, js_num(v))?;
    }
    Ok(())
}

fn c2d_measure_text(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let text = arg_str(vm, args, 0);
    let font_val = this
        .as_handle()
        .map(|h| get_prop(vm, h, "font"))
        .transpose()?;
    let font_px = font_val
        .filter(|v| !v.is_nullish())
        .map_or(10.0, |v| parse_font_px(&vm.format_value(v)));
    let (width, ascent, descent) = (
        text.chars().count() as f64 * font_px * 0.6,
        font_px * 0.8,
        font_px * 0.2,
    );
    let metrics = alloc_object(vm)?;
    set_num_props(
        vm,
        metrics,
        &[
            ("width", width),
            ("actualBoundingBoxLeft", 0.0),
            ("actualBoundingBoxRight", width),
            ("fontBoundingBoxAscent", ascent),
            ("fontBoundingBoxDescent", descent),
            ("actualBoundingBoxAscent", ascent),
            ("actualBoundingBoxDescent", descent),
        ],
    )?;
    Ok(JsValue::from_handle(metrics))
}

fn c2d_fill_or_stroke_text(vm: &mut Vm, _this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let _valid = arg_f64(vm, args, 1).is_some_and(f64::is_finite)
        && arg_f64(vm, args, 2).is_some_and(f64::is_finite)
        && arg_f64(vm, args, 3).is_none_or(|w| w.is_finite() && w > 0.0);
    Ok(js_undef())
}

fn read_matrix_prop(vm: &mut Vm, obj: Handle, k: &str, alt: &str, def: f64) -> EcmaResult<f64> {
    let v = get_prop(vm, obj, k)?;
    if !v.is_undefined() {
        return Ok(vm.to_number(v));
    }
    let a = get_prop(vm, obj, alt)?;
    Ok(if a.is_undefined() {
        def
    } else {
        vm.to_number(a)
    })
}

fn read_six_args(vm: &Vm, args: &[JsValue]) -> Option<[f64; 6]> {
    let m = [0, 1, 2, 3, 4, 5].map(|i| arg_f64(vm, args, i).unwrap_or(f64::NAN));
    m.iter().all(|v| v.is_finite()).then_some(m)
}

fn read_matrix_args(vm: &mut Vm, args: &[JsValue]) -> EcmaResult<Option<[f64; 6]>> {
    if args.is_empty() {
        return Ok(Some(IDENTITY_TRANSFORM));
    }
    if args.len() == 1 {
        let Some(obj) = arg(args, 0).as_handle() else {
            return Ok(None);
        };
        let m = [
            read_matrix_prop(vm, obj, "a", "m11", 1.0)?,
            read_matrix_prop(vm, obj, "b", "m12", 0.0)?,
            read_matrix_prop(vm, obj, "c", "m21", 0.0)?,
            read_matrix_prop(vm, obj, "d", "m22", 1.0)?,
            read_matrix_prop(vm, obj, "e", "m41", 0.0)?,
            read_matrix_prop(vm, obj, "f", "m42", 0.0)?,
        ];
        return Ok(m.iter().all(|v| v.is_finite()).then_some(m));
    }
    Ok(read_six_args(vm, args))
}

fn c2d_set_transform(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    if let Some(m) = read_matrix_args(vm, args)? {
        ctx_mut(vm, this)?.transform = m;
    }
    Ok(js_undef())
}

fn c2d_reset_transform(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    ctx_mut(vm, this)?.transform = IDENTITY_TRANSFORM;
    Ok(js_undef())
}

fn c2d_transform(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let Some([a2, b2, c2, d2, e2, f2]) = read_six_args(vm, args) else {
        return Ok(js_undef());
    };
    let data = ctx_mut(vm, this)?;
    let [a1, b1, c1, d1, e1, f1] = data.transform;
    data.transform = [
        a1 * a2 + c1 * b2,
        b1 * a2 + d1 * b2,
        a1 * c2 + c1 * d2,
        b1 * c2 + d1 * d2,
        a1 * e2 + c1 * f2 + e1,
        b1 * e2 + d1 * f2 + f1,
    ];
    Ok(js_undef())
}

fn c2d_get_transform(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let [a, b, c, d, e, f] = ctx_ref(vm, this)?.transform;
    let obj = alloc_object(vm)?;
    let pairs = [
        ("a", a),
        ("b", b),
        ("c", c),
        ("d", d),
        ("e", e),
        ("f", f),
        ("m11", a),
        ("m12", b),
        ("m21", c),
        ("m22", d),
        ("m41", e),
        ("m42", f),
    ];
    set_num_props(vm, obj, &pairs)?;
    Ok(JsValue::from_handle(obj))
}

fn c2d_set_line_dash(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let Some(arr) = arg(args, 0).as_handle() else {
        return Ok(js_undef());
    };
    let len_val = get_prop(vm, arr, "length")?;
    let len = (vm.to_number(len_val).max(0.0) as usize).min(MAX_LINE_DASH_SEGMENTS);
    let mut segs = Vec::with_capacity(len);
    for i in 0..len {
        let v = get_prop(vm, arr, &i.to_string())?;
        let n = vm.to_number(v);
        if !n.is_finite() || n < 0.0 {
            return Ok(js_undef());
        }
        segs.push(n);
    }
    if segs.len() % 2 == 1 {
        segs.extend_from_within(..);
    }
    ctx_mut(vm, this)?.line_dash = segs;
    Ok(js_undef())
}

fn c2d_get_line_dash(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let vals = ctx_ref(vm, this)?
        .line_dash
        .iter()
        .copied()
        .map(js_num)
        .collect();
    let arr = alloc_array(vm, vals)?;
    Ok(JsValue::from_handle(arr))
}

fn c2d_quadratic_curve_to(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let (x, y) = (
        arg_f64(vm, args, 2).unwrap_or(0.0),
        arg_f64(vm, args, 3).unwrap_or(0.0),
    );
    with_canvas_void(vm, this, |c| c.line_to(x, y))
}

fn c2d_bezier_curve_to(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let (x, y) = (
        arg_f64(vm, args, 4).unwrap_or(0.0),
        arg_f64(vm, args, 5).unwrap_or(0.0),
    );
    with_canvas_void(vm, this, |c| c.line_to(x, y))
}

fn c2d_arc_to(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let (x, y) = (
        arg_f64(vm, args, 2).unwrap_or(0.0),
        arg_f64(vm, args, 3).unwrap_or(0.0),
    );
    with_canvas_void(vm, this, |c| c.line_to(x, y))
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
    with_canvas_void(vm, this, |c| c.arc(x, y, r, start, end, anticlockwise))
}

fn c2d_rect(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let (x, y, w, h) = read_rect_args(vm, args);
    with_canvas_void(vm, this, |c| {
        c.move_to(x, y);
        c.line_to(x + w, y);
        c.line_to(x + w, y + h);
        c.line_to(x, y + h);
        c.close_path();
    })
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
    with_canvas_void(vm, this, |c| c.set_line_width(w))
}

fn c2d_get_global_alpha(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let a = with_canvas_mut(vm, this, |c| Ok(c.global_alpha()))?;
    Ok(js_num(a))
}

fn c2d_set_global_alpha(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let a = arg_f64(vm, args, 0).unwrap_or(f64::NAN);
    with_canvas_void(vm, this, |c| c.set_global_alpha(a))
}

fn c2d_arc(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let x = arg_f64(vm, args, 0).unwrap_or(f64::NAN);
    let y = arg_f64(vm, args, 1).unwrap_or(f64::NAN);
    let r = arg_f64(vm, args, 2).unwrap_or(f64::NAN);
    let start = arg_f64(vm, args, 3).unwrap_or(f64::NAN);
    let end = arg_f64(vm, args, 4).unwrap_or(f64::NAN);
    let anticlockwise = arg_bool(vm, args, 5);
    with_canvas_void(vm, this, |c| c.arc(x, y, r, start, end, anticlockwise))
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
    with_canvas_void(vm, this, |c| c.fill_rect(x, y, w, h))
}

fn c2d_stroke_rect(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let (x, y, w, h) = read_rect_args(vm, args);
    with_canvas_void(vm, this, |c| c.stroke_rect(x, y, w, h))
}

fn c2d_clear_rect(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let (x, y, w, h) = read_rect_args(vm, args);
    with_canvas_void(vm, this, |c| c.clear_rect(x, y, w, h))
}

fn c2d_begin_path(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    with_canvas_void(vm, this, Canvas2D::begin_path)
}

fn c2d_move_to(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let (x, y) = (
        arg_f64(vm, args, 0).unwrap_or(f64::NAN),
        arg_f64(vm, args, 1).unwrap_or(f64::NAN),
    );
    with_canvas_void(vm, this, |c| c.move_to(x, y))
}

fn c2d_line_to(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let (x, y) = (
        arg_f64(vm, args, 0).unwrap_or(f64::NAN),
        arg_f64(vm, args, 1).unwrap_or(f64::NAN),
    );
    with_canvas_void(vm, this, |c| c.line_to(x, y))
}

fn c2d_close_path(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    with_canvas_void(vm, this, Canvas2D::close_path)
}

fn c2d_fill(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    with_canvas_void(vm, this, Canvas2D::fill)
}

fn c2d_stroke(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    with_canvas_void(vm, this, Canvas2D::stroke)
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
