//! WebGL 2.0 & Three.js `WebGLRenderer` state, VAO, instancing, query, and texture bindings
//! for `ecmar`.

use ecmar::heap::TypedArrayKind;
use ecmar::{EcmaResult, Handle, JsValue, Vm};

use crate::js::ecmar_rt::{
    StatelessMethodFn, alloc_array, arg, arg_f64, define_readonly_prop, define_stateless_method,
    js_bool, js_null, js_num, js_str, js_undef, range_error, type_error,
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
const UNIFORM_BUFFER: u32 = 0x8A11;
const UNIFORM_BLOCK_DATA_SIZE: u32 = 0x8A40;
const UNIFORM_BLOCK_ACTIVE_UNIFORMS: u32 = 0x8A42;
const UNIFORM_BLOCK_ACTIVE_UNIFORM_INDICES: u32 = 0x8A43;
const UNIFORM_OFFSET: u32 = 0x8A3B;
const INVALID_INDEX: u32 = 0xFFFF_FFFF;
const SYNC_GPU_COMMANDS_COMPLETE: u32 = 0x9117;
const ALREADY_SIGNALED: u32 = 0x911A;
const CONDITION_SATISFIED: u32 = 0x911C;
const TIMEOUT_EXPIRED: u32 = 0x911B;
const WAIT_FAILED: u32 = 0x911D;
const SYNC_STATUS: u32 = 0x9114;
const SIGNALED: u32 = 0x9119;
const UNSIGNALED: u32 = 0x9118;
const QUERY_RESULT: u32 = 0x8866;
const QUERY_RESULT_AVAILABLE: u32 = 0x8867;
const ANY_SAMPLES_PASSED: u32 = 0x8C2F;
const ANY_SAMPLES_PASSED_CONSERVATIVE: u32 = 0x8D6A;
const TRANSFORM_FEEDBACK_PRIMITIVES_WRITTEN: u32 = 0x8C88;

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
    ("UNIFORM_BUFFER", UNIFORM_BUFFER),
    ("UNIFORM_BLOCK_DATA_SIZE", UNIFORM_BLOCK_DATA_SIZE),
    (
        "UNIFORM_BLOCK_ACTIVE_UNIFORMS",
        UNIFORM_BLOCK_ACTIVE_UNIFORMS,
    ),
    (
        "UNIFORM_BLOCK_ACTIVE_UNIFORM_INDICES",
        UNIFORM_BLOCK_ACTIVE_UNIFORM_INDICES,
    ),
    ("UNIFORM_OFFSET", UNIFORM_OFFSET),
    ("INVALID_INDEX", INVALID_INDEX),
    ("SYNC_GPU_COMMANDS_COMPLETE", SYNC_GPU_COMMANDS_COMPLETE),
    ("ALREADY_SIGNALED", ALREADY_SIGNALED),
    ("CONDITION_SATISFIED", CONDITION_SATISFIED),
    ("TIMEOUT_EXPIRED", TIMEOUT_EXPIRED),
    ("WAIT_FAILED", WAIT_FAILED),
    ("SYNC_STATUS", SYNC_STATUS),
    ("SIGNALED", SIGNALED),
    ("UNSIGNALED", UNSIGNALED),
    ("QUERY_RESULT", QUERY_RESULT),
    ("QUERY_RESULT_AVAILABLE", QUERY_RESULT_AVAILABLE),
    ("ANY_SAMPLES_PASSED", ANY_SAMPLES_PASSED),
    (
        "ANY_SAMPLES_PASSED_CONSERVATIVE",
        ANY_SAMPLES_PASSED_CONSERVATIVE,
    ),
    (
        "TRANSFORM_FEEDBACK_PRIMITIVES_WRITTEN",
        TRANSFORM_FEEDBACK_PRIMITIVES_WRITTEN,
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
    ("bindAttribLocation", gl_noop),
    ("detachShader", gl_noop),
    ("getAttachedShaders", gl_get_attached_shaders),
    ("getShaderSource", gl_get_shader_source),
    ("getUniform", gl_return_null),
    ("vertexAttrib1f", gl_noop),
    ("vertexAttrib2f", gl_noop),
    ("vertexAttrib3f", gl_noop),
    ("vertexAttrib4f", gl_noop),
    ("vertexAttrib4fv", gl_noop),
    ("vertexAttribIPointer", gl_noop),
    ("getUniformBlockIndex", gl_return_zero),
    ("uniformBlockBinding", gl_noop),
    (
        "getActiveUniformBlockParameter",
        gl_get_active_uniform_block_parameter,
    ),
    ("getActiveUniforms", gl_get_active_uniforms),
    ("bindBufferBase", gl_noop),
    ("bindBufferRange", gl_noop),
    ("createSampler", gl_create_opaque_id),
    ("deleteSampler", gl_noop),
    ("bindSampler", gl_noop),
    ("samplerParameteri", gl_noop),
    ("samplerParameterf", gl_noop),
    ("createQuery", gl_create_opaque_id),
    ("deleteQuery", gl_noop),
    ("beginQuery", gl_noop),
    ("endQuery", gl_noop),
    ("getQueryParameter", gl_get_query_parameter),
    ("createSync", gl_create_opaque_id),
    ("fenceSync", gl_create_opaque_id),
    ("deleteSync", gl_noop),
    ("clientWaitSync", gl_client_wait_sync),
    ("getSyncParameter", gl_get_sync_parameter),
    ("invalidateFramebuffer", gl_noop),
    ("readBuffer", gl_noop),
    ("getFragDataLocation", gl_return_zero),
    ("copyTexImage2D", gl_noop),
    ("copyTexSubImage2D", gl_noop),
    ("copyTexSubImage3D", gl_noop),
    ("compressedTexSubImage2D", gl_noop),
    ("compressedTexImage3D", gl_noop),
    ("compressedTexSubImage3D", gl_noop),
    ("makeXRCompatible", gl_make_xr_compatible),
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

fn gl_return_null(_vm: &mut Vm, _this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    Ok(js_null())
}

fn gl_create_opaque_id(vm: &mut Vm, _this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    wrap_id(vm, 1)
}

fn gl_make_xr_compatible(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    with_gl_mut(vm, this, |_| Ok(()))?;
    crate::js::ecmar_rt::make_resolved_promise(vm, js_undef())
}

pub(super) fn f16_bits_to_f32(bits: u16) -> f32 {
    let sign = u32::from((bits >> 15) & 1) << 31;
    let exp = u32::from((bits >> 10) & 0x1F);
    let mant = u32::from(bits & 0x03FF);
    let f32_bits = if exp == 0 {
        if mant == 0 {
            sign
        } else {
            let mut m = mant;
            let mut e = -14i32;
            while (m & 0x0400) == 0 {
                m <<= 1;
                e -= 1;
            }
            m &= 0x03FF;
            sign | (((e + 127) as u32) << 23) | (m << 13)
        }
    } else if exp == 31 {
        sign | 0x7F80_0000 | (mant << 13)
    } else {
        sign | ((exp + 112) << 23) | (mant << 13)
    };
    f32::from_bits(f32_bits)
}

fn gl_get_attached_shaders(vm: &mut Vm, _this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let arr = alloc_array(vm, Vec::new())?;
    Ok(JsValue::from_handle(arr))
}

fn gl_get_shader_source(vm: &mut Vm, _this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    js_str(vm, "")
}

fn gl_get_active_uniform_block_parameter(
    vm: &mut Vm,
    _this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    let pname = arg_f64(vm, args, 2).unwrap_or(0.0) as u32;
    if pname == UNIFORM_BLOCK_ACTIVE_UNIFORM_INDICES {
        let arr = alloc_typed_array(vm, TypedArrayKind::Uint32, Vec::new())?;
        return Ok(JsValue::from_handle(arr));
    }
    Ok(js_num(0.0))
}

fn gl_get_active_uniforms(vm: &mut Vm, _this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let arr = alloc_array(vm, Vec::new())?;
    Ok(JsValue::from_handle(arr))
}

fn gl_get_query_parameter(vm: &mut Vm, _this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let pname = arg_f64(vm, args, 1).unwrap_or(0.0) as u32;
    if pname == QUERY_RESULT_AVAILABLE {
        return Ok(js_bool(true));
    }
    Ok(js_num(0.0))
}

fn gl_client_wait_sync(_vm: &mut Vm, _this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    Ok(js_num(f64::from(ALREADY_SIGNALED)))
}

fn gl_get_sync_parameter(vm: &mut Vm, _this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let pname = arg_f64(vm, args, 1).unwrap_or(0.0) as u32;
    if pname == SYNC_STATUS {
        return Ok(js_num(f64::from(SIGNALED)));
    }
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

#[cfg(test)]
mod tests {
    #[test]
    fn supports_program_ubo_sampler_query_sync_and_copy_tex_methods() {
        let html = r#"<!doctype html><html><body><canvas id="c" width="16" height="16"></canvas><div id="out"></div><script>
            var gl = document.getElementById('c').getContext('webgl2');
            var vs = gl.createShader(gl.VERTEX_SHADER);
            gl.shaderSource(vs, 'void main() {}');
            gl.compileShader(vs);
            var prog = gl.createProgram();
            gl.attachShader(prog, vs);
            gl.bindAttribLocation(prog, 0, 'position');
            gl.linkProgram(prog);
            gl.validateProgram(prog);
            var ok = Array.isArray(gl.getAttachedShaders(prog))
                && gl.getShaderSource(vs) === ''
                && gl.getUniform(prog, gl.getUniformLocation(prog, 'u')) === null
                && gl.getFragDataLocation(prog, 'outColor') === 0;
            gl.detachShader(prog, vs);
            gl.disableVertexAttribArray(0);
            gl.vertexAttrib1f(0, 1);
            gl.vertexAttrib2f(0, 1, 2);
            gl.vertexAttrib3f(0, 1, 2, 3);
            gl.vertexAttrib4f(0, 1, 2, 3, 4);
            gl.vertexAttrib4fv(0, [1, 2, 3, 4]);
            gl.vertexAttribIPointer(0, 1, gl.INT, 0, 0);
            var blockIdx = gl.getUniformBlockIndex(prog, 'Globals');
            gl.uniformBlockBinding(prog, blockIdx, 0);
            var ubo = gl.createBuffer();
            gl.bindBufferBase(gl.UNIFORM_BUFFER, 0, ubo);
            gl.bindBufferRange(gl.UNIFORM_BUFFER, 0, ubo, 0, 64);
            ok = ok
                && blockIdx === 0
                && gl.getActiveUniformBlockParameter(prog, 0, gl.UNIFORM_BLOCK_DATA_SIZE) === 0
                && gl.getActiveUniformBlockParameter(prog, 0, gl.UNIFORM_BLOCK_ACTIVE_UNIFORM_INDICES).length === 0
                && Array.isArray(gl.getActiveUniforms(prog, [0], gl.UNIFORM_OFFSET));
            var sampler = gl.createSampler();
            gl.bindSampler(0, sampler);
            gl.samplerParameteri(sampler, gl.TEXTURE_MIN_FILTER, gl.LINEAR);
            gl.samplerParameterf(sampler, gl.TEXTURE_MAG_FILTER, gl.LINEAR);
            gl.deleteSampler(sampler);
            var query = gl.createQuery();
            gl.beginQuery(gl.ANY_SAMPLES_PASSED, query);
            gl.endQuery(gl.ANY_SAMPLES_PASSED);
            ok = ok
                && !!sampler && !!query
                && gl.getQueryParameter(query, gl.QUERY_RESULT_AVAILABLE) === true
                && gl.getQueryParameter(query, gl.QUERY_RESULT) === 0;
            gl.deleteQuery(query);
            var sync = gl.createSync();
            var fence = gl.fenceSync(gl.SYNC_GPU_COMMANDS_COMPLETE, 0);
            ok = ok
                && !!sync && !!fence
                && gl.clientWaitSync(fence, 0, 0) === gl.ALREADY_SIGNALED
                && gl.getSyncParameter(fence, gl.SYNC_STATUS) === gl.SIGNALED;
            gl.deleteSync(sync);
            gl.deleteSync(fence);
            gl.invalidateFramebuffer(gl.FRAMEBUFFER, [gl.COLOR_ATTACHMENT0]);
            gl.readBuffer(gl.COLOR_ATTACHMENT0);
            gl.copyTexImage2D(gl.TEXTURE_2D, 0, gl.RGBA, 0, 0, 4, 4, 0);
            gl.copyTexSubImage2D(gl.TEXTURE_2D, 0, 0, 0, 0, 0, 4, 4);
            gl.copyTexSubImage3D(gl.TEXTURE_3D, 0, 0, 0, 0, 0, 0, 4, 4);
            gl.compressedTexSubImage2D(gl.TEXTURE_2D, 0, 0, 0, 4, 4, 0, null);
            gl.compressedTexImage3D(gl.TEXTURE_3D, 0, 0, 4, 4, 1, 0, null);
            gl.compressedTexSubImage3D(gl.TEXTURE_3D, 0, 0, 0, 0, 4, 4, 1, 0, null);
            document.getElementById('out').textContent = String(ok);
        </script></body></html>"#;
        let mut dom = crate::dom::parse_html_chunked(html);
        crate::js::execute_document_scripts(&mut dom, crate::js::JsLimits::default())
            .expect("WebGL2 Three.js program/UBO/sampler/query/sync script should succeed");
        assert!(dom.text_content(dom.document_slot()).contains("true"));
    }
}
