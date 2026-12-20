//! Lazy `<canvas>.getContext('webgl2')` / `('webgl')` JS bindings backed by [`WebGl2Context`].

use std::cell::RefCell;
use std::collections::HashMap;

use boa_engine::object::ObjectInitializer;
use boa_engine::property::Attribute;
use boa_engine::{
    Context, Finalize, JsArgs, JsData, JsNativeError, JsObject, JsResult, JsValue, NativeFunction,
    Trace, js_string,
};

use crate::canvas2d::MAX_TOTAL_CANVAS_BYTES;
use crate::webgl2::{
    ARRAY_BUFFER, COLOR_BUFFER_BIT, COMPILE_STATUS, DEPTH_BUFFER_BIT, DYNAMIC_DRAW,
    ELEMENT_ARRAY_BUFFER, FLOAT, FRAGMENT_SHADER, LINK_STATUS, MAX_BUFFER_FLOATS, RGBA,
    STATIC_DRAW, TRIANGLES, UNSIGNED_BYTE, VERTEX_SHADER, WebGl2Context,
};

use super::helpers::read_str_arg;

const MAX_WEBGL_SURFACES: usize = 16;

#[derive(Default, Trace, Finalize, JsData)]
struct WebGl2Store {
    #[unsafe_ignore_trace]
    surfaces: RefCell<HashMap<(u32, u32), WebGl2Context>>,
}

#[derive(Clone, Trace, Finalize, JsData)]
struct WebGl2CtxHandle {
    #[unsafe_ignore_trace]
    slot: u32,
    #[unsafe_ignore_trace]
    generation: u32,
}

#[derive(Clone, Trace, Finalize, JsData)]
struct WebGl2ObjectId {
    #[unsafe_ignore_trace]
    id: u32,
}

pub(super) fn install_webgl2_store(context: &mut Context) {
    context.insert_data(WebGl2Store::default());
}

pub(super) fn has_webgl2_context(slot: u32, generation: u32, context: &Context) -> bool {
    context
        .get_data::<WebGl2Store>()
        .and_then(|s| s.surfaces.try_borrow().ok())
        .is_some_and(|map| map.contains_key(&(slot, generation)))
}

/// Snapshot all allocated WebGL2 RGBA8 buffers keyed by DOM slot index.
pub(super) fn snapshot_webgl2_frames(context: &mut Context) -> HashMap<u32, (u32, u32, Vec<u8>)> {
    let Some(store) = context.get_data::<WebGl2Store>() else {
        return HashMap::new();
    };
    let Ok(map) = store.surfaces.try_borrow() else {
        return HashMap::new();
    };
    let mut frames = HashMap::new();
    for (&(slot, _gen), gl) in map.iter() {
        if let Some(frame) = gl.snapshot_rgba() {
            frames.insert(slot, frame);
        }
    }
    frames
}

pub(super) fn get_webgl2_context(
    slot: u32,
    generation: u32,
    width: u32,
    height: u32,
    context: &mut Context,
) -> JsResult<JsValue> {
    let key = (slot, generation);
    {
        let store = context
            .get_data::<WebGl2Store>()
            .ok_or_else(|| JsNativeError::error().with_message("WebGL2 store not initialized"))?;
        let mut map = store
            .surfaces
            .try_borrow_mut()
            .map_err(|_| JsNativeError::error().with_message("WebGL2 store re-entrancy error"))?;
        if !map.contains_key(&key) {
            if map.len() >= MAX_WEBGL_SURFACES {
                return Err(JsNativeError::range()
                    .with_message("maximum active WebGL2 surfaces exceeded")
                    .into());
            }
            let surface = WebGl2Context::new(width, height)
                .map_err(|e| JsNativeError::range().with_message(e.to_string()))?;
            let total_bytes = map
                .values()
                .fold(0usize, |acc, gl| acc.saturating_add(gl.byte_len()));
            if total_bytes.saturating_add(surface.byte_len()) > MAX_TOTAL_CANVAS_BYTES {
                return Err(JsNativeError::range()
                    .with_message("maximum total WebGL2 byte budget exceeded")
                    .into());
            }
            map.insert(key, surface);
        }
    }
    Ok(build_webgl2_object(WebGl2CtxHandle { slot, generation }, context).into())
}

