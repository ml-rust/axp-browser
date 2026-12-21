//! Pure-Rust SVG 2 parser, display list builder, bounding box solver, and CPU fallback rasterizer.

mod builder;
mod cpu_raster;
mod path_parser;
mod transform_parser;

pub use builder::{build_svg_display_list, compute_svg_bbox};
pub use cpu_raster::rasterize_svg_display_list_cpu;
pub use path_parser::parse_svg_path;
pub use transform_parser::{compute_viewbox_transform, parse_svg_transform, parse_viewbox};
