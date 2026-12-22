//! Lazy `<canvas>.getContext('webgl2')` / `('webgl')` / `('experimental-webgl')` JS bindings
//! backed by [`WebGl2Context`] for `ecmar`.

use std::any::Any;
use std::collections::HashMap;

use ecmar::heap::{HeapObject, JsTypedArray, TypedArrayKind};
use ecmar::{EcmaResult, Handle, HostData, JsValue, Vm};

use crate::canvas2d::MAX_TOTAL_CANVAS_BYTES;
use crate::js::ecmar_rt::{
    StatelessMethodFn, arg, arg_f64, define_readonly_prop, define_stateless_method, get_prop,
    get_this_data, get_vm_data, get_vm_data_mut, install_host_data_object, js_bool, js_null,
    js_num, js_undef, range_error, set_prop, set_vm_data, type_error,
};
use crate::webgl2::{
    COMPILE_STATUS, LINK_STATUS, MAX_BUFFER_FLOATS, MAX_VERTICES, TRIANGLES, UNSIGNED_INT,
    UNSIGNED_SHORT, WebGl2Context,
};

use super::helpers::{alloc_typed_array, read_str_arg};
use super::webgl2_ext::{
    ACTIVE_ATTRIBUTES, ACTIVE_UNIFORMS, DELETE_STATUS, VALIDATE_STATUS, attach_gl_constants,
    attach_gl_ext_methods,
};
use super::webgl2_v2::{attach_gl2_constants, attach_gl2_methods};

const MAX_WEBGL_SURFACES: usize = 16;
const WEBGL_PROTO_CACHE_GLOBAL: &str = "__axp_webgl_proto_cache__";

struct WebGlProtoCacheRoot(Handle);

#[derive(Default)]
struct WebGlProtoCache {
    gl1_ctor: Option<Handle>,
    gl2_ctor: Option<Handle>,
    proto: Option<Handle>,
    contexts: HashMap<(Option<u32>, u32, u32), Handle>,
}

impl HostData for WebGlProtoCache {
    fn as_any(&self) -> &dyn Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }

    fn trace(&self, visitor: &mut dyn FnMut(JsValue)) {
        for h in [self.gl1_ctor, self.gl2_ctor, self.proto]
            .into_iter()
            .flatten()
        {
            visitor(JsValue::from_handle(h));
        }
        for &ctx in self.contexts.values() {
            visitor(JsValue::from_handle(ctx));
        }
    }
}

#[derive(Default)]
struct WebGl2Store {
    surfaces: HashMap<(Option<u32>, u32, u32), WebGl2Context>,
}

