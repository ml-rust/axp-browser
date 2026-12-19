//! Box layout backed by `taffy`, stacking-context hit testing, and RGBA rasterization.

mod block_fast;
mod taffy_bridge;
mod tree;

pub use taffy_bridge::compute_layout;
pub use tree::{HitLayer, HitTestOutcome, LayoutBox, LayoutTree, Rect, Viewport};
