//! Lazy `<canvas>.getContext('webgl2')` / `('webgl')` JS bindings backed by [`WebGl2Context`] for `ecmar`.

use std::any::Any;
use std::collections::HashMap;

use ecmar::heap::TypedArrayKind;
use ecmar::{EcmaResult, Handle, HostData, JsValue, Vm};

use crate::canvas2d::MAX_TOTAL_CANVAS_BYTES;
use crate::js::ecmar_rt::{
    arg, arg_f64, define_method, define_readonly_prop, get_prop, get_this_data, get_vm_data,
    get_vm_data_mut, install_host_data_object, js_bool, js_null, js_num, js_undef, range_error,
    set_prop, set_vm_data, type_error,
};
use crate::webgl2::{
    ARRAY_BUFFER, COLOR_BUFFER_BIT, COMPILE_STATUS, DEPTH_BUFFER_BIT, DYNAMIC_DRAW,
    ELEMENT_ARRAY_BUFFER, FLOAT, FRAGMENT_SHADER, LINK_STATUS, MAX_BUFFER_FLOATS, RGBA,
    STATIC_DRAW, TRIANGLES, UNSIGNED_BYTE, VERTEX_SHADER, WebGl2Context,
};

use super::helpers::{alloc_typed_array, read_str_arg};

const MAX_WEBGL_SURFACES: usize = 16;

#[derive(Default)]
struct WebGl2Store {
    surfaces: HashMap<(u32, u32), WebGl2Context>,
}

#[derive(Clone)]
struct WebGl2CtxHandle {
    slot: u32,
    generation: u32,
}

impl HostData for WebGl2CtxHandle {
    fn as_any(&self) -> &dyn Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }
}

#[derive(Clone)]
struct WebGl2ObjectId {
    id: u32,
}

impl HostData for WebGl2ObjectId {
    fn as_any(&self) -> &dyn Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }
}

pub(super) fn install_webgl2_store(vm: &mut Vm) {
    set_vm_data(vm, WebGl2Store::default());
}

pub(super) fn has_webgl2_context(vm: &Vm, slot: u32, generation: u32) -> bool {
    get_vm_data::<WebGl2Store>(vm).is_some_and(|s| s.surfaces.contains_key(&(slot, generation)))
}

/// Snapshot all allocated WebGL2 RGBA8 buffers keyed by DOM slot index.
pub(super) fn snapshot_webgl2_frames(vm: &Vm) -> HashMap<u32, (u32, u32, Vec<u8>)> {
    let Some(store) = get_vm_data::<WebGl2Store>(vm) else {
        return HashMap::new();
    };
    let mut frames = HashMap::new();
    for (&(slot, _gen), gl) in &store.surfaces {
        if let Some(frame) = gl.snapshot_rgba() {
            frames.insert(slot, frame);
        }
    }
    frames
}

pub(super) fn get_webgl2_context(
    vm: &mut Vm,
    slot: u32,
    generation: u32,
    width: u32,
    height: u32,
) -> EcmaResult<JsValue> {
    let key = (slot, generation);
    let store = get_vm_data_mut::<WebGl2Store>(vm)
        .ok_or_else(|| type_error("WebGL2 store not initialized"))?;
    if !store.surfaces.contains_key(&key) {
        if store.surfaces.len() >= MAX_WEBGL_SURFACES {
            return Err(range_error("maximum active WebGL2 surfaces exceeded"));
        }
        let surface = WebGl2Context::new(width, height).map_err(|e| range_error(&e.to_string()))?;
        let total_bytes = store
            .surfaces
            .values()
            .fold(0usize, |acc, gl| acc.saturating_add(gl.byte_len()));
        if total_bytes.saturating_add(surface.byte_len()) > MAX_TOTAL_CANVAS_BYTES {
            return Err(range_error("maximum total WebGL2 byte budget exceeded"));
        }
        store.surfaces.insert(key, surface);
    }
    let obj = build_webgl2_object(vm, WebGl2CtxHandle { slot, generation })?;
    Ok(JsValue::from_handle(obj))
}

fn build_webgl2_object(vm: &mut Vm, handle: WebGl2CtxHandle) -> EcmaResult<Handle> {
    let obj = install_host_data_object(vm, vm.object_proto(), handle)?;
    attach_gl_constants(vm, obj)?;
    attach_gl_methods(vm, obj)?;
    Ok(obj)
}

