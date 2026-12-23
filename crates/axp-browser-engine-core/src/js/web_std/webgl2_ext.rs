//! Extended WebGL 1.0 / 2.0 constants, state queries, pipeline state, uniforms,
//! textures, framebuffers, and renderbuffers for `ecmar`.

use ecmar::heap::TypedArrayKind;
use ecmar::{EcmaResult, Handle, JsValue, Vm};

use crate::js::ecmar_rt::{
    StatelessMethodFn, alloc_array, alloc_object, arg, arg_f64, define_readonly_prop,
    define_stateless_method, js_bool, js_null, js_num, js_str, js_undef, range_error, set_prop,
    type_error,
};
use crate::webgl2::{
    ARRAY_BUFFER, BLEND, COLOR_ATTACHMENT0, COLOR_BUFFER_BIT, COMPILE_STATUS, DEPTH_BUFFER_BIT,
    DEPTH_TEST, DYNAMIC_DRAW, ELEMENT_ARRAY_BUFFER, EQUAL, FLOAT, FRAGMENT_SHADER, FRAMEBUFFER,
    LEQUAL, LESS, LINK_STATUS, MAX_WEBGL_DIM, ONE_MINUS_SRC_ALPHA, RGBA, SCISSOR_TEST, SRC_ALPHA,
    STATIC_DRAW, STENCIL_BUFFER_BIT, STENCIL_TEST, TEXTURE_2D, TRIANGLES, UNSIGNED_BYTE,
    UNSIGNED_INT, UNSIGNED_SHORT, VERTEX_SHADER,
};

use super::helpers::{alloc_typed_array, read_str_arg};
use super::webgl2::{read_f32_slice, read_opt_id, read_u8_slice, require_id, with_gl_mut, wrap_id};
use super::webgl2_v2::gl2_get_parameter_extra;

pub(super) const DELETE_STATUS: u32 = 0x8B80;
pub(super) const VALIDATE_STATUS: u32 = 0x8B83;
pub(super) const ACTIVE_UNIFORMS: u32 = 0x8B86;
pub(super) const ACTIVE_ATTRIBUTES: u32 = 0x8B89;

const FRAMEBUFFER_COMPLETE: u32 = 0x8CD5;
const LOW_FLOAT: u32 = 0x8DF0;
const MEDIUM_FLOAT: u32 = 0x8DF1;
const HIGH_FLOAT: u32 = 0x8DF2;
const LOW_INT: u32 = 0x8DF3;
const MEDIUM_INT: u32 = 0x8DF4;
const HIGH_INT: u32 = 0x8DF5;
const MAX_TEXTURE_SIZE: u32 = 0x0D33;
const MAX_CUBE_MAP_TEXTURE_SIZE: u32 = 0x851C;
const MAX_RENDERBUFFER_SIZE: u32 = 0x84E8;
const MAX_VERTEX_ATTRIBS_ENUM: u32 = 0x8869;
const MAX_VERTEX_UNIFORM_VECTORS: u32 = 0x8DFB;
const MAX_VARYING_VECTORS: u32 = 0x8DFC;
const MAX_COMBINED_TEXTURE_IMAGE_UNITS: u32 = 0x8B4D;
const MAX_VERTEX_TEXTURE_IMAGE_UNITS: u32 = 0x8B4C;
const MAX_TEXTURE_IMAGE_UNITS: u32 = 0x8872;
const MAX_FRAGMENT_UNIFORM_VECTORS: u32 = 0x8DFD;
const VERSION: u32 = 0x1F02;
const SHADING_LANGUAGE_VERSION: u32 = 0x8B8C;
const VENDOR: u32 = 0x1F00;
const RENDERER: u32 = 0x1F01;
const VIEWPORT: u32 = 0x0BA2;
const SCISSOR_BOX: u32 = 0x0C10;
const MAX_TEX_BYTES_JS: usize = 4 * 1024 * 1024;
const MAX_UNIFORM_ELEMS: usize = 1024;

