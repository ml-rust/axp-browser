//! Lazy `<canvas>.getContext('2d')` JS bindings backed by [`Canvas2D`] for `ecmar`.

use std::any::Any;
use std::collections::HashMap;

use ecmar::{EcmaResult, Handle, HostData, JsValue, Vm};

use crate::canvas2d::{Canvas2D, MAX_TOTAL_CANVAS_BYTES};
use crate::js::ecmar_rt::{
    StatelessMethodFn, alloc_array, alloc_object, arg, arg_bool, arg_f64, arg_str, define_method,
    define_readonly_prop, define_stateless_accessor, define_stateless_method, get_prop,
    get_this_data, get_this_data_mut, get_vm_data, get_vm_data_mut, install_host_data_object,
    js_null, js_num, js_str, js_undef, pin_internal_gc_root, range_error, set_prop, set_vm_data,
    type_error,
};
use crate::js::element::require_live_handle;
use crate::js::iframe::with_doc_dom;

use super::helpers::read_str_arg;
use super::path2d::{extract_path2d_commands, push_rect_on_canvas, replay_commands_on_canvas};

const MAX_CANVAS_SURFACES: usize = 256;
const MAX_LINE_DASH_SEGMENTS: usize = 256;
pub(super) const DEFAULT_CANVAS_WIDTH: u32 = 300;
pub(super) const DEFAULT_CANVAS_HEIGHT: u32 = 150;
const IDENTITY_TRANSFORM: [f64; 6] = [1.0, 0.0, 0.0, 1.0, 0.0, 0.0];

struct CanvasCtxCacheRoot(Handle);

#[derive(Default)]
struct CanvasCtxCache {
    proto: Option<Handle>,
    contexts: HashMap<(Option<u32>, u32, u32), Handle>,
}

impl HostData for CanvasCtxCache {
    fn as_any(&self) -> &dyn Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }

    fn trace(&self, visitor: &mut dyn FnMut(JsValue)) {
        if let Some(proto) = self.proto {
            visitor(JsValue::from_handle(proto));
        }
        for &ctx in self.contexts.values() {
            visitor(JsValue::from_handle(ctx));
        }
    }
}

#[derive(Default)]
struct CanvasStore {
    surfaces: HashMap<(Option<u32>, u32, u32), Canvas2D>,
}