fn build_webgl2_object(handle: WebGl2CtxHandle, ctx: &mut Context) -> JsObject {
    let mut init = ObjectInitializer::with_native_data(handle, ctx);
    attach_gl_constants(&mut init);
    attach_gl_methods(&mut init);
    init.build()
}

fn attach_gl_constants(init: &mut ObjectInitializer<'_>) {
    let ro = Attribute::READONLY | Attribute::ENUMERABLE;
    init.property(js_string!("COLOR_BUFFER_BIT"), COLOR_BUFFER_BIT, ro)
        .property(js_string!("DEPTH_BUFFER_BIT"), DEPTH_BUFFER_BIT, ro)
        .property(js_string!("ARRAY_BUFFER"), ARRAY_BUFFER, ro)
        .property(js_string!("ELEMENT_ARRAY_BUFFER"), ELEMENT_ARRAY_BUFFER, ro)
        .property(js_string!("TRIANGLES"), TRIANGLES, ro)
        .property(js_string!("VERTEX_SHADER"), VERTEX_SHADER, ro)
        .property(js_string!("FRAGMENT_SHADER"), FRAGMENT_SHADER, ro)
        .property(js_string!("STATIC_DRAW"), STATIC_DRAW, ro)
        .property(js_string!("DYNAMIC_DRAW"), DYNAMIC_DRAW, ro)
        .property(js_string!("FLOAT"), FLOAT, ro)
        .property(js_string!("RGBA"), RGBA, ro)
        .property(js_string!("UNSIGNED_BYTE"), UNSIGNED_BYTE, ro)
        .property(js_string!("COMPILE_STATUS"), COMPILE_STATUS, ro)
        .property(js_string!("LINK_STATUS"), LINK_STATUS, ro);
}

fn attach_gl_methods(init: &mut ObjectInitializer<'_>) {
    init.function(
        NativeFunction::from_fn_ptr(gl_clear_color),
        js_string!("clearColor"),
        4,
    )
    .function(
        NativeFunction::from_fn_ptr(gl_clear),
        js_string!("clear"),
        1,
    )
    .function(
        NativeFunction::from_fn_ptr(gl_viewport),
        js_string!("viewport"),
        4,
    )
    .function(
        NativeFunction::from_fn_ptr(gl_create_buffer),
        js_string!("createBuffer"),
        0,
    )
    .function(
        NativeFunction::from_fn_ptr(gl_bind_buffer),
        js_string!("bindBuffer"),
        2,
    )
    .function(
        NativeFunction::from_fn_ptr(gl_buffer_data),
        js_string!("bufferData"),
        3,
    )
    .function(
        NativeFunction::from_fn_ptr(gl_create_shader),
        js_string!("createShader"),
        1,
    )
    .function(
        NativeFunction::from_fn_ptr(gl_shader_source),
        js_string!("shaderSource"),
        2,
    )
    .function(
        NativeFunction::from_fn_ptr(gl_compile_shader),
        js_string!("compileShader"),
        1,
    )
    .function(
        NativeFunction::from_fn_ptr(gl_get_shader_parameter),
        js_string!("getShaderParameter"),
        2,
    )
    .function(
        NativeFunction::from_fn_ptr(gl_create_program),
        js_string!("createProgram"),
        0,
    )
    .function(
        NativeFunction::from_fn_ptr(gl_attach_shader),
        js_string!("attachShader"),
        2,
    )
    .function(
        NativeFunction::from_fn_ptr(gl_link_program),
        js_string!("linkProgram"),
        1,
    )
    .function(
        NativeFunction::from_fn_ptr(gl_get_program_parameter),
        js_string!("getProgramParameter"),
        2,
    )
    .function(
        NativeFunction::from_fn_ptr(gl_use_program),
        js_string!("useProgram"),
        1,
    )
    .function(
        NativeFunction::from_fn_ptr(gl_get_attrib_location),
        js_string!("getAttribLocation"),
        2,
    )
    .function(
        NativeFunction::from_fn_ptr(gl_enable_vertex_attrib_array),
        js_string!("enableVertexAttribArray"),
        1,
    )
    .function(
        NativeFunction::from_fn_ptr(gl_vertex_attrib_pointer),
        js_string!("vertexAttribPointer"),
        6,
    )
    .function(
        NativeFunction::from_fn_ptr(gl_draw_arrays),
        js_string!("drawArrays"),
        3,
    )
    .function(
        NativeFunction::from_fn_ptr(gl_read_pixels),
        js_string!("readPixels"),
        7,
    );
}

