//! Typed error definitions for `axp-browser-engine-core`.

use thiserror::Error;

/// Errors returned by the core HTML5/DOM renderer engine.
#[derive(Debug, Error)]
pub enum CoreEngineError {
    /// IPC transport or wire framing error.
    #[error("IPC error: {0}")]
    Ipc(String),
    /// Invalid or unsupported URL supplied for navigation or fetch.
    #[error("invalid URL `{url}`: {reason}")]
    InvalidUrl {
        /// Original URL string.
        url: String,
        /// Reason the URL was rejected.
        reason: String,
    },
    /// Only loopback HTTP URLs are permitted by the core engine client.
    #[error("non-loopback host rejected: `{0}`")]
    NonLoopbackHost(String),
    /// Loopback HTTP request or connection error.
    #[error("HTTP error: {0}")]
    Http(String),
    /// HTTP response body exceeded the configured byte cap.
    #[error("HTTP response exceeded cap of {limit} bytes")]
    ResponseTooLarge {
        /// Maximum permitted response body bytes.
        limit: usize,
    },
    /// HTTP server returned a non-success status code.
    #[error("HTTP status {status} for `{url}`")]
    HttpStatus {
        /// Numeric HTTP status code.
        status: u16,
        /// Target URL string.
        url: String,
    },
    /// JSON serialization or deserialization error.
    #[error("JSON error: {0}")]
    Json(String),
    /// Target frame identifier does not exist.
    #[error("unknown frame {0}")]
    UnknownFrame(u64),
    /// Action targeted a stale control generation.
    #[error("stale control generation: expected {expected}, got {actual}")]
    StaleControlGeneration {
        /// Live control generation enforced by the renderer.
        expected: u64,
        /// Generation presented by the action request.
        actual: u64,
    },
    /// Requested action cannot be completed for the target DOM node.
    #[error("action rejected: {0}")]
    ActionRejected(String),
    /// Embedded JavaScript execution or runtime limit error.
    #[error("script error: {0}")]
    Script(String),
}