fn attach_gl_constants(vm: &mut Vm, obj: Handle) -> EcmaResult<()> {
    define_readonly_prop(
        vm,
        obj,
        "COLOR_BUFFER_BIT",
        js_num(f64::from(COLOR_BUFFER_BIT)),
    )?;
    define_readonly_prop(
        vm,
        obj,
        "DEPTH_BUFFER_BIT",
        js_num(f64::from(DEPTH_BUFFER_BIT)),
    )?;
    define_readonly_prop(vm, obj, "ARRAY_BUFFER", js_num(f64::from(ARRAY_BUFFER)))?;
    define_readonly_prop(
        vm,
        obj,
        "ELEMENT_ARRAY_BUFFER",
        js_num(f64::from(ELEMENT_ARRAY_BUFFER)),
    )?;
    define_readonly_prop(vm, obj, "TRIANGLES", js_num(f64::from(TRIANGLES)))?;
    define_readonly_prop(vm, obj, "VERTEX_SHADER", js_num(f64::from(VERTEX_SHADER)))?;
    define_readonly_prop(
        vm,
        obj,
        "FRAGMENT_SHADER",
        js_num(f64::from(FRAGMENT_SHADER)),
    )?;
    define_readonly_prop(vm, obj, "STATIC_DRAW", js_num(f64::from(STATIC_DRAW)))?;
    define_readonly_prop(vm, obj, "DYNAMIC_DRAW", js_num(f64::from(DYNAMIC_DRAW)))?;
    define_readonly_prop(vm, obj, "FLOAT", js_num(f64::from(FLOAT)))?;
    define_readonly_prop(vm, obj, "RGBA", js_num(f64::from(RGBA)))?;
    define_readonly_prop(vm, obj, "UNSIGNED_BYTE", js_num(f64::from(UNSIGNED_BYTE)))?;
    define_readonly_prop(vm, obj, "COMPILE_STATUS", js_num(f64::from(COMPILE_STATUS)))?;
    define_readonly_prop(vm, obj, "LINK_STATUS", js_num(f64::from(LINK_STATUS)))?;
    Ok(())
}

fn attach_gl_methods(vm: &mut Vm, obj: Handle) -> EcmaResult<()> {
    define_method(vm, obj, "clearColor", Box::new(gl_clear_color))?;
    define_method(vm, obj, "clear", Box::new(gl_clear))?;
    define_method(vm, obj, "viewport", Box::new(gl_viewport))?;
    define_method(vm, obj, "createBuffer", Box::new(gl_create_buffer))?;
    define_method(vm, obj, "bindBuffer", Box::new(gl_bind_buffer))?;
    define_method(vm, obj, "bufferData", Box::new(gl_buffer_data))?;
    define_method(vm, obj, "createShader", Box::new(gl_create_shader))?;
    define_method(vm, obj, "shaderSource", Box::new(gl_shader_source))?;
    define_method(vm, obj, "compileShader", Box::new(gl_compile_shader))?;
    define_method(
        vm,
        obj,
        "getShaderParameter",
        Box::new(gl_get_shader_parameter),
    )?;
    define_method(vm, obj, "createProgram", Box::new(gl_create_program))?;
    define_method(vm, obj, "attachShader", Box::new(gl_attach_shader))?;
    define_method(vm, obj, "linkProgram", Box::new(gl_link_program))?;
    define_method(
        vm,
        obj,
        "getProgramParameter",
        Box::new(gl_get_program_parameter),
    )?;
    define_method(vm, obj, "useProgram", Box::new(gl_use_program))?;
    define_method(
        vm,
        obj,
        "getAttribLocation",
        Box::new(gl_get_attrib_location),
    )?;
    define_method(
        vm,
        obj,
        "enableVertexAttribArray",
        Box::new(gl_enable_vertex_attrib_array),
    )?;
    define_method(
        vm,
        obj,
        "vertexAttribPointer",
        Box::new(gl_vertex_attrib_pointer),
    )?;
    define_method(vm, obj, "drawArrays", Box::new(gl_draw_arrays))?;
    define_method(vm, obj, "readPixels", Box::new(gl_read_pixels))?;
    Ok(())
}

fn with_gl_mut<R>(
    vm: &mut Vm,
    this: JsValue,
    f: impl FnOnce(&mut WebGl2Context) -> EcmaResult<R>,
) -> EcmaResult<R> {
    let handle = get_this_data::<WebGl2CtxHandle>(vm, this)
        .ok_or_else(|| type_error("invalid WebGL2RenderingContext"))?;
    let key = (handle.slot, handle.generation);
    let store = get_vm_data_mut::<WebGl2Store>(vm)
        .ok_or_else(|| type_error("WebGL2 store not initialized"))?;
    let gl = store
        .surfaces
        .get_mut(&key)
        .ok_or_else(|| type_error("WebGL2 surface not found"))?;
    f(gl)
}

