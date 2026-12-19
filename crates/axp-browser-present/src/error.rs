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
}
