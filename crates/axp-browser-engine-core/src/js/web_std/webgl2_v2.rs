//! WebGL 2.0 & Three.js `WebGLRenderer` state, VAO, instancing, query, and texture bindings
//! for `ecmar`.

use ecmar::heap::TypedArrayKind;
use ecmar::{EcmaResult, Handle, JsValue, Vm};

use crate::js::ecmar_rt::{
    StatelessMethodFn, arg, arg_f64, define_readonly_prop, define_stateless_method, js_bool,
    js_null, js_num, js_undef, range_error, type_error,
};
use crate::webgl2::{MAX_VERTICES, MAX_WEBGL_DIM, TRIANGLES, UNSIGNED_INT, UNSIGNED_SHORT};

use super::helpers::alloc_typed_array;
use super::webgl2::{read_opt_id, with_gl_mut, wrap_id};

const MAX_VIEWPORT_DIMS: u32 = 0x0D3A;
const MAX_SAMPLES: u32 = 0x8D57;
const MAX_3D_TEXTURE_SIZE: u32 = 0x8073;
const MAX_ARRAY_TEXTURE_LAYERS: u32 = 0x88FF;
const MAX_COLOR_ATTACHMENTS: u32 = 0x8CDF;
const MAX_DRAW_BUFFERS: u32 = 0x8824;
const DEPTH_BITS: u32 = 0x0D56;
const STENCIL_BITS: u32 = 0x0D57;
const SAMPLES: u32 = 0x80A9;
const SAMPLE_BUFFERS: u32 = 0x80A8;
const ACTIVE_TEXTURE: u32 = 0x84E0;
const TEXTURE0: u32 = 0x84C0;
const VERTEX_ATTRIB_ARRAY_ENABLED: u32 = 0x8622;
const VERTEX_ATTRIB_ARRAY_SIZE: u32 = 0x8623;
const VERTEX_ATTRIB_ARRAY_STRIDE: u32 = 0x8624;
const VERTEX_ATTRIB_ARRAY_TYPE: u32 = 0x8625;
const VERTEX_ATTRIB_ARRAY_NORMALIZED: u32 = 0x886A;
const FLOAT_ENUM: u32 = 0x1406;

const GL2_CONSTANTS: &[(&str, u32)] = &[
    ("MAX_VIEWPORT_DIMS", MAX_VIEWPORT_DIMS),
    ("MAX_SAMPLES", MAX_SAMPLES),
    ("MAX_3D_TEXTURE_SIZE", MAX_3D_TEXTURE_SIZE),
    ("MAX_ARRAY_TEXTURE_LAYERS", MAX_ARRAY_TEXTURE_LAYERS),
    ("MAX_COLOR_ATTACHMENTS", MAX_COLOR_ATTACHMENTS),
    ("MAX_DRAW_BUFFERS", MAX_DRAW_BUFFERS),
    ("DEPTH_BITS", DEPTH_BITS),
    ("STENCIL_BITS", STENCIL_BITS),
    ("SAMPLES", SAMPLES),
    ("SAMPLE_BUFFERS", SAMPLE_BUFFERS),
    ("ACTIVE_TEXTURE", ACTIVE_TEXTURE),
    ("CURRENT_PROGRAM", 0x8B8D),
    ("FRAMEBUFFER_BINDING", 0x8CA6),
    ("ARRAY_BUFFER_BINDING", 0x8894),
    ("TEXTURE_3D", 0x806F),
    ("TEXTURE_2D_ARRAY", 0x8C1A),
    ("TEXTURE_WRAP_R", 0x8072),
    ("READ_FRAMEBUFFER", 0x8CA8),
    ("DRAW_FRAMEBUFFER", 0x8CA9),
    ("RGBA8", 0x8058),
    ("RGB8", 0x8051),
    ("HALF_FLOAT", 0x140B),
    ("RGBA16F", 0x881A),
    ("RGBA32F", 0x8814),
    ("DEPTH_COMPONENT", 0x1902),
    ("DEPTH_STENCIL", 0x84F9),
    ("DEPTH24_STENCIL8", 0x88F0),
    ("KEEP", 0x1E00),
    ("REPLACE", 0x1E01),
    ("INCR", 0x1E02),
    ("DECR", 0x1E03),
    ("INVERT", 0x150A),
    ("INCR_WRAP", 0x8507),
    ("DECR_WRAP", 0x8508),
    ("VERTEX_ATTRIB_ARRAY_ENABLED", VERTEX_ATTRIB_ARRAY_ENABLED),
    ("VERTEX_ATTRIB_ARRAY_SIZE", VERTEX_ATTRIB_ARRAY_SIZE),
    ("VERTEX_ATTRIB_ARRAY_STRIDE", VERTEX_ATTRIB_ARRAY_STRIDE),
    ("VERTEX_ATTRIB_ARRAY_TYPE", VERTEX_ATTRIB_ARRAY_TYPE),
    (
        "VERTEX_ATTRIB_ARRAY_NORMALIZED",
        VERTEX_ATTRIB_ARRAY_NORMALIZED,
    ),
];

