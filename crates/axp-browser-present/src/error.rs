//! Error types for `axp-browser-present`.

use thiserror::Error;

/// Errors returned by presentation surface and frame-queue checks.
#[derive(Debug, Error, PartialEq, Eq)]
pub enum PresentError {
    /// A capture or input operation targeted an obsolete viewport revision.
    #[error("stale viewport revision: expected {expected}, got {actual}")]
    StaleViewportRevision {
        /// Current committed viewport revision.
        expected: u64,
        /// Obsolete revision supplied by the caller.
        actual: u64,
    },

    /// Received a frame acknowledgement when no frame was in flight.
    #[error("unexpected frame acknowledgement with zero in-flight frames")]
    UnexpectedAck,

    /// Supplied RGBA pixel buffer length does not match `width * height * 4`.
    #[error("invalid RGBA buffer size: expected {expected} bytes, got {actual}")]
    InvalidBufferSize {
        /// Required byte count (`width * height * 4`).
        expected: usize,
        /// Actual slice length supplied by the caller.
        actual: usize,
    },

    /// Requested capture canvas exceeds dimension or byte budget limits.
    #[error("canvas budget exceeded for {width}x{height} ({bytes} bytes): {reason}")]
    CanvasBudgetExceeded {
        /// Requested width in physical pixels.
        width: u32,
        /// Requested height in physical pixels.
        height: u32,
        /// Computed RGBA byte size (0 when overflow or zero dimension).
        bytes: u64,
        /// Short explanation of which limit failed.
        reason: &'static str,
    },

    /// Capture barrier phase transition was invoked out of order.
    #[error("invalid capture phase: expected {expected}, got {actual}")]
    InvalidCapturePhase {
        /// Phase required by the transition.
        expected: &'static str,
        /// Current barrier phase.
        actual: &'static str,
    },

    /// Viewport transform parameters are invalid (non-finite or non-positive scale).
    #[error("invalid viewport transform: {0}")]
    InvalidTransform(&'static str),

    /// Sideband authentication rejected peer credentials or surface token.
    #[error("sideband authentication failed: {0}")]
    AuthFailed(&'static str),

    /// Underlying IPC framing or descriptor-passing error on the sideband.
    #[error("sideband ipc error: {0}")]
    Ipc(String),

    /// Sideband protocol framing or resource bound violation.
    #[error("sideband protocol error: {0}")]
    Protocol(String),

    /// Frame transmission rejected because mandatory pre-encode redaction was not applied.
    #[error("mandatory pre-encode redaction required before transmitting frame")]
    RedactionRequired,

    /// Frame buffer pool has no available capacity for another in-flight buffer.
    #[error("frame buffer pool exhausted")]
    PoolExhausted,

    /// Remote stream transport has been closed and rejects further operations.
    #[error("remote stream transport is closed")]
    RemoteClosed,

    /// Encoded capture output exceeded the allowed maximum byte length.
    #[error("encoded capture size {bytes} bytes exceeds limit of {limit} bytes")]
    EncodedSizeExceeded {
        /// Encoded output size in bytes.
        bytes: usize,
        /// Configured hard byte limit.
        limit: usize,
    },

    /// Requested capture crop region or downscale parameter is invalid.
    #[error("invalid capture region: {detail}")]
    InvalidRegion {
        /// Explanation of why the region or dimension parameter was rejected.
        detail: String,
    },

    /// Underlying I/O or codec error on the sideband.
    #[error("sideband io error: {0}")]
    Io(String),
}
