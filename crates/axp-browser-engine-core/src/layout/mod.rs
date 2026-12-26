//! Box layout backed by `taffy`, stacking-context hit testing, and RGBA rasterization.

mod block_fast;
mod geometry;
mod taffy_bridge;
mod taffy_tracks;
mod text_measure;
mod tree;

pub use geometry::{ClientMetrics, OffsetMetrics, ScrollMetrics};
pub use taffy_bridge::compute_layout;
pub(crate) use text_measure::line_height_px;
pub use text_measure::{
    measure_text_block, render_wrapped_line, wrap_text_lines, wrap_text_lines_with_mode,
};
pub use tree::{BoxPaintEffects, HitLayer, HitTestOutcome, LayoutBox, LayoutTree, Rect, Viewport};