const GL2_METHODS: &[(&str, StatelessMethodFn)] = &[
    ("isEnabled", gl_is_enabled),
    ("depthRange", gl_noop),
    ("stencilFunc", gl_noop),
    ("stencilFuncSeparate", gl_noop),
    ("stencilMask", gl_noop),
    ("stencilMaskSeparate", gl_noop),
    ("stencilOp", gl_noop),
    ("stencilOpSeparate", gl_noop),
    ("blendColor", gl_noop),
    ("compressedTexImage2D", gl_noop),
    ("texStorage2D", gl_noop),
    ("texStorage3D", gl_noop),
    ("texImage3D", gl_noop),
    ("texSubImage3D", gl_noop),
    ("getBufferParameter", gl_return_zero),
    ("getTexParameter", gl_return_zero),
    ("getRenderbufferParameter", gl_return_zero),
    ("getFramebufferAttachmentParameter", gl_return_zero),
    ("getVertexAttrib", gl_get_vertex_attrib),
    ("getVertexAttribOffset", gl_return_zero),
    ("renderbufferStorageMultisample", gl_noop),
    ("blitFramebuffer", gl_noop),
    ("drawBuffers", gl_noop),
    ("createVertexArray", gl_create_vertex_array),
    ("deleteVertexArray", gl_noop),
    ("bindVertexArray", gl_bind_vertex_array),
    ("vertexAttribDivisor", gl_noop),
    ("drawArraysInstanced", gl_draw_arrays_instanced),
    ("drawElementsInstanced", gl_draw_elements_instanced),
    ("bufferSubData", gl_noop),
    ("uniform2i", gl_noop),
    ("uniform3i", gl_noop),
    ("uniform4i", gl_noop),
];

pub(super) fn attach_gl2_constants(vm: &mut Vm, obj: Handle) -> EcmaResult<()> {
    for &(name, val) in GL2_CONSTANTS {
        define_readonly_prop(vm, obj, name, js_num(f64::from(val)))?;
    }
    Ok(())
}

pub(super) fn attach_gl2_methods(vm: &mut Vm, proto: Handle) -> EcmaResult<()> {
    for &(name, f) in GL2_METHODS {
        define_stateless_method(vm, proto, name, f)?;
    }
    Ok(())
}

pub(super) fn gl2_get_parameter_extra(vm: &mut Vm, pname: u32) -> EcmaResult<Option<JsValue>> {
    if pname == MAX_VIEWPORT_DIMS {
        let dim = MAX_WEBGL_DIM as i32;
        let mut bytes = Vec::with_capacity(8);
        bytes.extend_from_slice(&dim.to_le_bytes());
        bytes.extend_from_slice(&dim.to_le_bytes());
        let arr = alloc_typed_array(vm, TypedArrayKind::Int32, bytes)?;
        return Ok(Some(JsValue::from_handle(arr)));
    }
    let num = match pname {
        MAX_SAMPLES | MAX_COLOR_ATTACHMENTS | MAX_DRAW_BUFFERS => Some(4.0),
        MAX_3D_TEXTURE_SIZE | MAX_ARRAY_TEXTURE_LAYERS => Some(256.0),
        DEPTH_BITS => Some(24.0),
        STENCIL_BITS => Some(8.0),
        SAMPLES | SAMPLE_BUFFERS => Some(0.0),
        ACTIVE_TEXTURE => Some(f64::from(TEXTURE0)),
        _ => None,
    };
    Ok(num.map(js_num))
}

