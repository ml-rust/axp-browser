//! Typed error definitions for `axp-browser-client`.

use serde_json::Value;
use thiserror::Error;

/// Errors returned by [`crate::AxpBrowserClient`].
#[derive(Debug, Error)]
pub enum ClientError {
    /// Underlying I/O error on the Unix domain socket.
    #[error("transport I/O error: {0}")]
    Io(#[from] std::io::Error),

    /// JSON serialization or deserialization error.
    #[error("JSON codec error: {0}")]
    Json(#[from] serde_json::Error),

    /// Malformed HTTP, JSON-RPC, or SSE frame from the host.
    #[error("protocol error: {0}")]
    Protocol(String),

    /// JSON-RPC error returned by the AXP host.
    #[error("RPC error {code}: {message}")]
    Rpc {
        /// JSON-RPC numeric error code.
        code: i64,
        /// Human-readable error message from the host.
        message: String,
    },

    /// Capability job terminated with a non-`exited` status.
    #[error("capability `{capability}` ended with status `{status}`")]
    JobFailed {
        /// Capability name (for example `browser.act`).
        capability: String,
        /// Terminal job status (`failed` or `killed`).
        status: String,
        /// Optional result payload emitted before failure.
        detail: Value,
    },

    /// Capability job did not reach a terminal status within the poll budget.
    #[error("capability `{capability}` (job `{job_id}`) timed out")]
    Timeout {
        /// Capability name.
        capability: String,
        /// Host-assigned job identifier.
        job_id: String,
    },

    /// Operation is unsupported on the current target OS.
    #[error("unsupported platform: {0}")]
    UnsupportedPlatform(&'static str),
}
