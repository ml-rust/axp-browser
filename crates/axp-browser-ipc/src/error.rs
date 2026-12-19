//! Error types for `axp-browser-ipc`.

use thiserror::Error;

/// Errors returned while framing, checking, or decoding IPC messages.
#[derive(Debug, Error, PartialEq, Eq)]
pub enum IpcError {
    /// Declared frame payload size exceeds `MAX_FRAME_BYTES`.
    #[error("ipc frame exceeds limit: {actual} bytes > {limit} bytes")]
    FrameTooLarge {
        /// Maximum permitted payload bytes.
        limit: usize,
        /// Actual or declared payload bytes.
        actual: usize,
    },

    /// The message tag does not match any known IPC message kind.
    #[error("unknown ipc message tag: {0}")]
    UnknownTag(u32),

    /// Attached file descriptors are forbidden or exceed `MAX_FDS_PER_MSG`.
    #[error("invalid attached fd count {actual} for tag {tag:?} (max {limit})")]
    InvalidFdCount {
        /// Message tag that carried the descriptors.
        tag: u32,
        /// Maximum descriptors permitted for this tag.
        limit: usize,
        /// Number of descriptors received.
        actual: usize,
    },

    /// Handshake magic, protocol version, or build identifier did not match.
    #[error("handshake mismatch: {0}")]
    HandshakeMismatch(&'static str),

    /// `rkyv` serialization or `bytecheck` verification failed.
    #[error("wire codec error: {0}")]
    Codec(String),
}