const GL_CONSTANTS: &[(&str, u32)] = &[
    ("DEPTH_BUFFER_BIT", DEPTH_BUFFER_BIT),
    ("STENCIL_BUFFER_BIT", STENCIL_BUFFER_BIT),
    ("COLOR_BUFFER_BIT", COLOR_BUFFER_BIT),
    ("POINTS", 0x0000),
    ("LINES", 0x0001),
    ("LINE_LOOP", 0x0002),
    ("LINE_STRIP", 0x0003),
    ("TRIANGLES", TRIANGLES),
    ("TRIANGLE_STRIP", 0x0005),
    ("TRIANGLE_FAN", 0x0006),
    ("ZERO", 0),
    ("ONE", 1),
    ("SRC_COLOR", 0x0300),
    ("ONE_MINUS_SRC_COLOR", 0x0301),
    ("SRC_ALPHA", SRC_ALPHA),
    ("ONE_MINUS_SRC_ALPHA", ONE_MINUS_SRC_ALPHA),
    ("DST_ALPHA", 0x0304),
    ("ONE_MINUS_DST_ALPHA", 0x0305),
    ("DST_COLOR", 0x0306),
    ("ONE_MINUS_DST_COLOR", 0x0307),
    ("FUNC_ADD", 0x8006),
    ("FUNC_SUBTRACT", 0x800A),
    ("FUNC_REVERSE_SUBTRACT", 0x800B),
    ("BLEND", BLEND),
    ("CULL_FACE", 0x0B44),
    ("DEPTH_TEST", DEPTH_TEST),
    ("DITHER", 0x0BD0),
    ("POLYGON_OFFSET_FILL", 0x8037),
    ("SCISSOR_TEST", SCISSOR_TEST),
    ("STENCIL_TEST", STENCIL_TEST),
    ("FRONT", 0x0404),
    ("BACK", 0x0405),
    ("FRONT_AND_BACK", 0x0408),
    ("CW", 0x0900),
    ("CCW", 0x0901),
    ("NEVER", 0x0200),
    ("LESS", LESS),
    ("EQUAL", EQUAL),
    ("LEQUAL", LEQUAL),
    ("GREATER", 0x0204),
    ("NOTEQUAL", 0x0205),
    ("GEQUAL", 0x0206),
    ("ALWAYS", 0x0207),
    ("BYTE", 0x1400),
    ("UNSIGNED_BYTE", UNSIGNED_BYTE),
    ("SHORT", 0x1402),
    ("UNSIGNED_SHORT", UNSIGNED_SHORT),
    ("INT", 0x1404),
    ("UNSIGNED_INT", UNSIGNED_INT),
    ("FLOAT", FLOAT),
    ("ALPHA", 0x1906),
    ("RGB", 0x1907),
    ("RGBA", RGBA),
    ("LUMINANCE", 0x1909),
    ("LUMINANCE_ALPHA", 0x190A),
    ("TEXTURE_2D", TEXTURE_2D),
    ("TEXTURE_CUBE_MAP", 0x8513),
    ("TEXTURE_CUBE_MAP_POSITIVE_X", 0x8515),
    ("TEXTURE_CUBE_MAP_NEGATIVE_X", 0x8516),
    ("TEXTURE_CUBE_MAP_POSITIVE_Y", 0x8517),
    ("TEXTURE_CUBE_MAP_NEGATIVE_Y", 0x8518),
    ("TEXTURE_CUBE_MAP_POSITIVE_Z", 0x8519),
    ("TEXTURE_CUBE_MAP_NEGATIVE_Z", 0x851A),
    ("TEXTURE0", 0x84C0),
    ("TEXTURE1", 0x84C1),
    ("TEXTURE2", 0x84C2),
    ("TEXTURE3", 0x84C3),
    ("TEXTURE4", 0x84C4),
    ("TEXTURE5", 0x84C5),
    ("TEXTURE6", 0x84C6),
    ("TEXTURE7", 0x84C7),
    ("TEXTURE8", 0x84C8),
    ("TEXTURE9", 0x84C9),
    ("TEXTURE10", 0x84CA),
    ("TEXTURE11", 0x84CB),
    ("TEXTURE12", 0x84CC),
    ("TEXTURE13", 0x84CD),
    ("TEXTURE14", 0x84CE),
    ("TEXTURE15", 0x84CF),
    ("NEAREST", 0x2600),
    ("LINEAR", 0x2601),
    ("NEAREST_MIPMAP_NEAREST", 0x2700),
    ("LINEAR_MIPMAP_NEAREST", 0x2701),
    ("NEAREST_MIPMAP_LINEAR", 0x2702),
    ("LINEAR_MIPMAP_LINEAR", 0x2703),
    ("TEXTURE_MAG_FILTER", 0x2800),
    ("TEXTURE_MIN_FILTER", 0x2801),
    ("TEXTURE_WRAP_S", 0x2802),
    ("TEXTURE_WRAP_T", 0x2803),
    ("REPEAT", 0x2901),
    ("CLAMP_TO_EDGE", 0x812F),
    ("MIRRORED_REPEAT", 0x8370),
    ("UNPACK_FLIP_Y_WEBGL", 0x9240),
    ("UNPACK_PREMULTIPLY_ALPHA_WEBGL", 0x9241),
    ("UNPACK_ALIGNMENT", 0x0CF5),
    ("UNPACK_COLORSPACE_CONVERSION_WEBGL", 0x9243),
    ("FRAMEBUFFER", FRAMEBUFFER),
    ("RENDERBUFFER", 0x8D41),
    ("COLOR_ATTACHMENT0", COLOR_ATTACHMENT0),
    ("DEPTH_ATTACHMENT", 0x8D00),
    ("STENCIL_ATTACHMENT", 0x8D20),
    ("DEPTH_STENCIL_ATTACHMENT", 0x821A),
    ("DEPTH_COMPONENT16", 0x81A5),
    ("RGBA4", 0x8056),
    ("RGB5_A1", 0x8057),
    ("RGB565", 0x8D62),
    ("FRAMEBUFFER_COMPLETE", FRAMEBUFFER_COMPLETE),
    ("LOW_FLOAT", LOW_FLOAT),
    ("MEDIUM_FLOAT", MEDIUM_FLOAT),
    ("HIGH_FLOAT", HIGH_FLOAT),
    ("LOW_INT", LOW_INT),
    ("MEDIUM_INT", MEDIUM_INT),
    ("HIGH_INT", HIGH_INT),
    ("NO_ERROR", 0),
    ("MAX_TEXTURE_SIZE", MAX_TEXTURE_SIZE),
    ("MAX_CUBE_MAP_TEXTURE_SIZE", MAX_CUBE_MAP_TEXTURE_SIZE),
    ("MAX_RENDERBUFFER_SIZE", MAX_RENDERBUFFER_SIZE),
    ("MAX_VERTEX_ATTRIBS", MAX_VERTEX_ATTRIBS_ENUM),
    ("MAX_VERTEX_UNIFORM_VECTORS", MAX_VERTEX_UNIFORM_VECTORS),
    ("MAX_VARYING_VECTORS", MAX_VARYING_VECTORS),
    (
        "MAX_COMBINED_TEXTURE_IMAGE_UNITS",
        MAX_COMBINED_TEXTURE_IMAGE_UNITS,
    ),
    (
        "MAX_VERTEX_TEXTURE_IMAGE_UNITS",
        MAX_VERTEX_TEXTURE_IMAGE_UNITS,
    ),
    ("MAX_TEXTURE_IMAGE_UNITS", MAX_TEXTURE_IMAGE_UNITS),
    ("MAX_FRAGMENT_UNIFORM_VECTORS", MAX_FRAGMENT_UNIFORM_VECTORS),
    ("VERSION", VERSION),
    ("SHADING_LANGUAGE_VERSION", SHADING_LANGUAGE_VERSION),
    ("VENDOR", VENDOR),
    ("RENDERER", RENDERER),
    ("VIEWPORT", VIEWPORT),
    ("SCISSOR_BOX", SCISSOR_BOX),
    ("ACTIVE_ATTRIBUTES", ACTIVE_ATTRIBUTES),
    ("ACTIVE_UNIFORMS", ACTIVE_UNIFORMS),
    ("STATIC_DRAW", STATIC_DRAW),
    ("DYNAMIC_DRAW", DYNAMIC_DRAW),
    ("STREAM_DRAW", 0x88E0),
    ("ARRAY_BUFFER", ARRAY_BUFFER),
    ("ELEMENT_ARRAY_BUFFER", ELEMENT_ARRAY_BUFFER),
    ("VERTEX_SHADER", VERTEX_SHADER),
    ("FRAGMENT_SHADER", FRAGMENT_SHADER),
    ("COMPILE_STATUS", COMPILE_STATUS),
    ("LINK_STATUS", LINK_STATUS),
    ("DELETE_STATUS", DELETE_STATUS),
    ("VALIDATE_STATUS", VALIDATE_STATUS),
];