fn wrap_id(vm: &mut Vm, id: u32) -> EcmaResult<JsValue> {
    let obj = install_host_data_object(vm, vm.object_proto(), WebGl2ObjectId { id })?;
    Ok(JsValue::from_handle(obj))
}

fn read_opt_id(vm: &Vm, val: JsValue) -> Option<u32> {
    if val.is_nullish() {
        return None;
    }
    val.as_handle()
        .and_then(|h| vm.host_data::<WebGl2ObjectId>(h).map(|d| d.id))
}

fn require_id(vm: &Vm, val: JsValue, label: &str) -> EcmaResult<u32> {
    read_opt_id(vm, val).ok_or_else(|| type_error(&format!("expected {label}")))
}

fn gl_clear_color(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let r = arg_f64(vm, args, 0).unwrap_or(0.0) as f32;
    let g = arg_f64(vm, args, 1).unwrap_or(0.0) as f32;
    let b = arg_f64(vm, args, 2).unwrap_or(0.0) as f32;
    let a = arg_f64(vm, args, 3).unwrap_or(0.0) as f32;
    with_gl_mut(vm, this, |gl| {
        gl.clear_color(r, g, b, a);
        Ok(())
    })?;
    Ok(js_undef())
}

fn gl_clear(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let mask = arg_f64(vm, args, 0).unwrap_or(0.0) as u32;
    with_gl_mut(vm, this, |gl| {
        gl.clear(mask);
        Ok(())
    })?;
    Ok(js_undef())
}

fn gl_viewport(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let x = arg_f64(vm, args, 0).unwrap_or(0.0) as i32;
    let y = arg_f64(vm, args, 1).unwrap_or(0.0) as i32;
    let w = arg_f64(vm, args, 2).unwrap_or(0.0) as i32;
    let h = arg_f64(vm, args, 3).unwrap_or(0.0) as i32;
    with_gl_mut(vm, this, |gl| {
        gl.viewport(x, y, w, h);
        Ok(())
    })?;
    Ok(js_undef())
}

fn gl_create_buffer(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let id = with_gl_mut(vm, this, |gl| {
        gl.create_buffer().map_err(|e| range_error(&e.to_string()))
    })?;
    wrap_id(vm, id)
}

fn gl_bind_buffer(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let target = arg_f64(vm, args, 0).unwrap_or(0.0) as u32;
    let buffer = read_opt_id(vm, arg(args, 1));
    with_gl_mut(vm, this, |gl| {
        gl.bind_buffer(target, buffer);
        Ok(())
    })?;
    Ok(js_undef())
}

fn gl_buffer_data(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let target = arg_f64(vm, args, 0).unwrap_or(0.0) as u32;
    let data_obj = arg(args, 1)
        .as_handle()
        .ok_or_else(|| type_error("bufferData expects array-like data"))?;
    let len_val = get_prop(vm, data_obj, "length")?;
    let len = vm.to_number(len_val).max(0.0) as u32;
    if (len as usize) > MAX_BUFFER_FLOATS {
        return Err(range_error(&format!(
            "bufferData length {len} exceeds maximum ({MAX_BUFFER_FLOATS})"
        )));
    }
    let mut floats = Vec::with_capacity(len as usize);
    for i in 0..len {
        let v = get_prop(vm, data_obj, &i.to_string())?;
        floats.push(vm.to_number(v) as f32);
    }
    with_gl_mut(vm, this, |gl| {
        gl.buffer_data(target, floats)
            .map_err(|e| type_error(&e.to_string()))
    })?;
    Ok(js_undef())
}

fn gl_create_shader(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let kind = arg_f64(vm, args, 0).unwrap_or(0.0) as u32;
    let id = with_gl_mut(vm, this, |gl| {
        gl.create_shader(kind)
            .map_err(|e| type_error(&e.to_string()))
    })?;
    wrap_id(vm, id)
}

fn gl_shader_source(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let shader = require_id(vm, arg(args, 0), "WebGLShader")?;
    let source = read_str_arg(vm, args, 1, "source")?;
    with_gl_mut(vm, this, |gl| {
        gl.shader_source(shader, &source)
            .map_err(|e| type_error(&e.to_string()))
    })?;
    Ok(js_undef())
}

fn gl_compile_shader(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let shader = require_id(vm, arg(args, 0), "WebGLShader")?;
    with_gl_mut(vm, this, |gl| {
        gl.compile_shader(shader)
            .map_err(|e| type_error(&e.to_string()))
    })?;
    Ok(js_undef())
}

fn gl_get_shader_parameter(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let shader = require_id(vm, arg(args, 0), "WebGLShader")?;
    let pname = arg_f64(vm, args, 1).unwrap_or(0.0) as u32;
    if pname == COMPILE_STATUS {
        let ok = with_gl_mut(vm, this, |gl| Ok(gl.get_shader_compiled(shader)))?;
        return Ok(js_bool(ok));
    }
    Ok(js_null())
}