#[derive(Clone)]
struct WebGl2CtxHandle {
    doc_id: Option<u32>,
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

const CORE_METHODS: &[(&str, StatelessMethodFn)] = &[
    ("clearColor", gl_clear_color),
    ("clear", gl_clear),
    ("viewport", gl_viewport),
    ("createBuffer", gl_create_buffer),
    ("bindBuffer", gl_bind_buffer),
    ("bufferData", gl_buffer_data),
    ("createShader", gl_create_shader),
    ("shaderSource", gl_shader_source),
    ("compileShader", gl_compile_shader),
    ("getShaderParameter", gl_get_shader_parameter),
    ("createProgram", gl_create_program),
    ("attachShader", gl_attach_shader),
    ("linkProgram", gl_link_program),
    ("getProgramParameter", gl_get_program_parameter),
    ("useProgram", gl_use_program),
    ("getAttribLocation", gl_get_attrib_location),
    ("enableVertexAttribArray", gl_enable_vertex_attrib_array),
    ("vertexAttribPointer", gl_vertex_attrib_pointer),
    ("drawArrays", gl_draw_arrays),
    ("drawElements", gl_draw_elements),
    ("readPixels", gl_read_pixels),
];

pub(super) fn install_webgl2_store(vm: &mut Vm) {
    set_vm_data(vm, WebGl2Store::default());
    let _ = ensure_webgl_globals(vm);
}

pub(super) fn has_webgl2_context(vm: &Vm, doc_id: Option<u32>, slot: u32, generation: u32) -> bool {
    get_vm_data::<WebGl2Store>(vm)
        .is_some_and(|s| s.surfaces.contains_key(&(doc_id, slot, generation)))
}

/// Evict cached WebGL contexts and pixel surfaces belonging to child iframe `doc_id`.
pub(super) fn evict_doc_webgl2_contexts(vm: &mut Vm, doc_id: u32) {
    if let Some(root) = get_vm_data::<WebGlProtoCacheRoot>(vm).map(|r| r.0)
        && let Some(cache) = vm.host_data_mut::<WebGlProtoCache>(root)
    {
        cache.contexts.retain(|&(d, _, _), _| d != Some(doc_id));
    }
    if let Some(store) = get_vm_data_mut::<WebGl2Store>(vm) {
        store.surfaces.retain(|&(d, _, _), _| d != Some(doc_id));
    }
}

/// Snapshot all allocated WebGL2 RGBA8 buffers keyed by DOM slot index.
pub(super) fn snapshot_webgl2_frames(vm: &Vm) -> HashMap<u32, (u32, u32, Vec<u8>)> {
    let Some(store) = get_vm_data::<WebGl2Store>(vm) else {
        return HashMap::new();
    };
    let mut frames = HashMap::new();
    for (&(doc_id, slot, _gen), gl) in &store.surfaces {
        if doc_id.is_none()
            && let Some(frame) = gl.snapshot_rgba()
        {
            frames.insert(slot, frame);
        }
    }
    frames
}

pub(super) fn get_webgl2_context(
    vm: &mut Vm,
    canvas_val: JsValue,
    key: (Option<u32>, u32, u32),
    width: u32,
    height: u32,
) -> EcmaResult<JsValue> {
    let (doc_id, slot, generation) = key;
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
    let holder = ensure_webgl_globals(vm)?;
    if let Some(cached) = vm
        .host_data::<WebGlProtoCache>(holder)
        .and_then(|c| c.contexts.get(&key).copied())
    {
        return Ok(JsValue::from_handle(cached));
    }
    let proto = vm
        .host_data::<WebGlProtoCache>(holder)
        .and_then(|c| c.proto);
    let obj = install_host_data_object(
        vm,
        proto,
        WebGl2CtxHandle {
            doc_id,
            slot,
            generation,
        },
    )?;
    define_readonly_prop(vm, obj, "canvas", canvas_val)?;
    define_readonly_prop(vm, obj, "drawingBufferWidth", js_num(f64::from(width)))?;
    define_readonly_prop(vm, obj, "drawingBufferHeight", js_num(f64::from(height)))?;
    if let Some(cache) = vm.host_data_mut::<WebGlProtoCache>(holder) {
        cache.contexts.insert(key, obj);
    }
    Ok(JsValue::from_handle(obj))
}

fn webgl_illegal_ctor(_vm: &mut Vm, _this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    Err(type_error("Illegal constructor"))
}

fn ensure_webgl_globals(vm: &mut Vm) -> EcmaResult<Handle> {
    if let Some(root) = get_vm_data::<WebGlProtoCacheRoot>(vm) {
        let holder = root.0;
        if let Some(cache) = vm.host_data::<WebGlProtoCache>(holder)
            && let (Some(gl1), Some(gl2)) = (cache.gl1_ctor, cache.gl2_ctor)
        {
            expose_webgl_ctors(vm, gl1, gl2)?;
            return Ok(holder);
        }
    }
    let (gl1_ctor, gl1_proto) = vm.create_constructor(Box::new(webgl_illegal_ctor))?;
    let (gl2_ctor, gl2_proto) = vm.create_constructor(Box::new(webgl_illegal_ctor))?;
    attach_gl_constants(vm, gl1_proto)?;
    attach_gl_constants(vm, gl1_ctor)?;
    attach_gl_constants(vm, gl2_ctor)?;
    attach_gl2_constants(vm, gl1_proto)?;
    attach_gl2_constants(vm, gl1_ctor)?;
    attach_gl2_constants(vm, gl2_ctor)?;
    for &(name, f) in CORE_METHODS {
        define_stateless_method(vm, gl1_proto, name, f)?;
    }
    attach_gl_ext_methods(vm, gl1_proto)?;
    attach_gl2_methods(vm, gl1_proto)?;
    if let Some(ecmar::HeapObject::Object(obj)) = vm.heap.get_mut(gl2_proto) {
        obj.proto = Some(gl1_proto);
    }
    let cache = WebGlProtoCache {
        gl1_ctor: Some(gl1_ctor),
        gl2_ctor: Some(gl2_ctor),
        proto: Some(gl2_proto),
        contexts: HashMap::new(),
    };
    let holder = install_host_data_object(vm, None, cache)?;
    vm.set_global(WEBGL_PROTO_CACHE_GLOBAL, JsValue::from_handle(holder));
    set_vm_data(vm, WebGlProtoCacheRoot(holder));
    expose_webgl_ctors(vm, gl1_ctor, gl2_ctor)?;
    Ok(holder)
}

fn expose_webgl_ctors(vm: &mut Vm, gl1_ctor: Handle, gl2_ctor: Handle) -> EcmaResult<()> {
    let gl1_val = JsValue::from_handle(gl1_ctor);
    let gl2_val = JsValue::from_handle(gl2_ctor);
    vm.set_global("WebGLRenderingContext", gl1_val);
    vm.set_global("WebGL2RenderingContext", gl2_val);
    for global_name in ["window", "globalThis"] {
        if let Some(target) = vm.get_global(global_name).and_then(|v| v.as_handle()) {
            set_prop(vm, target, "WebGLRenderingContext", gl1_val)?;
            set_prop(vm, target, "WebGL2RenderingContext", gl2_val)?;
        }
    }
    Ok(())
}

pub(super) fn with_gl_mut<R>(
    vm: &mut Vm,
    this: JsValue,
    f: impl FnOnce(&mut WebGl2Context) -> EcmaResult<R>,
) -> EcmaResult<R> {
    let handle = get_this_data::<WebGl2CtxHandle>(vm, this)
        .ok_or_else(|| type_error("invalid WebGL2RenderingContext"))?;
    let key = (handle.doc_id, handle.slot, handle.generation);
    let store = get_vm_data_mut::<WebGl2Store>(vm)
        .ok_or_else(|| type_error("WebGL2 store not initialized"))?;
    let gl = store
        .surfaces
        .get_mut(&key)
        .ok_or_else(|| type_error("WebGL2 surface not found"))?;
    f(gl)
}

pub(super) fn wrap_id(vm: &mut Vm, id: u32) -> EcmaResult<JsValue> {
    let obj = install_host_data_object(vm, vm.object_proto(), WebGl2ObjectId { id })?;
    Ok(JsValue::from_handle(obj))
}

pub(super) fn read_opt_id(vm: &Vm, val: JsValue) -> Option<u32> {
    if val.is_nullish() {
        return None;
    }
    val.as_handle()
        .and_then(|h| vm.host_data::<WebGl2ObjectId>(h).map(|d| d.id))
}

pub(super) fn require_id(vm: &Vm, val: JsValue, label: &str) -> EcmaResult<u32> {
    read_opt_id(vm, val).ok_or_else(|| type_error(&format!("expected {label}")))
}

fn typed_array_info(vm: &Vm, handle: Handle) -> Option<JsTypedArray> {
    match vm.heap.get(handle) {
        Some(HeapObject::TypedArray(ta)) => Some(*ta),
        _ => None,
    }
}

fn typed_array_byte_range(ta: JsTypedArray, count: usize) -> Option<(usize, usize)> {
    let byte_len = count.checked_mul(ta.kind.byte_width())?;
    let end = ta.byte_offset.checked_add(byte_len)?;
    Some((ta.byte_offset, end))
}

fn f16_bits_to_f32(bits: u16) -> f32 {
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

fn decode_typed_array_f32(kind: TypedArrayKind, slice: &[u8], out: &mut Vec<f32>) {
    use TypedArrayKind as K;
    match kind {
        K::Float32 => out.extend(
            slice
                .as_chunks::<4>()
                .0
                .iter()
                .map(|&c| f32::from_le_bytes(c)),
        ),
        K::Float64 => out.extend(
            slice
                .as_chunks::<8>()
                .0
                .iter()
                .map(|&c| f64::from_le_bytes(c) as f32),
        ),
        K::Float16 => out.extend(
            slice
                .as_chunks::<2>()
                .0
                .iter()
                .map(|&c| f16_bits_to_f32(u16::from_le_bytes(c))),
        ),
        K::Int8 => out.extend(slice.iter().map(|&b| f32::from(b as i8))),
        K::Uint8 | K::Uint8Clamped => out.extend(slice.iter().map(|&b| f32::from(b))),
        K::Int16 => out.extend(
            slice
                .as_chunks::<2>()
                .0
                .iter()
                .map(|&c| f32::from(i16::from_le_bytes(c))),
        ),
        K::Uint16 => out.extend(
            slice
                .as_chunks::<2>()
                .0
                .iter()
                .map(|&c| f32::from(u16::from_le_bytes(c))),
        ),
        K::Int32 => out.extend(
            slice
                .as_chunks::<4>()
                .0
                .iter()
                .map(|&c| i32::from_le_bytes(c) as f32),
        ),
        K::Uint32 => out.extend(
            slice
                .as_chunks::<4>()
                .0
                .iter()
                .map(|&c| u32::from_le_bytes(c) as f32),
        ),
        K::BigInt64 => out.extend(
            slice
                .as_chunks::<8>()
                .0
                .iter()
                .map(|&c| i64::from_le_bytes(c) as f32),
        ),
        K::BigUint64 => out.extend(
            slice
                .as_chunks::<8>()
                .0
                .iter()
                .map(|&c| u64::from_le_bytes(c) as f32),
        ),
    }
}

fn object_length_fast(vm: &mut Vm, obj: Handle) -> EcmaResult<usize> {
    if let Some(ta) = typed_array_info(vm, obj) {
        return Ok(ta.length);
    }
    if let Some(HeapObject::Array(elems)) = vm.heap.get(obj) {
        return Ok(elems.len());
    }
    let len_val = get_prop(vm, obj, "length")?;
    Ok(vm.to_number(len_val).max(0.0) as usize)
}

pub(super) fn read_f32_slice(vm: &mut Vm, obj: Handle, max_len: usize) -> EcmaResult<Vec<f32>> {
    if let Some(ta) = typed_array_info(vm, obj) {
        let count = ta.length.min(max_len);
        let mut out = Vec::with_capacity(count);
        if let Some((start, end)) = typed_array_byte_range(ta, count)
            && let Some(bytes) = vm.heap.buffer_bytes_synced(ta.buffer)
            && let Some(slice) = bytes.get(start..end)
        {
            decode_typed_array_f32(ta.kind, slice, &mut out);
        }
        return Ok(out);
    }
    if let Some(HeapObject::Array(elems)) = vm.heap.get(obj) {
        let out = elems
            .iter()
            .take(max_len)
            .map(|&v| v.as_number().unwrap_or_else(|| vm.to_number(v)) as f32)
            .collect();
        return Ok(out);
    }
    let len_val = get_prop(vm, obj, "length")?;
    let len = (vm.to_number(len_val).max(0.0) as usize).min(max_len);
    let mut out = Vec::with_capacity(len);
    for i in 0..len {
        let v = get_prop(vm, obj, &i.to_string())?;
        out.push(vm.to_number(v) as f32);
    }
    Ok(out)
}

pub(super) fn read_u8_slice(vm: &mut Vm, obj: Handle, expected: usize) -> EcmaResult<Vec<u8>> {
    if let Some(ta) = typed_array_info(vm, obj) {
        let count = ta.length.min(expected);
        let mut bytes = Vec::with_capacity(expected);
        if let Some((start, end)) = typed_array_byte_range(ta, count)
            && let Some(raw) = vm.heap.buffer_bytes_synced(ta.buffer)
            && let Some(slice) = raw.get(start..end)
        {
            if matches!(
                ta.kind,
                TypedArrayKind::Uint8 | TypedArrayKind::Uint8Clamped
            ) {
                bytes.extend_from_slice(slice);
            } else {
                let mut tmp = Vec::with_capacity(count);
                decode_typed_array_f32(ta.kind, slice, &mut tmp);
                bytes.extend(tmp.into_iter().map(|v| v.clamp(0.0, 255.0) as u8));
            }
        }
        bytes.resize(expected, 0);
        return Ok(bytes);
    }
    if let Some(HeapObject::Array(elems)) = vm.heap.get(obj) {
        let mut bytes = Vec::with_capacity(expected);
        for &v in elems.iter().take(expected) {
            let n = v.as_number().unwrap_or_else(|| vm.to_number(v));
            bytes.push(n.clamp(0.0, 255.0) as u8);
        }
        bytes.resize(expected, 0);
        return Ok(bytes);
    }
    let len_val = get_prop(vm, obj, "length")?;
    let len = (vm.to_number(len_val).max(0.0) as usize).min(expected);
    let mut bytes = Vec::with_capacity(expected);
    for i in 0..len {
        let v = get_prop(vm, obj, &i.to_string())?;
        bytes.push(vm.to_number(v).clamp(0.0, 255.0) as u8);
    }
    bytes.resize(expected, 0);
    Ok(bytes)
}

fn write_u8_slice(vm: &mut Vm, dst: Handle, bytes: &[u8]) -> EcmaResult<()> {
    if let Some(ta) = typed_array_info(vm, dst) {
        let write_len = ta.length.min(bytes.len());
        if matches!(
            ta.kind,
            TypedArrayKind::Uint8 | TypedArrayKind::Uint8Clamped
        ) {
            if let Some((start, end)) = typed_array_byte_range(ta, write_len)
                && let Some(raw) = vm.heap.buffer_bytes_mut(ta.buffer)
                && let Some(dst_slice) = raw.get_mut(start..end)
                && let Some(src_slice) = bytes.get(..write_len)
            {
                dst_slice.copy_from_slice(src_slice);
            }
            return Ok(());
        }
        for (i, &b) in bytes.iter().take(write_len).enumerate() {
            set_prop(vm, dst, &i.to_string(), js_num(f64::from(b)))?;
        }
        return Ok(());
    }
    if let Some(HeapObject::Array(elems)) = vm.heap.get_mut(dst) {
        let write_len = elems.len().min(bytes.len());
        for (slot, &b) in elems.iter_mut().zip(bytes.iter()).take(write_len) {
            *slot = js_num(f64::from(b));
        }
        return Ok(());
    }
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
    Ok(())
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
    let data_arg = arg(args, 1);
    let floats = if let Some(byte_size) = data_arg.as_number() {
        let count = ((byte_size.max(0.0) as usize).div_ceil(4)).min(MAX_BUFFER_FLOATS);
        vec![0.0f32; count]
    } else if let Some(data_obj) = data_arg.as_handle() {
        let len = object_length_fast(vm, data_obj)?;
        if len > MAX_BUFFER_FLOATS {
            return Err(range_error(&format!(
                "bufferData length {len} exceeds maximum ({MAX_BUFFER_FLOATS})"
            )));
        }
        read_f32_slice(vm, data_obj, MAX_BUFFER_FLOATS)?
    } else {
        return Err(type_error(
            "bufferData expects array-like data or byte size",
        ));
    };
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
    if pname == DELETE_STATUS {
        return Ok(js_bool(false));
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
    match pname {
        LINK_STATUS => {
            let ok = with_gl_mut(vm, this, |gl| Ok(gl.get_program_linked(program)))?;
            Ok(js_bool(ok))
        }
        VALIDATE_STATUS => Ok(js_bool(true)),
        DELETE_STATUS => Ok(js_bool(false)),
        ACTIVE_ATTRIBUTES | ACTIVE_UNIFORMS => Ok(js_num(0.0)),
        _ => Ok(js_null()),
    }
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
    let first = arg_f64(vm, args, 1).unwrap_or(0.0).max(0.0) as usize;
    let count = arg_f64(vm, args, 2).unwrap_or(0.0).max(0.0) as usize;
    if count > MAX_VERTICES {
        return Err(range_error(&format!(
            "drawArrays count {count} exceeds maximum ({MAX_VERTICES})"
        )));
    }
    if mode == TRIANGLES {
        with_gl_mut(vm, this, |gl| {
            gl.draw_arrays(mode, first, count)
                .map_err(|e| type_error(&e.to_string()))
        })?;
    }
    Ok(js_undef())
}

fn gl_draw_elements(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let mode = arg_f64(vm, args, 0).unwrap_or(0.0) as u32;
    let count = arg_f64(vm, args, 1).unwrap_or(0.0).max(0.0) as usize;
    let index_type = arg_f64(vm, args, 2).unwrap_or(0.0) as u32;
    let offset = arg_f64(vm, args, 3).unwrap_or(0.0).max(0.0) as usize;
    if count > MAX_VERTICES {
        return Err(range_error(&format!(
            "drawElements count {count} exceeds maximum ({MAX_VERTICES})"
        )));
    }
    let supported_index = index_type == UNSIGNED_SHORT || index_type == UNSIGNED_INT;
    if mode == TRIANGLES && supported_index {
        with_gl_mut(vm, this, |gl| {
            gl.draw_elements(mode, count, index_type, offset)
                .map_err(|e| type_error(&e.to_string()))
        })?;
    }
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
        write_u8_slice(vm, dst, &bytes)?;
        return Ok(js_undef());
    }
    let arr = alloc_typed_array(vm, TypedArrayKind::Uint8, bytes)?;
    Ok(JsValue::from_handle(arr))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::js::ecmar_rt::alloc_object;
    use ecmar::Realm;

    fn setup_webgl_realm() -> EcmaResult<Realm> {
        let mut realm = Realm::new()?;
        let window = realm
            .vm()
            .get_global("globalThis")
            .and_then(|v| v.as_handle())
            .map_or_else(|| alloc_object(realm.vm_mut()), Ok)?;
        realm
            .vm_mut()
            .set_global("window", JsValue::from_handle(window));
        install_webgl2_store(realm.vm_mut());
        Ok(realm)
    }

    #[test]
    fn exposes_webgl_constructors_and_instanceof() -> EcmaResult<()> {
        let mut realm = setup_webgl_realm()?;
        let canvas = JsValue::from_handle(alloc_object(realm.vm_mut())?);
        let gl = get_webgl2_context(realm.vm_mut(), canvas, (None, 1, 1), 64, 32)?;
        realm.vm_mut().set_global("__gl", gl);
        let ok = realm.eval(
            "typeof window.WebGLRenderingContext === 'function' \
             && typeof window.WebGL2RenderingContext === 'function' \
             && __gl instanceof WebGLRenderingContext \
             && __gl instanceof WebGL2RenderingContext \
             && __gl.drawingBufferWidth === 64 \
             && __gl.drawingBufferHeight === 32 \
             && __gl.canvas !== undefined \
             && WebGLRenderingContext.TRIANGLES === 4 \
             && WebGL2RenderingContext.FRAMEBUFFER_COMPLETE === 0x8CD5",
        )?;
        assert!(realm.vm().is_truthy(ok));
        Ok(())
    }

    #[test]
    fn supports_queries_uniforms_textures_fbos_and_draw_elements() {
        let html = r#"<!doctype html><html><body><canvas id="c" width="16" height="16"></canvas><div id="out"></div><script>
            var gl = document.getElementById('c').getContext('experimental-webgl');
            var ok = gl instanceof WebGLRenderingContext
                && gl.getParameter(gl.MAX_TEXTURE_SIZE) >= 2048
                && gl.getError() === gl.NO_ERROR
                && gl.getExtension('WEBGL_debug_renderer_info') === null
                && gl.getSupportedExtensions().length === 0
                && gl.isContextLost() === false
                && gl.getContextAttributes().alpha === true
                && gl.getShaderPrecisionFormat(gl.FRAGMENT_SHADER, gl.HIGH_FLOAT).precision === 23
                && gl.getShaderPrecisionFormat(gl.FRAGMENT_SHADER, gl.HIGH_INT).precision === 0
                && gl.getShaderInfoLog(null) === '' && gl.getProgramInfoLog(null) === '';
            var vs = gl.createShader(gl.VERTEX_SHADER);
            gl.shaderSource(vs, 'void main() {}');
            gl.compileShader(vs);
            var fs = gl.createShader(gl.FRAGMENT_SHADER);
            gl.shaderSource(fs, 'void main() { fragColor = vec4(1.0, 0.0, 0.0, 1.0); }');
            gl.compileShader(fs);
            var prog = gl.createProgram();
            gl.attachShader(prog, vs); gl.attachShader(prog, fs); gl.linkProgram(prog); gl.useProgram(prog);
            var loc = gl.getUniformLocation(prog, 'uMVP');
            gl.uniformMatrix4fv(loc, false, [1,0,0,0, 0,1,0,0, 0,0,1,0, 0,0,0,1]);
            gl.uniform1f(loc, 1.0); gl.uniform2f(loc, 1, 2); gl.uniform3f(loc, 1, 2, 3); gl.uniform4f(loc, 1, 2, 3, 4);
            var tex = gl.createTexture();
            gl.bindTexture(gl.TEXTURE_2D, tex);
            gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_MIN_FILTER, gl.LINEAR);
            gl.texImage2D(gl.TEXTURE_2D, 0, gl.RGBA, 1, 1, 0, gl.RGBA, gl.UNSIGNED_BYTE, [255,0,0,255]);
            var fbo = gl.createFramebuffer();
            gl.bindFramebuffer(gl.FRAMEBUFFER, fbo);
            gl.framebufferTexture2D(gl.FRAMEBUFFER, gl.COLOR_ATTACHMENT0, gl.TEXTURE_2D, tex, 0);
            ok = ok && !!loc && gl.checkFramebufferStatus(gl.FRAMEBUFFER) === gl.FRAMEBUFFER_COMPLETE;
            var rbo = gl.createRenderbuffer();
            gl.bindRenderbuffer(gl.RENDERBUFFER, rbo);
            gl.renderbufferStorage(gl.RENDERBUFFER, gl.DEPTH_COMPONENT16, 16, 16);
            var vbo = gl.createBuffer();
            gl.bindBuffer(gl.ARRAY_BUFFER, vbo);
            gl.bufferData(gl.ARRAY_BUFFER, [-1,-1, 1,-1, 0,1], gl.STATIC_DRAW);
            var ebo = gl.createBuffer();
            gl.bindBuffer(gl.ELEMENT_ARRAY_BUFFER, ebo);
            gl.bufferData(gl.ELEMENT_ARRAY_BUFFER, [0, 1, 2], gl.STATIC_DRAW);
            gl.drawElements(gl.TRIANGLES, 3, gl.UNSIGNED_SHORT, 0);
            gl.enable(gl.DEPTH_TEST); gl.depthFunc(gl.LEQUAL); gl.disable(gl.BLEND);
            gl.finish(); gl.flush();
            document.getElementById('out').textContent = String(ok);
        </script></body></html>"#;
        let mut dom = crate::dom::parse_html_chunked(html);
        crate::js::execute_document_scripts(&mut dom, crate::js::JsLimits::default())
            .expect("WebGL script should succeed");
        assert!(dom.text_content(dom.document_slot()).contains("true"));
    }

    #[test]
    fn supports_threejs_webgl_renderer_init_and_webgl2_surface() {
        let html = r#"<!doctype html><html><body><canvas id="c" width="32" height="32"></canvas><div id="out"></div><script>
            var gl = document.getElementById('c').getContext('webgl2');
            var ok = gl instanceof WebGL2RenderingContext
                && gl instanceof WebGLRenderingContext
                && gl.getParameter(gl.MAX_VIEWPORT_DIMS).length === 2
                && gl.getParameter(gl.MAX_VIEWPORT_DIMS)[0] >= 2048
                && gl.getParameter(gl.MAX_SAMPLES) >= 4
                && gl.getContextAttributes().depth === true
                && gl.getShaderPrecisionFormat(gl.VERTEX_SHADER, gl.HIGH_FLOAT).rangeMin === 127
                && gl.getShaderPrecisionFormat(gl.FRAGMENT_SHADER, gl.MEDIUM_INT).rangeMax === 30;
            gl.enable(gl.DEPTH_TEST);
            ok = ok && gl.isEnabled(gl.DEPTH_TEST) === true;
            gl.disable(gl.DEPTH_TEST);
            ok = ok && gl.isEnabled(gl.DEPTH_TEST) === false;
            gl.depthRange(0, 1);
            gl.stencilFunc(gl.ALWAYS, 0, 0xff);
            gl.stencilFuncSeparate(gl.FRONT, gl.ALWAYS, 0, 0xff);
            gl.stencilMask(0xff);
            gl.stencilMaskSeparate(gl.BACK, 0xff);
            gl.stencilOp(gl.KEEP, gl.KEEP, gl.REPLACE);
            gl.stencilOpSeparate(gl.FRONT, gl.KEEP, gl.KEEP, gl.REPLACE);
            gl.blendColor(0, 0, 0, 1);
            var tex = gl.createTexture();
            gl.activeTexture(gl.TEXTURE0);
            gl.bindTexture(gl.TEXTURE_2D, tex);
            gl.pixelStorei(gl.UNPACK_FLIP_Y_WEBGL, 1);
            gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_WRAP_S, gl.CLAMP_TO_EDGE);
            gl.texImage2D(gl.TEXTURE_2D, 0, gl.RGBA, 1, 1, 0, gl.RGBA, gl.UNSIGNED_BYTE, [0, 255, 0, 255]);
            gl.texStorage2D(gl.TEXTURE_2D, 1, gl.RGBA8, 1, 1);
            gl.texStorage3D(gl.TEXTURE_3D, 1, gl.RGBA8, 1, 1, 1);
            gl.texImage3D(gl.TEXTURE_3D, 0, gl.RGBA, 1, 1, 1, 0, gl.RGBA, gl.UNSIGNED_BYTE, null);
            gl.texSubImage3D(gl.TEXTURE_3D, 0, 0, 0, 0, 1, 1, 1, gl.RGBA, gl.UNSIGNED_BYTE, null);
            gl.compressedTexImage2D(gl.TEXTURE_2D, 0, 0, 1, 1, 0, null);
            var vao = gl.createVertexArray();
            gl.bindVertexArray(vao);
            gl.vertexAttribDivisor(0, 1);
            var vbo = gl.createBuffer();
            gl.bindBuffer(gl.ARRAY_BUFFER, vbo);
            gl.bufferData(gl.ARRAY_BUFFER, 24, gl.DYNAMIC_DRAW);
            gl.bufferSubData(gl.ARRAY_BUFFER, 0, [0, 0, 1, 0, 0, 1]);
            gl.drawArraysInstanced(gl.TRIANGLES, 0, 3, 2);
            var ebo = gl.createBuffer();
            gl.bindBuffer(gl.ELEMENT_ARRAY_BUFFER, ebo);
            gl.bufferData(gl.ELEMENT_ARRAY_BUFFER, [0, 1, 2], gl.STATIC_DRAW);
            gl.drawElementsInstanced(gl.TRIANGLES, 3, gl.UNSIGNED_SHORT, 0, 2);
            gl.deleteVertexArray(vao);
            var rbo = gl.createRenderbuffer();
            gl.bindRenderbuffer(gl.RENDERBUFFER, rbo);
            gl.renderbufferStorageMultisample(gl.RENDERBUFFER, 4, gl.DEPTH24_STENCIL8, 32, 32);
            gl.blitFramebuffer(0, 0, 32, 32, 0, 0, 32, 32, gl.COLOR_BUFFER_BIT, gl.NEAREST);
            gl.drawBuffers([gl.COLOR_ATTACHMENT0]);
            ok = ok
                && !!vao
                && gl.getBufferParameter(gl.ARRAY_BUFFER, 0) === 0
                && gl.getTexParameter(gl.TEXTURE_2D, gl.TEXTURE_MIN_FILTER) === 0
                && gl.getRenderbufferParameter(gl.RENDERBUFFER, 0) === 0
                && gl.getFramebufferAttachmentParameter(gl.FRAMEBUFFER, gl.COLOR_ATTACHMENT0, 0) === 0
                && gl.getVertexAttrib(0, gl.VERTEX_ATTRIB_ARRAY_ENABLED) === false
                && gl.getVertexAttribOffset(0, 0) === 0;
            document.getElementById('out').textContent = String(ok);
        </script></body></html>"#;
        let mut dom = crate::dom::parse_html_chunked(html);
        crate::js::execute_document_scripts(&mut dom, crate::js::JsLimits::default())
            .expect("Three.js-style WebGL2 script should succeed");
        assert!(dom.text_content(dom.document_slot()).contains("true"));
    }
}