const EXT_METHODS: &[(&str, StatelessMethodFn)] = &[
    ("getParameter", gl_get_parameter),
    ("getError", gl_return_zero),
    ("getExtension", gl_return_null),
    ("getSupportedExtensions", gl_get_supported_extensions),
    ("getContextAttributes", gl_get_context_attributes),
    ("isContextLost", gl_return_false),
    ("getShaderPrecisionFormat", gl_get_shader_precision_format),
    ("getShaderInfoLog", gl_return_empty_str),
    ("getProgramInfoLog", gl_return_empty_str),
    ("getActiveAttrib", gl_get_active_attrib),
    ("getActiveUniform", gl_get_active_uniform),
    ("enable", gl_enable),
    ("disable", gl_disable),
    ("depthFunc", gl_depth_func),
    ("depthMask", gl_depth_mask),
    ("clearDepth", gl_clear_depth),
    ("clearStencil", gl_noop),
    ("frontFace", gl_noop),
    ("cullFace", gl_noop),
    ("blendFunc", gl_blend_func),
    ("blendFuncSeparate", gl_blend_func),
    ("blendEquation", gl_noop),
    ("blendEquationSeparate", gl_noop),
    ("colorMask", gl_noop),
    ("polygonOffset", gl_noop),
    ("scissor", gl_scissor),
    ("lineWidth", gl_noop),
    ("pixelStorei", gl_noop),
    ("activeTexture", gl_noop),
    ("finish", gl_noop),
    ("flush", gl_noop),
    ("hint", gl_noop),
    ("getUniformLocation", gl_get_uniform_location),
    ("uniform1i", gl_noop),
    ("uniform1f", gl_uniform1f),
    ("uniform2f", gl_uniform2f),
    ("uniform3f", gl_uniform3f),
    ("uniform4f", gl_uniform4f),
    ("uniform1fv", gl_uniform_fv),
    ("uniform2fv", gl_uniform_fv),
    ("uniform3fv", gl_uniform_fv),
    ("uniform4fv", gl_uniform_fv),
    ("uniform1iv", gl_noop),
    ("uniform2iv", gl_noop),
    ("uniform3iv", gl_noop),
    ("uniform4iv", gl_noop),
    ("uniformMatrix2fv", gl_uniform_matrix_fv),
    ("uniformMatrix3fv", gl_uniform_matrix_fv),
    ("uniformMatrix4fv", gl_uniform_matrix4fv),
    ("disableVertexAttribArray", gl_noop),
    ("deleteBuffer", gl_noop),
    ("deleteShader", gl_noop),
    ("deleteProgram", gl_noop),
    ("validateProgram", gl_noop),
    ("createTexture", gl_create_texture),
    ("bindTexture", gl_bind_texture),
    ("texImage2D", gl_tex_image_2d),
    ("texSubImage2D", gl_noop),
    ("texParameteri", gl_tex_parameteri),
    ("texParameterf", gl_tex_parameterf),
    ("generateMipmap", gl_noop),
    ("deleteTexture", gl_noop),
    ("createFramebuffer", gl_create_framebuffer),
    ("bindFramebuffer", gl_bind_framebuffer),
    ("framebufferTexture2D", gl_framebuffer_texture_2d),
    ("framebufferRenderbuffer", gl_noop),
    ("checkFramebufferStatus", gl_check_framebuffer_status),
    ("deleteFramebuffer", gl_noop),
    ("createRenderbuffer", gl_create_renderbuffer),
    ("bindRenderbuffer", gl_noop),
    ("renderbufferStorage", gl_noop),
    ("deleteRenderbuffer", gl_noop),
];

