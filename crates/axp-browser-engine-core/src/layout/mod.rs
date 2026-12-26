//! Box layout backed by `taffy`, stacking-context hit testing, and RGBA rasterization.

mod block_fast;
mod geometry;
mod inline_flow;
mod intrinsic;
mod taffy_bridge;
mod taffy_style;
mod taffy_tracks;
mod text_measure;
mod text_wrap_shaped;
mod tree;

pub use geometry::{ClientMetrics, OffsetMetrics, ScrollMetrics};
pub use taffy_bridge::{
    LayoutFontResolver, compute_layout, compute_layout_with_fonts, compute_layout_with_images,
    compute_layout_with_resources,
};
pub(crate) use taffy_style::is_collapsed_select;
pub(crate) use text_measure::{
    line_height_px, measure_line_width, normalize_whitespace, wrap_normalized_lines_with_axes,
};
pub use text_measure::{
    measure_text_block, render_wrapped_line, wrap_text_lines, wrap_text_lines_with_mode,
};
pub use tree::{
    BoxPaintEffects, HitLayer, HitTestOutcome, InlineRun, LayoutBox, LayoutTree, Rect, Viewport,
};
