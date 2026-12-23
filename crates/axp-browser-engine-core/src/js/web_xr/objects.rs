//! WebXR geometry, render-state, layer, space, pose, view, input, and event bindings.

use ecmar::{EcmaResult, Handle, JsValue, Vm};

use crate::js::ecmar_rt::{
    alloc_object, arg, define_accessor, define_method, define_readonly_prop,
    define_symbol_iterator, get_prop, get_this_data, install_host_data_object, js_bool, js_null,
    js_num, js_str, js_undef, set_prop, type_error,
};
use crate::js::web_std::webgl_context_dimensions;

use super::math::RigidTransform;
use super::types::{
    DEFAULT_FRAMEBUFFER_HEIGHT, DEFAULT_FRAMEBUFFER_WIDTH, XrInputSourceArrayData,
    XrRenderStateData, XrRenderStateSnapshot, XrRigidTransformData, XrSessionHandle, XrSpaceData,
    XrViewSpec, XrViewportData, XrWebGLLayerData, alloc_f32_matrix, xr_runtime,
};

pub(super) fn illegal_ctor(_vm: &mut Vm, _this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    Err(type_error("Illegal constructor"))
}

pub(super) fn attach_rigid_transform_proto(vm: &mut Vm, proto: Handle) -> EcmaResult<()> {
    define_accessor(vm, proto, "position", Some(Box::new(rt_get_position)), None)?;
    define_accessor(
        vm,
        proto,
        "orientation",
        Some(Box::new(rt_get_orientation)),
        None,
    )?;
    define_accessor(vm, proto, "matrix", Some(Box::new(rt_get_matrix)), None)?;
    define_accessor(vm, proto, "inverse", Some(Box::new(rt_get_inverse)), None)?;
    Ok(())
}

pub(super) fn attach_render_state_proto(vm: &mut Vm, proto: Handle) -> EcmaResult<()> {
    define_accessor(
        vm,
        proto,
        "baseLayer",
        Some(Box::new(rs_get_base_layer)),
        None,
    )?;
    define_accessor(
        vm,
        proto,
        "depthNear",
        Some(Box::new(rs_get_depth_near)),
        None,
    )?;
    define_accessor(
        vm,
        proto,
        "depthFar",
        Some(Box::new(rs_get_depth_far)),
        None,
    )?;
    define_accessor(
        vm,
        proto,
        "inlineVerticalFieldOfView",
        Some(Box::new(rs_get_inline_vfov)),
        None,
    )?;
    Ok(())
}

pub(super) fn attach_webgl_layer_proto(vm: &mut Vm, ctor: Handle, proto: Handle) -> EcmaResult<()> {
    define_method(
        vm,
        ctor,
        "getNativeFramebufferScaleFactor",
        Box::new(layer_native_scale_factor),
    )?;
    define_accessor(
        vm,
        proto,
        "framebuffer",
        Some(Box::new(|_, _, _| Ok(js_null()))),
        None,
    )?;
    define_accessor(
        vm,
        proto,
        "framebufferWidth",
        Some(Box::new(|vm, this, _| {
            let w = get_this_data::<XrWebGLLayerData>(vm, this).map_or(0, |d| d.width);
            Ok(js_num(f64::from(w)))
        })),
        None,
    )?;
    define_accessor(
        vm,
        proto,
        "framebufferHeight",
        Some(Box::new(|vm, this, _| {
            let h = get_this_data::<XrWebGLLayerData>(vm, this).map_or(0, |d| d.height);
            Ok(js_num(f64::from(h)))
        })),
        None,
    )?;
    define_accessor(
        vm,
        proto,
        "antialias",
        Some(Box::new(|vm, this, _| {
            let aa = get_this_data::<XrWebGLLayerData>(vm, this).is_some_and(|d| d.antialias);
            Ok(js_bool(aa))
        })),
        None,
    )?;
    define_accessor(
        vm,
        proto,
        "ignoreDepthValues",
        Some(Box::new(|vm, this, _| {
            let ig =
                get_this_data::<XrWebGLLayerData>(vm, this).is_some_and(|d| d.ignore_depth_values);
            Ok(js_bool(ig))
        })),
        None,
    )?;
    define_accessor(
        vm,
        proto,
        "fixedFoveation",
        Some(Box::new(|vm, this, _| {
            let f = get_this_data::<XrWebGLLayerData>(vm, this).map_or(0.0, |d| d.fixed_foveation);
            Ok(js_num(f))
        })),
        None,
    )?;
    define_method(vm, proto, "getViewport", Box::new(layer_get_viewport))?;
    Ok(())
}