pub(super) fn attach_gl_constants(vm: &mut Vm, obj: Handle) -> EcmaResult<()> {
    for &(name, val) in GL_CONSTANTS {
        define_readonly_prop(vm, obj, name, js_num(f64::from(val)))?;
    }
    Ok(())
}

pub(super) fn attach_gl_ext_methods(vm: &mut Vm, proto: Handle) -> EcmaResult<()> {
    for &(name, f) in EXT_METHODS {
        define_stateless_method(vm, proto, name, f)?;
    }
    Ok(())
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

fn gl_return_false(_vm: &mut Vm, _this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    Ok(js_bool(false))
}

fn gl_return_empty_str(vm: &mut Vm, _this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    js_str(vm, "")
}

fn gl_get_supported_extensions(
    vm: &mut Vm,
    _this: JsValue,
    _args: &[JsValue],
) -> EcmaResult<JsValue> {
    let arr = alloc_array(vm, Vec::new())?;
    Ok(JsValue::from_handle(arr))
}

fn gl_get_context_attributes(
    vm: &mut Vm,
    _this: JsValue,
    _args: &[JsValue],
) -> EcmaResult<JsValue> {
    let obj = alloc_object(vm)?;
    for (k, v) in [
        ("alpha", true),
        ("depth", true),
        ("stencil", false),
        ("antialias", false),
        ("premultipliedAlpha", true),
        ("preserveDrawingBuffer", false),
    ] {
        set_prop(vm, obj, k, js_bool(v))?;
    }
    Ok(JsValue::from_handle(obj))
}

fn gl_get_shader_precision_format(
    vm: &mut Vm,
    _this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    let prec_type = arg_f64(vm, args, 1).unwrap_or(0.0) as u32;
    let (rmin, rmax, prec) = match prec_type {
        LOW_INT | MEDIUM_INT | HIGH_INT => (31.0, 30.0, 0.0),
        _ => (127.0, 127.0, 23.0),
    };
    let obj = alloc_object(vm)?;
    set_prop(vm, obj, "rangeMin", js_num(rmin))?;
    set_prop(vm, obj, "rangeMax", js_num(rmax))?;
    set_prop(vm, obj, "precision", js_num(prec))?;
    Ok(JsValue::from_handle(obj))
}

fn gl_get_active_attrib(vm: &mut Vm, _this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let obj = alloc_object(vm)?;
    let name = js_str(vm, "a_attr")?;
    set_prop(vm, obj, "name", name)?;
    set_prop(vm, obj, "size", js_num(1.0))?;
    set_prop(vm, obj, "type", js_num(f64::from(FLOAT)))?;
    Ok(JsValue::from_handle(obj))
}

fn gl_get_active_uniform(vm: &mut Vm, _this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let obj = alloc_object(vm)?;
    let name = js_str(vm, "u_uniform")?;
    set_prop(vm, obj, "name", name)?;
    set_prop(vm, obj, "size", js_num(1.0))?;
    set_prop(vm, obj, "type", js_num(f64::from(FLOAT)))?;
    Ok(JsValue::from_handle(obj))
}

fn gl_get_parameter(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let pname = arg_f64(vm, args, 0).unwrap_or(0.0) as u32;
    let num = match pname {
        MAX_TEXTURE_SIZE | MAX_CUBE_MAP_TEXTURE_SIZE | MAX_RENDERBUFFER_SIZE => {
            Some(f64::from(MAX_WEBGL_DIM))
        }
        MAX_VERTEX_ATTRIBS_ENUM
        | MAX_VARYING_VECTORS
        | MAX_COMBINED_TEXTURE_IMAGE_UNITS
        | MAX_VERTEX_TEXTURE_IMAGE_UNITS
        | MAX_TEXTURE_IMAGE_UNITS => Some(16.0),
        MAX_VERTEX_UNIFORM_VECTORS | MAX_FRAGMENT_UNIFORM_VECTORS => Some(256.0),
        _ => None,
    };
    if let Some(n) = num {
        return Ok(js_num(n));
    }
    let text = match pname {
        VERSION => Some("WebGL 1.0 (axp-browser)"),
        SHADING_LANGUAGE_VERSION => Some("WebGL GLSL ES 1.0 (axp-browser)"),
        VENDOR => Some("axp-browser"),
        RENDERER => Some("axp-browser Software WebGL"),
        _ => None,
    };
    if let Some(s) = text {
        return js_str(vm, s);
    }
    if pname == VIEWPORT || pname == SCISSOR_BOX {
        let (w, h) = with_gl_mut(vm, this, |gl| Ok((gl.width() as i32, gl.height() as i32)))?;
        let mut bytes = Vec::with_capacity(16);
        for v in [0i32, 0, w, h] {
            bytes.extend_from_slice(&v.to_le_bytes());
        }
        let arr = alloc_typed_array(vm, TypedArrayKind::Int32, bytes)?;
        return Ok(JsValue::from_handle(arr));
    }
    if let Some(extra) = gl2_get_parameter_extra(vm, pname)? {
        return Ok(extra);
    }
    Ok(js_null())
}

fn gl_enable(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let cap = arg_f64(vm, args, 0).unwrap_or(0.0) as u32;
    with_gl_mut(vm, this, |gl| {
        gl.enable(cap);
        Ok(())
    })?;
    Ok(js_undef())
}

fn gl_disable(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let cap = arg_f64(vm, args, 0).unwrap_or(0.0) as u32;
    with_gl_mut(vm, this, |gl| {
        gl.disable(cap);
        Ok(())
    })?;
    Ok(js_undef())
}

fn gl_depth_func(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let func = arg_f64(vm, args, 0).unwrap_or(0.0) as u32;
    with_gl_mut(vm, this, |gl| {
        gl.depth_func(func);
        Ok(())
    })?;
    Ok(js_undef())
}

fn gl_depth_mask(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let flag = vm.is_truthy(arg(args, 0));
    with_gl_mut(vm, this, |gl| {
        gl.depth_mask(flag);
        Ok(())
    })?;
    Ok(js_undef())
}

fn gl_clear_depth(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let d = arg_f64(vm, args, 0).unwrap_or(1.0) as f32;
    with_gl_mut(vm, this, |gl| {
        gl.clear_depth(d);
        Ok(())
    })?;
    Ok(js_undef())
}

fn gl_blend_func(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let sfactor = arg_f64(vm, args, 0).unwrap_or(0.0) as u32;
    let dfactor = arg_f64(vm, args, 1).unwrap_or(0.0) as u32;
    with_gl_mut(vm, this, |gl| {
        gl.blend_func(sfactor, dfactor);
        Ok(())
    })?;
    Ok(js_undef())
}

fn gl_scissor(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let x = arg_f64(vm, args, 0).unwrap_or(0.0) as i32;
    let y = arg_f64(vm, args, 1).unwrap_or(0.0) as i32;
    let w = arg_f64(vm, args, 2).unwrap_or(0.0) as i32;
    let h = arg_f64(vm, args, 3).unwrap_or(0.0) as i32;
    with_gl_mut(vm, this, |gl| {
        gl.scissor(x, y, w, h);
        Ok(())
    })?;
    Ok(js_undef())
}

fn gl_get_uniform_location(vm: &mut Vm, _this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let _program = require_id(vm, arg(args, 0), "WebGLProgram")?;
    let name = read_str_arg(vm, args, 1, "name")?;
    let hash = name.bytes().fold(0u32, |acc, b| {
        acc.wrapping_mul(31).wrapping_add(u32::from(b))
    });
    wrap_id(vm, hash & 0x7FFF)
}

fn uniform_loc(vm: &Vm, val: JsValue) -> i32 {
    read_opt_id(vm, val).map_or(-1, |id| id as i32)
}

fn read_f32_array(vm: &mut Vm, val: JsValue, max_len: usize) -> EcmaResult<Vec<f32>> {
    let Some(obj) = val.as_handle() else {
        return Ok(Vec::new());
    };
    read_f32_slice(vm, obj, max_len)
}

fn gl_uniform1f(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let loc = uniform_loc(vm, arg(args, 0));
    let v0 = arg_f64(vm, args, 1).unwrap_or(0.0) as f32;
    with_gl_mut(vm, this, |gl| {
        gl.uniform1f(loc, v0);
        Ok(())
    })?;
    Ok(js_undef())
}

fn gl_uniform2f(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let loc = uniform_loc(vm, arg(args, 0));
    let v0 = arg_f64(vm, args, 1).unwrap_or(0.0) as f32;
    let v1 = arg_f64(vm, args, 2).unwrap_or(0.0) as f32;
    with_gl_mut(vm, this, |gl| {
        gl.uniform2f(loc, v0, v1);
        Ok(())
    })?;
    Ok(js_undef())
}

fn gl_uniform3f(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let loc = uniform_loc(vm, arg(args, 0));
    let v0 = arg_f64(vm, args, 1).unwrap_or(0.0) as f32;
    let v1 = arg_f64(vm, args, 2).unwrap_or(0.0) as f32;
    let v2 = arg_f64(vm, args, 3).unwrap_or(0.0) as f32;
    with_gl_mut(vm, this, |gl| {
        gl.uniform4f(loc, v0, v1, v2, 1.0);
        Ok(())
    })?;
    Ok(js_undef())
}

fn gl_uniform4f(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let loc = uniform_loc(vm, arg(args, 0));
    let v0 = arg_f64(vm, args, 1).unwrap_or(0.0) as f32;
    let v1 = arg_f64(vm, args, 2).unwrap_or(0.0) as f32;
    let v2 = arg_f64(vm, args, 3).unwrap_or(0.0) as f32;
    let v3 = arg_f64(vm, args, 4).unwrap_or(0.0) as f32;
    with_gl_mut(vm, this, |gl| {
        gl.uniform4f(loc, v0, v1, v2, v3);
        Ok(())
    })?;
    Ok(js_undef())
}

fn gl_uniform_fv(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let loc = uniform_loc(vm, arg(args, 0));
    let vals = read_f32_array(vm, arg(args, 1), MAX_UNIFORM_ELEMS)?;
    if let Some(&v0) = vals.first() {
        with_gl_mut(vm, this, |gl| {
            gl.uniform1f(loc, v0);
            Ok(())
        })?;
    }
    Ok(js_undef())
}

fn gl_uniform_matrix_fv(vm: &mut Vm, _this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let _vals = read_f32_array(vm, arg(args, 2), 16)?;
    Ok(js_undef())
}

fn gl_uniform_matrix4fv(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let loc = uniform_loc(vm, arg(args, 0));
    let transpose = vm.is_truthy(arg(args, 1));
    let vals = read_f32_array(vm, arg(args, 2), 16)?;
    let mut mat = [0.0f32; 16];
    let n = vals.len().min(16);
    mat[..n].copy_from_slice(&vals[..n]);
    with_gl_mut(vm, this, |gl| {
        gl.uniform_matrix4fv(loc, transpose, mat);
        Ok(())
    })?;
    Ok(js_undef())
}

fn gl_create_texture(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let id = with_gl_mut(vm, this, |gl| {
        gl.create_texture().map_err(|e| range_error(&e.to_string()))
    })?;
    wrap_id(vm, id)
}

fn gl_bind_texture(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let target = arg_f64(vm, args, 0).unwrap_or(0.0) as u32;
    let tex = read_opt_id(vm, arg(args, 1));
    with_gl_mut(vm, this, |gl| {
        gl.bind_texture(target, tex);
        Ok(())
    })?;
    Ok(js_undef())
}

fn gl_tex_image_2d(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    if args.len() < 9 {
        return Ok(js_undef());
    }
    let target = arg_f64(vm, args, 0).unwrap_or(0.0) as u32;
    let level = arg_f64(vm, args, 1).unwrap_or(0.0) as i32;
    let internal_format = arg_f64(vm, args, 2).unwrap_or(0.0) as u32;
    let width = arg_f64(vm, args, 3).unwrap_or(0.0).max(0.0) as u32;
    let height = arg_f64(vm, args, 4).unwrap_or(0.0).max(0.0) as u32;
    let format = arg_f64(vm, args, 6).unwrap_or(0.0) as u32;
    let pixel_type = arg_f64(vm, args, 7).unwrap_or(0.0) as u32;
    let expected = (width as usize)
        .saturating_mul(height as usize)
        .saturating_mul(4);
    if expected > MAX_TEX_BYTES_JS {
        return Ok(js_undef());
    }
    let data = if let Some(h) = arg(args, 8).as_handle() {
        read_u8_slice(vm, h, expected)?
    } else {
        vec![0u8; expected]
    };
    with_gl_mut(vm, this, |gl| {
        gl.tex_image_2d(
            target,
            level,
            internal_format,
            width,
            height,
            format,
            pixel_type,
            data,
        )
        .map_err(|e| type_error(&e.to_string()))
    })?;
    Ok(js_undef())
}

fn gl_tex_parameteri(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let target = arg_f64(vm, args, 0).unwrap_or(0.0) as u32;
    let pname = arg_f64(vm, args, 1).unwrap_or(0.0) as u32;
    let param = arg_f64(vm, args, 2).unwrap_or(0.0) as i32;
    with_gl_mut(vm, this, |gl| {
        gl.tex_parameteri(target, pname, param);
        Ok(())
    })?;
    Ok(js_undef())
}

fn gl_tex_parameterf(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    gl_tex_parameteri(vm, this, args)
}

fn gl_create_framebuffer(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let id = with_gl_mut(vm, this, |gl| {
        gl.create_framebuffer()
            .map_err(|e| range_error(&e.to_string()))
    })?;
    wrap_id(vm, id)
}

fn gl_bind_framebuffer(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let target = arg_f64(vm, args, 0).unwrap_or(0.0) as u32;
    let fbo = read_opt_id(vm, arg(args, 1));
    with_gl_mut(vm, this, |gl| {
        gl.bind_framebuffer(target, fbo);
        Ok(())
    })?;
    Ok(js_undef())
}

fn gl_framebuffer_texture_2d(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let target = arg_f64(vm, args, 0).unwrap_or(0.0) as u32;
    let attachment = arg_f64(vm, args, 1).unwrap_or(0.0) as u32;
    let textarget = arg_f64(vm, args, 2).unwrap_or(0.0) as u32;
    let tex = read_opt_id(vm, arg(args, 3));
    let level = arg_f64(vm, args, 4).unwrap_or(0.0) as i32;
    with_gl_mut(vm, this, |gl| {
        gl.framebuffer_texture_2d(target, attachment, textarget, tex, level);
        Ok(())
    })?;
    Ok(js_undef())
}

fn gl_check_framebuffer_status(
    _vm: &mut Vm,
    _this: JsValue,
    _args: &[JsValue],
) -> EcmaResult<JsValue> {
    Ok(js_num(f64::from(FRAMEBUFFER_COMPLETE)))
}

fn gl_create_renderbuffer(vm: &mut Vm, _this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    wrap_id(vm, 1)
}
