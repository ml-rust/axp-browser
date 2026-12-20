//! Box layout backed by `taffy`, stacking-context hit testing, and RGBA rasterization.

mod block_fast;
mod taffy_bridge;
mod text_measure;
mod tree;

pub use taffy_bridge::compute_layout;
pub(crate) use text_measure::line_height_px;
pub use text_measure::{measure_text_block, wrap_text_lines};
pub use tree::{HitLayer, HitTestOutcome, LayoutBox, LayoutTree, Rect, Viewport};
