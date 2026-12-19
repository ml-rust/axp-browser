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

    /// Received or attempted to send more file descriptors than `MAX_FDS_PER_MSG`.
    #[error("too many file descriptors: {actual} > {limit}")]
    TooManyFds {
        /// Maximum descriptors permitted per message.
        limit: usize,
        /// Number of descriptors supplied or received.
        actual: usize,
    },

    /// Handshake magic, protocol version, or build identifier did not match.
    #[error("handshake mismatch: {0}")]
    HandshakeMismatch(&'static str),

    /// `rkyv` serialization or `bytecheck` verification failed.
    #[error("wire codec error: {0}")]
    Codec(String),

    /// Projection patch exceeds `MAX_NODES_PER_PATCH`.
    #[error("projection patch exceeds node limit: {actual} > {limit}")]
    PatchTooLarge {
        /// Maximum permitted nodes per patch.
        limit: usize,
        /// Actual nodes in the patch.
        actual: usize,
    },

    /// Projection tree depth exceeds `MAX_TREE_DEPTH`.
    #[error("projection tree exceeds depth limit: {actual} > {limit}")]
    TreeTooDeep {
        /// Maximum permitted nesting depth.
        limit: usize,
        /// Observed nesting depth.
        actual: usize,
    },

    /// Unexpected frame tag received where another tag was required.
    #[error("unexpected ipc message tag: expected {expected}, got {actual}")]
    UnexpectedTag {
        /// Expected message tag value.
        expected: u32,
        /// Received message tag value.
        actual: u32,
    },

    /// Underlying Unix socket transport closed cleanly or reset.
    #[error("ipc transport closed")]
    TransportClosed,

    /// Underlying socket I/O error.
    #[error("ipc io error: {0}")]
    Io(String),
}
