//! Typed error definitions for `axp-browser-engine-core`.

use thiserror::Error;

/// Errors returned by the core HTML5/DOM renderer engine.
#[derive(Debug, Error)]
pub enum CoreEngineError {
    /// IPC transport or wire framing error.
    #[error("IPC error: {0}")]
    Ipc(String),
    /// Invalid or unsupported URL supplied for navigation.
    #[error("invalid URL `{url}`: {reason}")]
    InvalidUrl {
        /// Original URL string.
        url: String,
        /// Reason the URL was rejected.
        reason: String,
    },
    /// JSON serialization error for an activation request payload.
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
    /// Image header probing, decoding, or cache limit error.
    #[error("image error: {0}")]
    Image(String),
    /// Software rasterization or paint resource error.
    #[error("paint error: {0}")]
    Paint(String),
}