fn gl_create_program(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let id = with_gl_mut(vm, this, |gl| {
        gl.create_program().map_err(|e| range_error(&e.to_string()))
    })?;
    wrap_id(vm, id)
}

fn gl_attach_shader(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let program = require_id(vm, arg(args, 0), "WebGLProgram")?;
    let shader = require_id(vm, arg(args, 1), "WebGLShader")?;
    with_gl_mut(vm, this, |gl| {
        gl.attach_shader(program, shader)
            .map_err(|e| type_error(&e.to_string()))
    })?;
    Ok(js_undef())
}

fn gl_link_program(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let program = require_id(vm, arg(args, 0), "WebGLProgram")?;
    with_gl_mut(vm, this, |gl| {
        gl.link_program(program)
            .map_err(|e| type_error(&e.to_string()))
    })?;
    Ok(js_undef())
}

fn gl_get_program_parameter(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let program = require_id(vm, arg(args, 0), "WebGLProgram")?;
    let pname = arg_f64(vm, args, 1).unwrap_or(0.0) as u32;
    if pname == LINK_STATUS {
        let ok = with_gl_mut(vm, this, |gl| Ok(gl.get_program_linked(program)))?;
        return Ok(js_bool(ok));
    }
    Ok(js_null())
}

fn gl_use_program(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let program = read_opt_id(vm, arg(args, 0));
    with_gl_mut(vm, this, |gl| {
        gl.use_program(program)
            .map_err(|e| type_error(&e.to_string()))
    })?;
    Ok(js_undef())
}

fn gl_get_attrib_location(vm: &mut Vm, _this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let name = read_str_arg(vm, args, 1, "name")?;
    let loc = if name.contains("color") || name.contains("Color") {
        1.0
    } else {
        0.0
    };
    Ok(js_num(loc))
}

fn gl_enable_vertex_attrib_array(
    vm: &mut Vm,
    this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    let idx = arg_f64(vm, args, 0).unwrap_or(0.0) as u32;
    with_gl_mut(vm, this, |gl| {
        gl.enable_vertex_attrib_array(idx);
        Ok(())
    })?;
    Ok(js_undef())
}

fn gl_vertex_attrib_pointer(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let idx = arg_f64(vm, args, 0).unwrap_or(0.0) as u32;
    let size = arg_f64(vm, args, 1).unwrap_or(0.0) as usize;
    let stride = arg_f64(vm, args, 4).unwrap_or(0.0) as usize;
    let offset = arg_f64(vm, args, 5).unwrap_or(0.0) as usize;
    with_gl_mut(vm, this, |gl| {
        gl.vertex_attrib_pointer(idx, size, stride, offset);
        Ok(())
    })?;
    Ok(js_undef())
}

fn gl_draw_arrays(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let mode = arg_f64(vm, args, 0).unwrap_or(0.0) as u32;
    let first = arg_f64(vm, args, 1).unwrap_or(0.0) as usize;
    let count = arg_f64(vm, args, 2).unwrap_or(0.0) as usize;
    with_gl_mut(vm, this, |gl| {
        gl.draw_arrays(mode, first, count)
            .map_err(|e| type_error(&e.to_string()))
    })?;
    Ok(js_undef())
}

fn gl_read_pixels(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let x = arg_f64(vm, args, 0).unwrap_or(0.0) as i32;
    let y = arg_f64(vm, args, 1).unwrap_or(0.0) as i32;
    let w = arg_f64(vm, args, 2).unwrap_or(0.0) as i32;
    let h = arg_f64(vm, args, 3).unwrap_or(0.0) as i32;
    let bytes = with_gl_mut(vm, this, |gl| {
        gl.read_pixels(x, y, w, h)
            .map_err(|e| type_error(&e.to_string()))
    })?;
    if let Some(dst) = arg(args, 6).as_handle() {
        let len_val = get_prop(vm, dst, "length")?;
        let n = vm.to_number(len_val);
        let dst_len = if n.is_finite() && n > 0.0 {
            n.floor().min(bytes.len() as f64) as usize
        } else {
            0
        };
        let write_len = dst_len.min(bytes.len());
        for (i, &b) in bytes.iter().take(write_len).enumerate() {
            set_prop(vm, dst, &i.to_string(), js_num(f64::from(b)))?;
        }
        return Ok(js_undef());
    }
    let arr = alloc_typed_array(vm, TypedArrayKind::Uint8, bytes)?;
    Ok(JsValue::from_handle(arr))
}
