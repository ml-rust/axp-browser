//! Software RGBA8 paint backend powered by `vello_cpu` with `skrifa` glyph outlines.

mod backend;
mod control_paint;
mod glyphs;
mod inline_paint;
mod scaled;
mod text_paint;

pub use backend::{
    MAX_CAPTURE_BYTES, MAX_CAPTURE_DIM, PaintContext, RasterFrame, render_rgba_with_resources,
};
pub(crate) use backend::{render_boxes_rgba, render_rgba_with_text_font_resolver};
pub use scaled::render_rgba_with_resources_scaled;
