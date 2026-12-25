//! Software RGBA8 paint backend powered by `vello_cpu` with `skrifa` glyph outlines.

mod backend;
mod glyphs;
mod scaled;
mod text_paint;

pub(crate) use backend::render_boxes_rgba;
pub use backend::{
    MAX_CAPTURE_BYTES, MAX_CAPTURE_DIM, PaintContext, RasterFrame, render_rgba_with_font_resolver,
    render_rgba_with_resources,
};
pub use scaled::render_rgba_with_resources_scaled;