pub(super) fn attach_ref_space_proto(vm: &mut Vm, proto: Handle) -> EcmaResult<()> {
    define_method(
        vm,
        proto,
        "getOffsetReferenceSpace",
        Box::new(ref_space_get_offset),
    )?;
    Ok(())
}

pub(super) fn attach_viewport_proto(vm: &mut Vm, proto: Handle) -> EcmaResult<()> {
    define_accessor(
        vm,
        proto,
        "x",
        Some(Box::new(|vm, this, _| {
            Ok(js_num(f64::from(
                get_this_data::<XrViewportData>(vm, this).map_or(0, |d| d.x),
            )))
        })),
        None,
    )?;
    define_accessor(
        vm,
        proto,
        "y",
        Some(Box::new(|vm, this, _| {
            Ok(js_num(f64::from(
                get_this_data::<XrViewportData>(vm, this).map_or(0, |d| d.y),
            )))
        })),
        None,
    )?;
    define_accessor(
        vm,
        proto,
        "width",
        Some(Box::new(|vm, this, _| {
            Ok(js_num(f64::from(
                get_this_data::<XrViewportData>(vm, this).map_or(0, |d| d.width),
            )))
        })),
        None,
    )?;
    define_accessor(
        vm,
        proto,
        "height",
        Some(Box::new(|vm, this, _| {
            Ok(js_num(f64::from(
                get_this_data::<XrViewportData>(vm, this).map_or(0, |d| d.height),
            )))
        })),
        None,
    )?;
    Ok(())
}

pub(super) fn attach_input_source_array_proto(vm: &mut Vm, proto: Handle) -> EcmaResult<()> {
    define_accessor(
        vm,
        proto,
        "length",
        Some(Box::new(|vm, this, _| {
            let len = get_this_data::<XrInputSourceArrayData>(vm, this).map_or(0, |d| d.length);
            Ok(js_num(len as f64))
        })),
        None,
    )?;
    define_symbol_iterator(
        vm,
        proto,
        Box::new(|vm, _this, _args| {
            let iter = alloc_object(vm)?;
            define_method(
                vm,
                iter,
                "next",
                Box::new(|vm, _, _| {
                    let res = alloc_object(vm)?;
                    set_prop(vm, res, "value", js_undef())?;
                    set_prop(vm, res, "done", js_bool(true))?;
                    Ok(JsValue::from_handle(res))
                }),
            )?;
            Ok(JsValue::from_handle(iter))
        }),
    )?;
    Ok(())
}

fn read_dom_point_field(vm: &mut Vm, obj: Handle, key: &str, default: f64) -> EcmaResult<f64> {
    let val = get_prop(vm, obj, key)?;
    if val.is_undefined() {
        Ok(default)
    } else {
        Ok(vm.to_number(val))
    }
}

fn read_vec4_init(vm: &mut Vm, val: JsValue, default: [f64; 4]) -> EcmaResult<[f64; 4]> {
    if val.is_nullish() {
        return Ok(default);
    }
    let Some(h) = val.as_handle() else {
        return Err(type_error("XRRigidTransform init must be an object"));
    };
    Ok([
        read_dom_point_field(vm, h, "x", default[0])?,
        read_dom_point_field(vm, h, "y", default[1])?,
        read_dom_point_field(vm, h, "z", default[2])?,
        read_dom_point_field(vm, h, "w", default[3])?,
    ])
}

pub(super) fn rigid_transform_ctor(
    vm: &mut Vm,
    _this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    let pos = read_vec4_init(vm, arg(args, 0), [0.0, 0.0, 0.0, 1.0])?;
    let ori = read_vec4_init(vm, arg(args, 1), [0.0, 0.0, 0.0, 1.0])?;
    let transform = RigidTransform::new(pos, ori).map_err(type_error)?;
    make_rigid_transform(vm, transform)
}

pub(super) fn make_rigid_transform(vm: &mut Vm, transform: RigidTransform) -> EcmaResult<JsValue> {
    let proto = xr_runtime(vm)
        .and_then(|s| s.protos.rigid_transform_proto)
        .or_else(|| vm.object_proto());
    let obj = install_host_data_object(vm, proto, XrRigidTransformData { transform })?;
    Ok(JsValue::from_handle(obj))
}

fn make_dom_point_readonly(vm: &mut Vm, v: [f64; 4]) -> EcmaResult<JsValue> {
    let obj = alloc_object(vm)?;
    define_readonly_prop(vm, obj, "x", js_num(v[0]))?;
    define_readonly_prop(vm, obj, "y", js_num(v[1]))?;
    define_readonly_prop(vm, obj, "z", js_num(v[2]))?;
    define_readonly_prop(vm, obj, "w", js_num(v[3]))?;
    Ok(JsValue::from_handle(obj))
}

