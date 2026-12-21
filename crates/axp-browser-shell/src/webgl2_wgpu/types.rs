//! Shared WGSL shaders, vertex layouts, pipeline-state keys, and execution reports.

use std::collections::{HashMap, HashSet};

/// WGSL shader executing NDC 2D vertex positions with interpolated RGBA colors.
pub const WEBGL2_TRIANGLE_WGSL: &str = r#"
struct VertexIn {
    @location(0) position: vec2<f32>,
    @location(1) color: vec4<f32>,
};

struct VertexOut {
    @builtin(position) position: vec4<f32>,
    @location(0) color: vec4<f32>,
};

@vertex
fn vs_main(in: VertexIn) -> VertexOut {
    var out: VertexOut;
    out.position = vec4<f32>(in.position, 0.0, 1.0);
    out.color = in.color;
    return out;
}

@fragment
fn fs_main(in: VertexOut) -> @location(0) vec4<f32> {
    return in.color;
}
"#;

/// Extended WGSL shader supporting uniform transform matrix, tint color, and vertex color.
pub const WEBGL2_EXTENDED_WGSL: &str = r#"
struct Uniforms {
    transform: mat4x4<f32>,
    color_tint: vec4<f32>,
};

@group(0) @binding(0)
var<uniform> u: Uniforms;

struct VertexIn {
    @location(0) position: vec2<f32>,
    @location(1) color: vec4<f32>,
};

struct VertexOut {
    @builtin(position) position: vec4<f32>,
    @location(0) color: vec4<f32>,
};

@vertex
fn vs_main(in: VertexIn) -> VertexOut {
    var out: VertexOut;
    out.position = u.transform * vec4<f32>(in.position, 0.0, 1.0);
    out.color = in.color * u.color_tint;
    return out;
}

@fragment
fn fs_main(in: VertexOut) -> @location(0) vec4<f32> {
    return in.color;
}
"#;

/// Byte stride of a single [`WebGl2Vertex`] (`vec2<f32>` + `vec4<f32>`).
pub const WEBGL2_VERTEX_STRIDE: u64 = 24;

/// Maximum vertex count permitted in a single WebGL2 draw submission.
pub const MAX_WEBGL2_VERTICES: usize = 65_536;

/// Maximum index count permitted in a single `drawElements` submission.
pub const MAX_WEBGL2_INDICES: usize = 196_608;

/// Maximum GPU textures retained per [`super::WebGl2WgpuPipeline`] command replay.
pub const MAX_GPU_TEXTURES: usize = 128;

pub(crate) const GL_COLOR_BUFFER_BIT: u32 = 0x4000;
pub(crate) const GL_TEXTURE_2D: u32 = 0x0DE1;
pub(crate) const GL_FRAMEBUFFER: u32 = 0x8D40;
pub(crate) const GL_BLEND: u32 = 0x0BE2;
pub(crate) const GL_DEPTH_TEST: u32 = 0x0B71;
pub(crate) const GL_STENCIL_TEST: u32 = 0x0B90;
pub(crate) const GL_SCISSOR_TEST: u32 = 0x0C11;
pub(crate) const GL_SRC_ALPHA: u32 = 0x0302;
pub(crate) const GL_ONE_MINUS_SRC_ALPHA: u32 = 0x0303;
pub(crate) const GL_ZERO: u32 = 0x0000;
pub(crate) const GL_ONE: u32 = 0x0001;
pub(crate) const GL_NEVER: u32 = 0x0200;
pub(crate) const GL_LESS: u32 = 0x0201;
pub(crate) const GL_EQUAL: u32 = 0x0202;
pub(crate) const GL_LEQUAL: u32 = 0x0203;
pub(crate) const GL_GREATER: u32 = 0x0204;
pub(crate) const GL_NOTEQUAL: u32 = 0x0205;
pub(crate) const GL_GEQUAL: u32 = 0x0206;
pub(crate) const GL_ALWAYS: u32 = 0x0207;

/// Interleaved NDC position and linear/sRGB RGBA vertex passed to [`super::WebGl2WgpuPipeline`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct WebGl2Vertex {
    /// Normalized device coordinates `[x, y]` in `-1.0..=1.0`.
    pub position: [f32; 2],
    /// Vertex RGBA color components in `0.0..=1.0`.
    pub color: [f32; 4],
}

impl WebGl2Vertex {
    /// Serialize this vertex to 24 little-endian bytes without `unsafe` or `bytemuck`.
    #[must_use]
    pub fn to_le_bytes(&self) -> [u8; 24] {
        let mut out = [0u8; 24];
        out[0..4].copy_from_slice(&self.position[0].to_le_bytes());
        out[4..8].copy_from_slice(&self.position[1].to_le_bytes());
        out[8..12].copy_from_slice(&self.color[0].to_le_bytes());
        out[12..16].copy_from_slice(&self.color[1].to_le_bytes());
        out[16..20].copy_from_slice(&self.color[2].to_le_bytes());
        out[20..24].copy_from_slice(&self.color[3].to_le_bytes());
        out
    }
}

/// Summary report returned after executing a WebGL2 command buffer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct WebGl2ExecReport {
    /// Number of commands processed.
    pub commands_executed: usize,
    /// Number of `drawArrays` and `drawElements` calls submitted.
    pub draws_submitted: usize,
    /// Number of GPU textures created or updated.
    pub textures_uploaded: usize,
    /// Number of framebuffer objects registered.
    pub framebuffers_created: usize,
    /// Number of vertex array objects registered.
    pub vaos_created: usize,
}

