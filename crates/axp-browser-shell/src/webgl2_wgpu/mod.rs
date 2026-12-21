//! Hardware `wgpu` WebGL2 WGSL shader pipeline and command-buffer executor.

mod exec;
mod gpu_helpers;
mod types;

pub use exec::WebGl2WgpuPipeline;
pub use types::{
    MAX_GPU_TEXTURES, MAX_WEBGL2_INDICES, MAX_WEBGL2_VERTICES, WEBGL2_EXTENDED_WGSL,
    WEBGL2_TRIANGLE_WGSL, WEBGL2_VERTEX_STRIDE, WebGl2ExecReport, WebGl2Vertex,
};