fn gl_noop(_vm: &mut Vm, _this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    Ok(js_undef())
}

fn gl_return_zero(_vm: &mut Vm, _this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    Ok(js_num(0.0))
}

fn gl_is_enabled(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let cap = arg_f64(vm, args, 0).unwrap_or(0.0) as u32;
    let enabled = with_gl_mut(vm, this, |gl| Ok(gl.is_enabled(cap)))?;
    Ok(js_bool(enabled))
}

fn gl_get_vertex_attrib(vm: &mut Vm, _this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let pname = arg_f64(vm, args, 1).unwrap_or(0.0) as u32;
    let val = match pname {
        VERTEX_ATTRIB_ARRAY_ENABLED | VERTEX_ATTRIB_ARRAY_NORMALIZED => js_bool(false),
        VERTEX_ATTRIB_ARRAY_SIZE => js_num(4.0),
        VERTEX_ATTRIB_ARRAY_STRIDE => js_num(0.0),
        VERTEX_ATTRIB_ARRAY_TYPE => js_num(f64::from(FLOAT_ENUM)),
        _ => js_null(),
    };
    Ok(val)
}

fn gl_create_vertex_array(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let id = with_gl_mut(vm, this, |gl| {
        gl.create_vertex_array()
            .map_err(|e| range_error(&e.to_string()))
    })?;
    wrap_id(vm, id)
}

fn gl_bind_vertex_array(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let vao = read_opt_id(vm, arg(args, 0));
    with_gl_mut(vm, this, |gl| {
        gl.bind_vertex_array(vao);
        Ok(())
    })?;
    Ok(js_undef())
}

fn gl_draw_arrays_instanced(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let mode = arg_f64(vm, args, 0).unwrap_or(0.0) as u32;
    let first = arg_f64(vm, args, 1).unwrap_or(0.0).max(0.0) as usize;
    let count = arg_f64(vm, args, 2).unwrap_or(0.0).max(0.0) as usize;
    let instance_count = arg_f64(vm, args, 3).unwrap_or(0.0).max(0.0) as usize;
    if count > MAX_VERTICES {
        return Err(range_error(&format!(
            "drawArraysInstanced count {count} exceeds maximum ({MAX_VERTICES})"
        )));
    }
    if mode == TRIANGLES && instance_count > 0 {
        with_gl_mut(vm, this, |gl| {
            gl.draw_arrays(mode, first, count)
                .map_err(|e| type_error(&e.to_string()))
        })?;
    }
    Ok(js_undef())
}

fn gl_draw_elements_instanced(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let mode = arg_f64(vm, args, 0).unwrap_or(0.0) as u32;
    let count = arg_f64(vm, args, 1).unwrap_or(0.0).max(0.0) as usize;
    let index_type = arg_f64(vm, args, 2).unwrap_or(0.0) as u32;
    let offset = arg_f64(vm, args, 3).unwrap_or(0.0).max(0.0) as usize;
    let instance_count = arg_f64(vm, args, 4).unwrap_or(0.0).max(0.0) as usize;
    if count > MAX_VERTICES {
        return Err(range_error(&format!(
            "drawElementsInstanced count {count} exceeds maximum ({MAX_VERTICES})"
        )));
    }
    let supported_index = index_type == UNSIGNED_SHORT || index_type == UNSIGNED_INT;
    if mode == TRIANGLES && supported_index && instance_count > 0 {
        with_gl_mut(vm, this, |gl| {
            gl.draw_elements(mode, count, index_type, offset)
                .map_err(|e| type_error(&e.to_string()))
        })?;
    }
    Ok(js_undef())
}