fn rt_get_position(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let data = get_this_data::<XrRigidTransformData>(vm, this)
        .copied()
        .ok_or_else(|| type_error("invalid XRRigidTransform"))?;
    make_dom_point_readonly(vm, data.transform.position)
}

fn rt_get_orientation(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let data = get_this_data::<XrRigidTransformData>(vm, this)
        .copied()
        .ok_or_else(|| type_error("invalid XRRigidTransform"))?;
    make_dom_point_readonly(vm, data.transform.orientation)
}

fn rt_get_matrix(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let data = get_this_data::<XrRigidTransformData>(vm, this)
        .copied()
        .ok_or_else(|| type_error("invalid XRRigidTransform"))?;
    let mat = data.transform.matrix();
    alloc_f32_matrix(vm, &mat)
}

fn rt_get_inverse(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let data = get_this_data::<XrRigidTransformData>(vm, this)
        .copied()
        .ok_or_else(|| type_error("invalid XRRigidTransform"))?;
    make_rigid_transform(vm, data.transform.inverse())
}

pub(super) fn make_render_state(vm: &mut Vm, snap: &XrRenderStateSnapshot) -> EcmaResult<JsValue> {
    let proto = xr_runtime(vm)
        .and_then(|s| s.protos.render_state_proto)
        .or_else(|| vm.object_proto());
    let obj = install_host_data_object(
        vm,
        proto,
        XrRenderStateData {
            base_layer: snap.base_layer,
            depth_near: snap.depth_near,
            depth_far: snap.depth_far,
            inline_vfov: snap.inline_vfov,
        },
    )?;
    Ok(JsValue::from_handle(obj))
}

fn rs_get_base_layer(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let layer = get_this_data::<XrRenderStateData>(vm, this)
        .ok_or_else(|| type_error("invalid XRRenderState"))?
        .base_layer;
    Ok(layer.unwrap_or_else(js_null))
}

fn rs_get_depth_near(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let near = get_this_data::<XrRenderStateData>(vm, this)
        .ok_or_else(|| type_error("invalid XRRenderState"))?
        .depth_near;
    Ok(js_num(near))
}

fn rs_get_depth_far(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let far = get_this_data::<XrRenderStateData>(vm, this)
        .ok_or_else(|| type_error("invalid XRRenderState"))?
        .depth_far;
    Ok(js_num(far))
}

fn rs_get_inline_vfov(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let vfov = get_this_data::<XrRenderStateData>(vm, this)
        .ok_or_else(|| type_error("invalid XRRenderState"))?
        .inline_vfov;
    Ok(vfov.map_or_else(js_null, js_num))
}

pub(super) fn webgl_layer_ctor(
    vm: &mut Vm,
    _this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    let session_val = arg(args, 0);
    if get_this_data::<XrSessionHandle>(vm, session_val).is_none() {
        return Err(type_error("XRWebGLLayer requires an XRSession"));
    }
    let ctx_val = arg(args, 1);
    let (width, height) = webgl_context_dimensions(vm, ctx_val)
        .unwrap_or((DEFAULT_FRAMEBUFFER_WIDTH, DEFAULT_FRAMEBUFFER_HEIGHT));
    if ctx_val.is_nullish() {
        return Err(type_error(
            "XRWebGLLayer requires a WebGL rendering context",
        ));
    }
    let init = arg(args, 2).as_handle();
    let (antialias, ignore_depth_values, scale_factor) = if let Some(h) = init {
        let aa = get_prop(vm, h, "antialias").map_or(true, |v| {
            if v.is_undefined() {
                true
            } else {
                vm.is_truthy(v)
            }
        });
        let ig = get_prop(vm, h, "ignoreDepthValues").is_ok_and(|v| vm.is_truthy(v));
        let sf = get_prop(vm, h, "framebufferScaleFactor")
            .ok()
            .filter(|v| !v.is_undefined())
            .map_or(1.0, |v| vm.to_number(v));
        (aa, ig, sf)
    } else {
        (true, false, 1.0)
    };
    let eff_scale = if scale_factor.is_finite() && scale_factor > 0.0 {
        scale_factor
    } else {
        1.0
    };
    let fb_w = ((f64::from(width) * eff_scale).round() as u32).max(1);
    let fb_h = ((f64::from(height) * eff_scale).round() as u32).max(1);
    let proto = xr_runtime(vm)
        .and_then(|s| s.protos.webgl_layer_proto)
        .or_else(|| vm.object_proto());
    let obj = install_host_data_object(
        vm,
        proto,
        XrWebGLLayerData {
            session: session_val,
            context: ctx_val,
            width: fb_w,
            height: fb_h,
            antialias,
            ignore_depth_values,
            fixed_foveation: 0.0,
        },
    )?;
    Ok(JsValue::from_handle(obj))
}