fn with_gl_mut<R>(
    this: &JsValue,
    ctx: &Context,
    f: impl FnOnce(&mut WebGl2Context) -> JsResult<R>,
) -> JsResult<R> {
    let obj = this
        .as_object()
        .ok_or_else(|| JsNativeError::typ().with_message("invalid WebGL2RenderingContext"))?;
    let handle = obj
        .downcast_ref::<WebGl2CtxHandle>()
        .ok_or_else(|| JsNativeError::typ().with_message("invalid WebGL2RenderingContext"))?;
    let key = (handle.slot, handle.generation);
    let store = ctx
        .get_data::<WebGl2Store>()
        .ok_or_else(|| JsNativeError::error().with_message("WebGL2 store not initialized"))?;
    let mut map = store
        .surfaces
        .try_borrow_mut()
        .map_err(|_| JsNativeError::error().with_message("WebGL2 store re-entrancy error"))?;
    let gl = map
        .get_mut(&key)
        .ok_or_else(|| JsNativeError::error().with_message("WebGL2 surface not found"))?;
    f(gl)
}

fn wrap_id(id: u32, ctx: &mut Context) -> JsValue {
    ObjectInitializer::with_native_data(WebGl2ObjectId { id }, ctx)
        .build()
        .into()
}

fn read_opt_id(val: &JsValue) -> Option<u32> {
    if val.is_null() || val.is_undefined() {
        return None;
    }
    val.as_object()
        .and_then(|o| o.downcast_ref::<WebGl2ObjectId>().map(|h| h.id))
}

fn require_id(val: &JsValue, label: &str) -> JsResult<u32> {
    read_opt_id(val).ok_or_else(|| {
        JsNativeError::typ()
            .with_message(format!("expected {label}"))
            .into()
    })
}

fn gl_clear_color(this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let r = args.get_or_undefined(0).to_number(ctx)? as f32;
    let g = args.get_or_undefined(1).to_number(ctx)? as f32;
    let b = args.get_or_undefined(2).to_number(ctx)? as f32;
    let a = args.get_or_undefined(3).to_number(ctx)? as f32;
    with_gl_mut(this, ctx, |gl| {
        gl.clear_color(r, g, b, a);
        Ok(())
    })?;
    Ok(JsValue::undefined())
}

fn gl_clear(this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let mask = args.get_or_undefined(0).to_u32(ctx)?;
    with_gl_mut(this, ctx, |gl| {
        gl.clear(mask);
        Ok(())
    })?;
    Ok(JsValue::undefined())
}

fn gl_viewport(this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let x = args.get_or_undefined(0).to_i32(ctx)?;
    let y = args.get_or_undefined(1).to_i32(ctx)?;
    let w = args.get_or_undefined(2).to_i32(ctx)?;
    let h = args.get_or_undefined(3).to_i32(ctx)?;
    with_gl_mut(this, ctx, |gl| {
        gl.viewport(x, y, w, h);
        Ok(())
    })?;
    Ok(JsValue::undefined())
}

fn gl_create_buffer(this: &JsValue, _args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let id = with_gl_mut(this, ctx, |gl| {
        gl.create_buffer()
            .map_err(|e| JsNativeError::range().with_message(e.to_string()).into())
    })?;
    Ok(wrap_id(id, ctx))
}