#[derive(Clone)]
struct CanvasCtxHandle {
    doc_id: Option<u32>,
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

/// Evict cached 2D/WebGL canvas contexts and pixel surfaces belonging to child iframe `doc_id`.
pub(crate) fn evict_doc_canvas_contexts(vm: &mut Vm, doc_id: u32) {
    if let Some(root) = get_vm_data::<CanvasCtxCacheRoot>(vm).map(|r| r.0)
        && let Some(cache) = vm.host_data_mut::<CanvasCtxCache>(root)
    {
        cache.contexts.retain(|&(d, _, _), _| d != Some(doc_id));
    }
    if let Some(store) = get_vm_data_mut::<CanvasStore>(vm) {
        store.surfaces.retain(|&(d, _, _), _| d != Some(doc_id));
    }
    super::canvas_export::evict_doc_to_blob_tasks(vm, doc_id);
    super::webgl2::evict_doc_webgl2_contexts(vm, doc_id);
}

pub(super) fn with_surface_mut<R>(
    vm: &mut Vm,
    key: (Option<u32>, u32, u32),
    f: impl FnOnce(&mut Canvas2D) -> R,
) -> Option<R> {
    let store = get_vm_data_mut::<CanvasStore>(vm)?;
    let surface = store.surfaces.get_mut(&key)?;
    Some(f(surface))
}

/// Snapshot all allocated `<canvas>` 2D and WebGL2 RGBA8 buffers keyed by DOM slot index.
pub(crate) fn snapshot_canvas_frames(vm: &mut Vm) -> HashMap<u32, (u32, u32, Vec<u8>)> {
    let mut frames = HashMap::new();
    if let Some(store) = get_vm_data_mut::<CanvasStore>(vm) {
        for (&(doc_id, slot, _gen), canvas) in &mut store.surfaces {
            if doc_id.is_none()
                && let Some(frame) = canvas.take_snapshot_if_dirty()
            {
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
    let is_webgl = kind == "webgl2" || kind == "webgl" || kind == "experimental-webgl";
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
    let key = (handle.doc_id, handle.slot, handle.generation);
    if is_webgl {
        let has_2d = get_vm_data::<CanvasStore>(vm).is_some_and(|s| s.surfaces.contains_key(&key));
        if has_2d {
            return Ok(js_null());
        }
        return super::webgl2::get_webgl2_context(vm, this, key, width, height);
    }
    if super::webgl2::has_webgl2_context(vm, handle.doc_id, handle.slot, handle.generation) {
        return Ok(js_null());
    }
    if let Some(cached) = get_vm_data::<CanvasCtxCacheRoot>(vm)
        .and_then(|r| vm.host_data::<CanvasCtxCache>(r.0))
        .and_then(|c| c.contexts.get(&key).copied())
    {
        return Ok(JsValue::from_handle(cached));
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
            doc_id: handle.doc_id,
            slot: handle.slot,
            generation: handle.generation,
            transform: IDENTITY_TRANSFORM,
            line_dash: Vec::new(),
        },
    )?;
    let holder = ensure_canvas_ctx_cache(vm)?;
    if let Some(cache) = vm.host_data_mut::<CanvasCtxCache>(holder) {
        cache.contexts.insert(key, obj);
    }
    Ok(JsValue::from_handle(obj))
}

fn ensure_canvas_ctx_cache(vm: &mut Vm) -> EcmaResult<Handle> {
    if let Some(root) = get_vm_data::<CanvasCtxCacheRoot>(vm) {
        return Ok(root.0);
    }
    let holder = install_host_data_object(vm, None, CanvasCtxCache::default())?;
    pin_internal_gc_root(vm, holder);
    set_vm_data(vm, CanvasCtxCacheRoot(holder));
    Ok(holder)
}

fn ensure_canvas_ctx_proto(vm: &mut Vm) -> EcmaResult<Handle> {
    let holder = ensure_canvas_ctx_cache(vm)?;
    if let Some(proto) = vm.host_data::<CanvasCtxCache>(holder).and_then(|c| c.proto) {
        return Ok(proto);
    }
    let proto = alloc_object(vm)?;
    crate::js::idl_core_ctors::set_instance_proto(vm, proto, "CanvasRenderingContext2D");
    let accessors: &[(&str, StatelessMethodFn, StatelessMethodFn)] = &[
        ("fillStyle", c2d_get_fill_style, c2d_set_fill_style),
        ("strokeStyle", c2d_get_stroke_style, c2d_set_stroke_style),
        ("lineWidth", c2d_get_line_width, c2d_set_line_width),
        ("globalAlpha", c2d_get_global_alpha, c2d_set_global_alpha),
    ];
    for &(name, get, set) in accessors {
        define_stateless_accessor(vm, proto, name, Some(get), Some(set))?;
    }
    attach_canvas_methods(vm, proto)?;
    if let Some(cache) = vm.host_data_mut::<CanvasCtxCache>(holder) {
        cache.proto = Some(proto);
    }
    Ok(proto)
}

pub(super) fn parse_canvas_dim(raw: Option<&str>, default: u32) -> u32 {
    raw.and_then(|s| s.trim().parse::<u32>().ok())
        .unwrap_or(default)
}

fn build_canvas_ctx_object(
    vm: &mut Vm,
    canvas_val: JsValue,
    handle: CanvasCtxHandle,
) -> EcmaResult<Handle> {
    let proto = ensure_canvas_ctx_proto(vm)?;
    let obj = install_host_data_object(vm, Some(proto), handle)?;
    define_readonly_prop(vm, obj, "canvas", canvas_val)?;
    init_canvas_props(vm, obj)?;
    Ok(obj)
}

fn init_canvas_props(vm: &mut Vm, obj: Handle) -> EcmaResult<()> {
    let strs = [
        ("lineCap", "butt"),
        ("lineJoin", "miter"),
        ("font", "10px sans-serif"),
        ("textAlign", "start"),
        ("textBaseline", "alphabetic"),
        ("direction", "ltr"),
        ("shadowColor", "rgba(0, 0, 0, 0)"),
    ];
    for (name, val) in strs {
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

fn attach_canvas_methods(vm: &mut Vm, proto: Handle) -> EcmaResult<()> {
    let methods: &[(&str, StatelessMethodFn)] = &[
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
        ("clip", c2d_clip),
        ("setLineDash", c2d_set_line_dash),
        ("getLineDash", c2d_get_line_dash),
        ("measureText", c2d_measure_text),
        ("fillText", c2d_fill_or_stroke_text),
        ("strokeText", c2d_fill_or_stroke_text),
        ("setTransform", c2d_set_transform),
        ("resetTransform", c2d_reset_transform),
        ("transform", c2d_transform),
        ("getTransform", c2d_get_transform),
        ("arcTo", c2d_quadratic_curve_to),
        ("ellipse", c2d_ellipse),
        ("rect", c2d_rect),
        ("roundRect", c2d_round_rect),
        ("closePath", c2d_close_path),
        ("fill", c2d_fill),
        ("stroke", c2d_stroke),
        ("createImageData", c2d_create_image_data),
        ("getImageData", c2d_get_image_data),
        ("createImageData", c2d_create_image_data),
        ("putImageData", c2d_put_image_data),
        ("drawImage", c2d_draw_image),
    ];
    for &(name, f) in methods {
        define_stateless_method(vm, proto, name, f)?;
    }
    Ok(())
}

pub(super) fn with_canvas_by_key_mut<R>(
    vm: &mut Vm,
    key: (Option<u32>, u32, u32),
    f: impl FnOnce(&mut Canvas2D) -> EcmaResult<R>,
) -> EcmaResult<Option<R>> {
    let Some(store) = get_vm_data_mut::<CanvasStore>(vm) else {
        return Ok(None);
    };
    let Some(canvas) = store.surfaces.get_mut(&key) else {
        return Ok(None);
    };
    f(canvas).map(Some)
}

pub(super) fn with_canvas_mut<R>(
    vm: &mut Vm,
    this: JsValue,
    f: impl FnOnce(&mut Canvas2D) -> EcmaResult<R>,
) -> EcmaResult<R> {
    let handle = get_this_data::<CanvasCtxHandle>(vm, this)
        .ok_or_else(|| type_error("invalid CanvasRenderingContext2D"))?;
    let key = (handle.doc_id, handle.slot, handle.generation);
    with_canvas_by_key_mut(vm, key, f)?.ok_or_else(|| type_error("canvas surface not found"))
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
    let vals = [
        ("width", width),
        ("actualBoundingBoxLeft", 0.0),
        ("actualBoundingBoxRight", width),
        ("fontBoundingBoxAscent", ascent),
        ("fontBoundingBoxDescent", descent),
        ("actualBoundingBoxAscent", ascent),
        ("actualBoundingBoxDescent", descent),
    ];
    set_num_props(vm, metrics, &vals)?;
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
    let p = [("a", a), ("b", b), ("c", c), ("d", d), ("e", e), ("f", f)];
    let m = [
        ("m11", a),
        ("m12", b),
        ("m21", c),
        ("m22", d),
        ("m41", e),
        ("m42", f),
    ];
    set_num_props(vm, obj, &p)?;
    set_num_props(vm, obj, &m)?;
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

fn c2d_round_rect(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let (x, y, w, h) = read_rect_args(vm, args);
    with_canvas_void(vm, this, |c| push_rect_on_canvas(c, x, y, w, h))
}

fn c2d_clip(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let path_cmds = extract_path2d_commands(vm, arg(args, 0));
    with_canvas_void(vm, this, |c| {
        if let Some(cmds) = &path_cmds {
            replay_commands_on_canvas(c, cmds);
        }
        c.clip();
    })
}

fn c2d_fill(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let path_cmds = extract_path2d_commands(vm, arg(args, 0));
    with_canvas_void(vm, this, |c| {
        if let Some(cmds) = &path_cmds {
            replay_commands_on_canvas(c, cmds);
        }
        c.fill();
    })
}

use super::canvas_image::c2d_draw_image;
use super::canvas_image_data::{c2d_create_image_data, c2d_get_image_data, c2d_put_image_data};

fn c2d_stroke(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let path_cmds = extract_path2d_commands(vm, arg(args, 0));
    with_canvas_void(vm, this, |c| {
        if let Some(cmds) = &path_cmds {
            replay_commands_on_canvas(c, cmds);
        }
        c.stroke();
    })
}

#[cfg(test)]
mod tests {
    use crate::dom::parse_html_chunked;
    use crate::js::{FetchCacheMap, FrameJsRealm, JsLimits};

    #[test]
    fn canvas_create_image_data_dimensions_and_copy() {
        let mut dom = parse_html_chunked(
            r#"<!doctype html><html><body><canvas id="c" width="8" height="8"></canvas><div id="out"></div></body></html>"#,
        );
        let mut realm = FrameJsRealm::new(1);
        let cache = FetchCacheMap::default();
        realm
            .eval_script(
                &mut dom,
                r#"
                var ctx = document.getElementById("c").getContext("2d");
                var a = ctx.createImageData(3, 2);
                a.data[0] = 255;
                var b = ctx.createImageData(a);
                var c = ctx.createImageData(-4, -1);
                var zeroErr = "ok";
                try {
                    ctx.createImageData(0, 2);
                } catch (e) {
                    zeroErr = e.name + ":" + (e instanceof DOMException);
                }
                document.getElementById("out").textContent = [
                    a.width, a.height, a.data.length, a.colorSpace, a.data instanceof Uint8ClampedArray,
                    b.width, b.height, b.data.length, b.data[0],
                    c.width, c.height, c.data.length,
                    zeroErr
                ].join("|");
                "#,
                JsLimits::default(),
                Some("https://example.test/"),
                None,
                &cache,
            )
            .expect("eval createImageData");
        let out_slot = dom
            .iter_slots()
            .find(|s| s.attr("id") == Some("out"))
            .expect("out div");
        assert_eq!(
            dom.text_content(out_slot.slot_index),
            "3|2|24|srgb|true|3|2|24|0|4|1|16|IndexSizeError:true"
        );
    }

    #[test]
    fn canvas_to_data_url_encodes_png_and_handles_zero_size() {
        let mut dom = parse_html_chunked(
            r#"<!doctype html><html><body><canvas id="c" width="2" height="2"></canvas><canvas id="z" width="0" height="2"></canvas><div id="out"></div></body></html>"#,
        );
        let mut realm = FrameJsRealm::new(1);
        let cache = FetchCacheMap::default();
        realm
            .eval_script(
                &mut dom,
                r##"
                var blank = document.getElementById("c").toDataURL();
                var ctx = document.getElementById("c").getContext("2d");
                ctx.fillStyle = "#ff0000";
                ctx.fillRect(0, 0, 2, 2);
                var drawn = document.getElementById("c").toDataURL("image/png");
                var fallback = document.getElementById("c").toDataURL("image/unknown");
                var zero = document.getElementById("z").toDataURL();
                document.getElementById("out").textContent = [
                    blank.startsWith("data:image/png;base64,"),
                    drawn.startsWith("data:image/png;base64,"),
                    drawn !== blank,
                    fallback.startsWith("data:image/png;base64,"),
                    zero === "data:,"
                ].join("|");
                "##,
                JsLimits::default(),
                Some("https://example.test/"),
                None,
                &cache,
            )
            .expect("eval toDataURL");
        let out_slot = dom
            .iter_slots()
            .find(|s| s.attr("id") == Some("out"))
            .expect("out div");
        assert_eq!(
            dom.text_content(out_slot.slot_index),
            "true|true|true|true|true"
        );
    }

    #[test]
    fn canvas_allows_more_than_32_active_surfaces_within_byte_budget() {
        let mut dom =
            parse_html_chunked(r#"<!doctype html><html><body><div id="out"></div></body></html>"#);
        let mut realm = FrameJsRealm::new(1);
        let cache = FetchCacheMap::default();
        realm
            .eval_script(
                &mut dom,
                r#"
                var ok = 0;
                for (var i = 0; i < 64; i++) {
                    var c = document.createElement("canvas");
                    c.width = 4;
                    c.height = 4;
                    if (c.getContext("2d")) ok++;
                }
                document.getElementById("out").textContent = String(ok);
                "#,
                JsLimits::default(),
                Some("https://example.test/"),
                None,
                &cache,
            )
            .expect("eval 64 canvases");
        let out_slot = dom
            .iter_slots()
            .find(|s| s.attr("id") == Some("out"))
            .expect("out div");
        assert_eq!(dom.text_content(out_slot.slot_index), "64");
    }
}