fn layer_native_scale_factor(vm: &mut Vm, _this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    if get_this_data::<XrSessionHandle>(vm, arg(args, 0)).is_none() {
        return Err(type_error(
            "getNativeFramebufferScaleFactor requires an XRSession",
        ));
    }
    Ok(js_num(1.0))
}

fn layer_get_viewport(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let data = get_this_data::<XrWebGLLayerData>(vm, this)
        .ok_or_else(|| type_error("invalid XRWebGLLayer"))?;
    let (width, height) = (data.width, data.height);
    if arg(args, 0).is_nullish() {
        return Err(type_error("getViewport requires an XRView"));
    }
    let proto = xr_runtime(vm)
        .and_then(|s| s.protos.viewport_proto)
        .or_else(|| vm.object_proto());
    let vp = install_host_data_object(
        vm,
        proto,
        XrViewportData {
            x: 0,
            y: 0,
            width,
            height,
        },
    )?;
    Ok(JsValue::from_handle(vp))
}

pub(super) fn make_reference_space(
    vm: &mut Vm,
    session_id: u64,
    origin_offset: RigidTransform,
) -> EcmaResult<JsValue> {
    let proto = xr_runtime(vm)
        .and_then(|s| s.protos.ref_space_proto)
        .or_else(|| vm.object_proto());
    let obj = install_host_data_object(
        vm,
        proto,
        XrSpaceData {
            session_id,
            origin_offset,
        },
    )?;
    Ok(JsValue::from_handle(obj))
}

fn ref_space_get_offset(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let space = get_this_data::<XrSpaceData>(vm, this)
        .cloned()
        .ok_or_else(|| type_error("invalid XRReferenceSpace"))?;
    let offset = get_this_data::<XrRigidTransformData>(vm, arg(args, 0))
        .copied()
        .ok_or_else(|| type_error("getOffsetReferenceSpace requires an XRRigidTransform"))?;
    let composed = space.origin_offset.compose(&offset.transform);
    make_reference_space(vm, space.session_id, composed)
}

pub(super) fn make_input_source_array(vm: &mut Vm) -> EcmaResult<JsValue> {
    let proto = xr_runtime(vm)
        .and_then(|s| s.protos.input_source_array_proto)
        .or_else(|| vm.object_proto());
    let obj = install_host_data_object(vm, proto, XrInputSourceArrayData { length: 0 })?;
    Ok(JsValue::from_handle(obj))
}

pub(super) fn make_pose_obj(
    vm: &mut Vm,
    transform: RigidTransform,
    emulated: bool,
) -> EcmaResult<JsValue> {
    let proto = xr_runtime(vm)
        .and_then(|s| s.protos.pose_proto)
        .or_else(|| vm.object_proto());
    let obj = alloc_object(vm)?;
    if let Some(p) = proto
        && let Some(ecmar::HeapObject::Object(o)) = vm.heap.get_mut(obj)
    {
        o.proto = Some(p);
    }
    let tr = make_rigid_transform(vm, transform)?;
    define_readonly_prop(vm, obj, "transform", tr)?;
    define_readonly_prop(vm, obj, "emulatedPosition", js_bool(emulated))?;
    Ok(JsValue::from_handle(obj))
}

pub(super) fn make_viewer_pose_obj(
    vm: &mut Vm,
    transform: RigidTransform,
    views: &[XrViewSpec],
) -> EcmaResult<JsValue> {
    let proto = xr_runtime(vm)
        .and_then(|s| s.protos.viewer_pose_proto)
        .or_else(|| vm.object_proto());
    let obj = alloc_object(vm)?;
    if let Some(p) = proto
        && let Some(ecmar::HeapObject::Object(o)) = vm.heap.get_mut(obj)
    {
        o.proto = Some(p);
    }
    let tr = make_rigid_transform(vm, transform)?;
    define_readonly_prop(vm, obj, "transform", tr)?;
    define_readonly_prop(vm, obj, "emulatedPosition", js_bool(false))?;
    let mut js_views = Vec::with_capacity(views.len());
    for spec in views {
        js_views.push(make_view_obj(vm, spec)?);
    }
    let arr = vm.heap.alloc_array(js_views)?;
    define_readonly_prop(vm, obj, "views", JsValue::from_handle(arr))?;
    Ok(JsValue::from_handle(obj))
}

