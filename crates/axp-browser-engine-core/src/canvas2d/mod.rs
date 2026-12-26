//! Lazy offscreen HTML5 Canvas 2D surface backed by `vello_cpu`.

mod blend;
mod color;
mod context;
mod helpers;
mod paint;
mod text;
mod types;

pub(crate) use color::encode_base64;
pub use context::Canvas2D;
pub use types::{
    CanvasCompositeOp, CanvasGradient, CanvasImageData, CanvasPaintStyle, CanvasPattern,
    CanvasPatternRepeat, CanvasTextMetrics, ClipRect, GradientStop, IDENTITY_TRANSFORM,
    MAX_CANVAS_BYTES, MAX_CANVAS_DIM, MAX_TOTAL_CANVAS_BYTES,
};
