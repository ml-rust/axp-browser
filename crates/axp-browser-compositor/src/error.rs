//! Error types emitted by the headless CPU compositor and capture pipeline.

use thiserror::Error;

/// Failures produced during scene compositing, full-page stitching, or capture encoding.
#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum CompositorError {
    /// Requested canvas or full-page dimensions exceed hard memory or height budgets.
    #[error("capture budget exceeded ({width}x{height}): {reason}")]
    BudgetExceeded {
        /// Requested width in pixels.
        width: u32,
        /// Requested height in pixels.
        height: u32,
        /// Human-readable reason describing which limit was breached.
        reason: String,
    },
    /// Caller supplied an invalid or inconsistent capture target or surface input.
    #[error("invalid capture target: {0}")]
    InvalidTarget(String),
    /// Redaction masking failed over the source RGBA8 buffer.
    #[error("redaction masking failed: {0}")]
    MaskFailed(String),
    /// Cropping, downscaling, or PNG encoding failed.
    #[error("capture encoding failed: {0}")]
    EncodeFailed(String),
    /// Resolved crop region or canvas has zero area.
    #[error("capture region is empty: {0}")]
    EmptyRegion(String),
}