fn make_view_obj(vm: &mut Vm, spec: &XrViewSpec) -> EcmaResult<JsValue> {
    let proto = xr_runtime(vm)
        .and_then(|s| s.protos.view_proto)
        .or_else(|| vm.object_proto());
    let obj = alloc_object(vm)?;
    if let Some(p) = proto
        && let Some(ecmar::HeapObject::Object(o)) = vm.heap.get_mut(obj)
    {
        o.proto = Some(p);
    }
    let eye = js_str(vm, spec.eye.as_str())?;
    let proj = alloc_f32_matrix(vm, &spec.projection_matrix)?;
    let tr = make_rigid_transform(vm, spec.transform)?;
    define_readonly_prop(vm, obj, "eye", eye)?;
    define_readonly_prop(vm, obj, "projectionMatrix", proj)?;
    define_readonly_prop(vm, obj, "transform", tr)?;
    Ok(JsValue::from_handle(obj))
}

pub(super) fn session_event_ctor(
    vm: &mut Vm,
    _this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    let type_name = vm.format_value(arg(args, 0));
    let session = arg(args, 1)
        .as_handle()
        .and_then(|h| get_prop(vm, h, "session").ok())
        .unwrap_or_else(js_null);
    make_session_event(vm, &type_name, session)
}

pub(super) fn make_session_event(
    vm: &mut Vm,
    type_name: &str,
    session: JsValue,
) -> EcmaResult<JsValue> {
    let proto = xr_runtime(vm)
        .and_then(|s| s.protos.session_event_proto)
        .or_else(|| vm.object_proto());
    let obj = alloc_object(vm)?;
    if let Some(p) = proto
        && let Some(ecmar::HeapObject::Object(o)) = vm.heap.get_mut(obj)
    {
        o.proto = Some(p);
    }
    let type_val = js_str(vm, type_name)?;
    define_readonly_prop(vm, obj, "type", type_val)?;
    define_readonly_prop(vm, obj, "session", session)?;
    define_readonly_prop(vm, obj, "bubbles", js_bool(false))?;
    define_readonly_prop(vm, obj, "cancelable", js_bool(false))?;
    Ok(JsValue::from_handle(obj))
}

pub(super) fn input_source_event_ctor(
    vm: &mut Vm,
    _this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    let type_name = vm.format_value(arg(args, 0));
    let init = arg(args, 1).as_handle();
    let proto = xr_runtime(vm)
        .and_then(|s| s.protos.input_source_event_proto)
        .or_else(|| vm.object_proto());
    let obj = alloc_object(vm)?;
    if let Some(p) = proto
        && let Some(ecmar::HeapObject::Object(o)) = vm.heap.get_mut(obj)
    {
        o.proto = Some(p);
    }
    let type_val = js_str(vm, &type_name)?;
    define_readonly_prop(vm, obj, "type", type_val)?;
    let frame = init
        .and_then(|h| get_prop(vm, h, "frame").ok())
        .unwrap_or_else(js_null);
    let input_source = init
        .and_then(|h| get_prop(vm, h, "inputSource").ok())
        .unwrap_or_else(js_null);
    define_readonly_prop(vm, obj, "frame", frame)?;
    define_readonly_prop(vm, obj, "inputSource", input_source)?;
    Ok(JsValue::from_handle(obj))
}

pub(super) fn ref_space_event_ctor(
    vm: &mut Vm,
    _this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    let type_name = vm.format_value(arg(args, 0));
    let init = arg(args, 1).as_handle();
    let proto = xr_runtime(vm)
        .and_then(|s| s.protos.ref_space_event_proto)
        .or_else(|| vm.object_proto());
    let obj = alloc_object(vm)?;
    if let Some(p) = proto
        && let Some(ecmar::HeapObject::Object(o)) = vm.heap.get_mut(obj)
    {
        o.proto = Some(p);
    }
    let type_val = js_str(vm, &type_name)?;
    define_readonly_prop(vm, obj, "type", type_val)?;
    let reference_space = init
        .and_then(|h| get_prop(vm, h, "referenceSpace").ok())
        .unwrap_or_else(js_null);
    let transform = init
        .and_then(|h| get_prop(vm, h, "transform").ok())
        .unwrap_or_else(js_null);
    define_readonly_prop(vm, obj, "referenceSpace", reference_space)?;
    define_readonly_prop(vm, obj, "transform", transform)?;
    Ok(JsValue::from_handle(obj))
}