/// Cache key identifying a pipeline specialization for blend, depth, and stencil state.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) struct PipelineKey {
    pub(crate) blend_enabled: bool,
    pub(crate) blend_src: u32,
    pub(crate) blend_dst: u32,
    pub(crate) depth_enabled: bool,
    pub(crate) depth_func: u32,
    pub(crate) stencil_enabled: bool,
}

impl Default for PipelineKey {
    fn default() -> Self {
        Self {
            blend_enabled: true,
            blend_src: GL_SRC_ALPHA,
            blend_dst: GL_ONE_MINUS_SRC_ALPHA,
            depth_enabled: false,
            depth_func: GL_LESS,
            stencil_enabled: false,
        }
    }
}

/// Mutable GL state tracked while replaying a [`axp_browser_present::WebGl2CommandSurface`].
pub(crate) struct ReplayState {
    pub(crate) clear_color: [f64; 4],
    pub(crate) viewport: Option<(f32, f32, f32, f32)>,
    pub(crate) scissor: Option<(u32, u32, u32, u32)>,
    pub(crate) blend_enabled: bool,
    pub(crate) blend_src: u32,
    pub(crate) blend_dst: u32,
    pub(crate) depth_enabled: bool,
    pub(crate) depth_func: u32,
    pub(crate) stencil_enabled: bool,
    pub(crate) scissor_enabled: bool,
    pub(crate) bound_texture: Option<u32>,
    pub(crate) bound_framebuffer: Option<u32>,
    pub(crate) bound_vao: Option<u32>,
    pub(crate) textures: HashMap<u32, wgpu::Texture>,
    pub(crate) fbo_attachments: HashMap<u32, u32>,
    pub(crate) vaos: HashSet<u32>,
    pub(crate) transform: [f32; 16],
    pub(crate) color_tint: [f32; 4],
}

impl Default for ReplayState {
    fn default() -> Self {
        Self {
            clear_color: [0.0, 0.0, 0.0, 0.0],
            viewport: None,
            scissor: None,
            blend_enabled: true,
            blend_src: GL_SRC_ALPHA,
            blend_dst: GL_ONE_MINUS_SRC_ALPHA,
            depth_enabled: false,
            depth_func: GL_LESS,
            stencil_enabled: false,
            scissor_enabled: false,
            bound_texture: None,
            bound_framebuffer: None,
            bound_vao: None,
            textures: HashMap::new(),
            fbo_attachments: HashMap::new(),
            vaos: HashSet::new(),
            transform: [
                1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0,
            ],
            color_tint: [1.0, 1.0, 1.0, 1.0],
        }
    }
}

impl ReplayState {
    pub(crate) fn pipeline_key(&self) -> PipelineKey {
        PipelineKey {
            blend_enabled: self.blend_enabled,
            blend_src: self.blend_src,
            blend_dst: self.blend_dst,
            depth_enabled: self.depth_enabled,
            depth_func: self.depth_func,
            stencil_enabled: self.stencil_enabled,
        }
    }

    pub(crate) fn uniforms_bytes(&self) -> [u8; 80] {
        let mut out = [0u8; 80];
        for (i, &val) in self.transform.iter().enumerate() {
            let safe = if val.is_finite() { val } else { 0.0 };
            out[i * 4..(i + 1) * 4].copy_from_slice(&safe.to_le_bytes());
        }
        for (i, &val) in self.color_tint.iter().enumerate() {
            let safe = if val.is_finite() { val } else { 1.0 };
            let off = 64 + i * 4;
            out[off..off + 4].copy_from_slice(&safe.to_le_bytes());
        }
        out
    }
}

pub(crate) fn map_blend_factor(gl_factor: u32) -> wgpu::BlendFactor {
    match gl_factor {
        GL_ZERO => wgpu::BlendFactor::Zero,
        GL_ONE => wgpu::BlendFactor::One,
        GL_SRC_ALPHA => wgpu::BlendFactor::SrcAlpha,
        GL_ONE_MINUS_SRC_ALPHA => wgpu::BlendFactor::OneMinusSrcAlpha,
        _ => wgpu::BlendFactor::SrcAlpha,
    }
}

pub(crate) fn map_depth_compare(gl_func: u32) -> wgpu::CompareFunction {
    match gl_func {
        GL_NEVER => wgpu::CompareFunction::Never,
        GL_LESS => wgpu::CompareFunction::Less,
        GL_EQUAL => wgpu::CompareFunction::Equal,
        GL_LEQUAL => wgpu::CompareFunction::LessEqual,
        GL_GREATER => wgpu::CompareFunction::Greater,
        GL_NOTEQUAL => wgpu::CompareFunction::NotEqual,
        GL_GEQUAL => wgpu::CompareFunction::GreaterEqual,
        GL_ALWAYS => wgpu::CompareFunction::Always,
        _ => wgpu::CompareFunction::Less,
    }
}

pub(crate) fn transpose_mat4(m: [f32; 16]) -> [f32; 16] {
    [
        m[0], m[4], m[8], m[12], m[1], m[5], m[9], m[13], m[2], m[6], m[10], m[14], m[3], m[7],
        m[11], m[15],
    ]
}