fn gl_bind_buffer(this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let target = args.get_or_undefined(0).to_u32(ctx)?;
    let buffer = read_opt_id(args.get_or_undefined(1));
    with_gl_mut(this, ctx, |gl| {
        gl.bind_buffer(target, buffer);
        Ok(())
    })?;
    Ok(JsValue::undefined())
}

fn gl_buffer_data(this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let target = args.get_or_undefined(0).to_u32(ctx)?;
    let data_obj = args
        .get_or_undefined(1)
        .as_object()
        .ok_or_else(|| JsNativeError::typ().with_message("bufferData expects array-like data"))?;
    let len = data_obj.get(js_string!("length"), ctx)?.to_u32(ctx)?;
    if (len as usize) > MAX_BUFFER_FLOATS {
        return Err(JsNativeError::range()
            .with_message(format!(
                "bufferData length {len} exceeds maximum ({MAX_BUFFER_FLOATS})"
            ))
            .into());
    }
    let mut floats = Vec::with_capacity(len as usize);
    for i in 0..len {
        let v = data_obj.get(i, ctx)?.to_number(ctx)? as f32;
        floats.push(v);
    }
    with_gl_mut(this, ctx, |gl| {
        gl.buffer_data(target, floats)
            .map_err(|e| JsNativeError::error().with_message(e.to_string()).into())
    })?;
    Ok(JsValue::undefined())
}

fn gl_create_shader(this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let kind = args.get_or_undefined(0).to_u32(ctx)?;
    let id = with_gl_mut(this, ctx, |gl| {
        gl.create_shader(kind)
            .map_err(|e| JsNativeError::error().with_message(e.to_string()).into())
    })?;
    Ok(wrap_id(id, ctx))
}

fn gl_shader_source(this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let shader = require_id(args.get_or_undefined(0), "WebGLShader")?;
    let source = read_str_arg(args, 1, "source", ctx)?;
    with_gl_mut(this, ctx, |gl| {
        gl.shader_source(shader, &source)
            .map_err(|e| JsNativeError::error().with_message(e.to_string()).into())
    })?;
    Ok(JsValue::undefined())
}

fn gl_compile_shader(this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let shader = require_id(args.get_or_undefined(0), "WebGLShader")?;
    with_gl_mut(this, ctx, |gl| {
        gl.compile_shader(shader)
            .map_err(|e| JsNativeError::error().with_message(e.to_string()).into())
    })?;
    Ok(JsValue::undefined())
}

fn gl_get_shader_parameter(
    this: &JsValue,
    args: &[JsValue],
    ctx: &mut Context,
) -> JsResult<JsValue> {
    let shader = require_id(args.get_or_undefined(0), "WebGLShader")?;
    let pname = args.get_or_undefined(1).to_u32(ctx)?;
    if pname == COMPILE_STATUS {
        let ok = with_gl_mut(this, ctx, |gl| Ok(gl.get_shader_compiled(shader)))?;
        return Ok(JsValue::from(ok));
    }
    Ok(JsValue::null())
}

fn gl_create_program(this: &JsValue, _args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let id = with_gl_mut(this, ctx, |gl| {
        gl.create_program()
            .map_err(|e| JsNativeError::range().with_message(e.to_string()).into())
    })?;
    Ok(wrap_id(id, ctx))
}

fn gl_attach_shader(this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let program = require_id(args.get_or_undefined(0), "WebGLProgram")?;
    let shader = require_id(args.get_or_undefined(1), "WebGLShader")?;
    with_gl_mut(this, ctx, |gl| {
        gl.attach_shader(program, shader)
            .map_err(|e| JsNativeError::error().with_message(e.to_string()).into())
    })?;
    Ok(JsValue::undefined())
}

fn gl_link_program(this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let program = require_id(args.get_or_undefined(0), "WebGLProgram")?;
    with_gl_mut(this, ctx, |gl| {
        gl.link_program(program)
            .map_err(|e| JsNativeError::error().with_message(e.to_string()).into())
    })?;
    Ok(JsValue::undefined())
}

