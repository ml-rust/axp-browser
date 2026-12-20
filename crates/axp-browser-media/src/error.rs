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
    /// Container or bitstream syntax is malformed or truncated.
    #[error("invalid media format: {0}")]
    InvalidFormat(String),
    /// Requested codec or pixel format is not supported.
    #[error("unsupported media codec: {0}")]
    UnsupportedCodec(String),
    /// Requested media feature, key system, or external CDM is not supported.
    #[error("unsupported media capability: {0}")]
    Unsupported(String),
    /// Input or queue exceeded a bounded media resource limit.
    #[error("media resource limit exceeded: {0}")]
    ResourceLimit(String),
    /// Playback or clock operation is invalid in the current state.
    #[error("invalid media state: {0}")]
    InvalidState(String),
}
