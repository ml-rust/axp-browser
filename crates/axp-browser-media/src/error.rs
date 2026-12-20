//! Error types for isolated media encoding and mixing operations.

use thiserror::Error;

/// Errors returned by `axp-browser-media` encoders and mixers.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum MediaError {
    /// Width or height is zero, odd (for 4:2:0 video), or overflows size math.
    #[error("invalid media dimensions {width}x{height}")]
    InvalidDimensions {
        /// Requested width in pixels.
        width: u32,
        /// Requested height in pixels.
        height: u32,
    },
    /// Input buffer byte or sample count does not match declared geometry.
    #[error("invalid buffer size: expected {expected}, got {actual}")]
    InvalidBufferSize {
        /// Expected byte or sample count.
        expected: usize,
        /// Actual byte or sample count provided.
        actual: usize,
    },
    /// Audio sample rate is outside the supported `8_000..=192_000` Hz range.
    #[error("invalid sample rate: {sample_rate} Hz (expected 8000..=192000)")]
    InvalidSampleRate {
        /// Requested sample rate in Hz.
        sample_rate: u32,
    },
    /// Recording duration or frame rate is zero or outside the supported range.
    #[error("invalid duration or rate: {detail}")]
    InvalidDuration {
        /// Human-readable validation detail.
        detail: String,
    },
    /// Encoder rejected parameters or could not serialize output.
    #[error("media encoding error: {0}")]
    Encoding(String),
}