fn gl_get_program_parameter(
    this: &JsValue,
    args: &[JsValue],
    ctx: &mut Context,
) -> JsResult<JsValue> {
    let program = require_id(args.get_or_undefined(0), "WebGLProgram")?;
    let pname = args.get_or_undefined(1).to_u32(ctx)?;
    if pname == LINK_STATUS {
        let ok = with_gl_mut(this, ctx, |gl| Ok(gl.get_program_linked(program)))?;
        return Ok(JsValue::from(ok));
    }
    Ok(JsValue::null())
}

fn gl_use_program(this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let program = read_opt_id(args.get_or_undefined(0));
    with_gl_mut(this, ctx, |gl| {
        gl.use_program(program)
            .map_err(|e| JsNativeError::error().with_message(e.to_string()).into())
    })?;
    Ok(JsValue::undefined())
}

fn gl_get_attrib_location(
    _this: &JsValue,
    args: &[JsValue],
    ctx: &mut Context,
) -> JsResult<JsValue> {
    let name = read_str_arg(args, 1, "name", ctx)?;
    let loc = if name.contains("color") || name.contains("Color") {
        1i32
    } else {
        0i32
    };
    Ok(JsValue::from(loc))
}

fn gl_enable_vertex_attrib_array(
    this: &JsValue,
    args: &[JsValue],
    ctx: &mut Context,
) -> JsResult<JsValue> {
    let idx = args.get_or_undefined(0).to_u32(ctx)?;
    with_gl_mut(this, ctx, |gl| {
        gl.enable_vertex_attrib_array(idx);
        Ok(())
    })?;
    Ok(JsValue::undefined())
}

fn gl_vertex_attrib_pointer(
    this: &JsValue,
    args: &[JsValue],
    ctx: &mut Context,
) -> JsResult<JsValue> {
    let idx = args.get_or_undefined(0).to_u32(ctx)?;
    let size = args.get_or_undefined(1).to_u32(ctx)? as usize;
    let stride = args.get_or_undefined(4).to_u32(ctx)? as usize;
    let offset = args.get_or_undefined(5).to_u32(ctx)? as usize;
    with_gl_mut(this, ctx, |gl| {
        gl.vertex_attrib_pointer(idx, size, stride, offset);
        Ok(())
    })?;
    Ok(JsValue::undefined())
}

fn gl_draw_arrays(this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let mode = args.get_or_undefined(0).to_u32(ctx)?;
    let first = args.get_or_undefined(1).to_u32(ctx)? as usize;
    let count = args.get_or_undefined(2).to_u32(ctx)? as usize;
    with_gl_mut(this, ctx, |gl| {
        gl.draw_arrays(mode, first, count)
            .map_err(|e| JsNativeError::error().with_message(e.to_string()).into())
    })?;
    Ok(JsValue::undefined())
}

fn gl_read_pixels(this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let x = args.get_or_undefined(0).to_i32(ctx)?;
    let y = args.get_or_undefined(1).to_i32(ctx)?;
    let w = args.get_or_undefined(2).to_i32(ctx)?;
    let h = args.get_or_undefined(3).to_i32(ctx)?;
    let bytes = with_gl_mut(this, ctx, |gl| {
        gl.read_pixels(x, y, w, h)
            .map_err(|e| JsNativeError::error().with_message(e.to_string()).into())
    })?;
    if let Some(dst) = args.get_or_undefined(6).as_object() {
        let len_val = dst.get(js_string!("length"), ctx)?;
        let dst_len = if len_val.is_number() {
            let n = len_val.to_number(ctx)?;
            if n.is_finite() && n > 0.0 {
                n.floor().min(bytes.len() as f64) as usize
            } else {
                0
            }
        } else {
            0
        };
        let write_len = dst_len.min(bytes.len());
        for (i, &b) in bytes.iter().take(write_len).enumerate() {
            dst.set(i as u32, JsValue::from(b), false, ctx)?;
        }
        return Ok(JsValue::undefined());
    }
    let arr = boa_engine::object::builtins::JsUint8Array::from_iter(bytes, ctx)?;
    Ok(arr.into())
}
