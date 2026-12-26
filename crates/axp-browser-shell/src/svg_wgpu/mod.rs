//! Hardware `wgpu` rasterization pipeline for pure-Rust [`SvgDisplayList`] vector commands.

mod pipeline;
mod tessellate;

pub use pipeline::{
    MAX_SVG_DIM, ResolvedSvgSurface, SVG_MSAA_SAMPLE_COUNT, SVG_VERTEX_STRIDE, SVG_WGSL,
    SvgWgpuPipeline, rasterize_svg_headless,
};
pub use tessellate::{MAX_SVG_VERTICES, SvgVertex, tessellate_svg_display_list};
