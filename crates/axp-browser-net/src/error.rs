//! Error types for `axp-browser-net`.

use thiserror::Error;

/// Errors returned by network transfer policy and filename checks.
#[derive(Debug, Error, PartialEq, Eq)]
pub enum NetError {
    /// A `Content-Disposition` filename contained no safe path characters.
    #[error("transfer filename is empty after sanitization")]
    EmptyFilename,

    /// A transfer size exceeded its configured upload or download cap.
    #[error("transfer size {actual} bytes exceeds cap of {limit} bytes")]
    TransferTooLarge {
        /// Maximum permitted transfer bytes.
        limit: u64,
        /// Requested or observed transfer bytes.
        actual: u64,
    },

    /// An upload path or intermediate directory resolved to a symbolic link.
    #[error("symlink rejected for transfer path `{path}`")]
    SymlinkRejected {
        /// Offending path string.
        path: String,
    },

    /// A transfer path or identifier attempted directory traversal or used invalid segments.
    #[error("path traversal rejected for `{path}`")]
    PathTraversal {
        /// Offending path or transfer identifier.
        path: String,
    },

    /// Requested transfer identifier has no active staged download.
    #[error("unknown active transfer `{transfer_id}`")]
    TransferNotFound {
        /// Missing transfer identifier.
        transfer_id: String,
    },

    /// Filesystem I/O error encountered during transfer staging, publish, or upload checks.
    #[error("transfer io error: {message}")]
    Io {
        /// Diagnostic error message.
        message: String,
    },

    /// Invalid or unsupported URL supplied for a loopback fetch.
    #[error("invalid URL `{url}`: {reason}")]
    InvalidUrl {
        /// Original URL string.
        url: String,
        /// Reason the URL was rejected.
        reason: String,
    },

    /// Only loopback HTTP URLs are permitted by the loopback HTTP client.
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

    /// JSON serialization error for an HTTP request payload.
    #[error("JSON error: {0}")]
    Json(String),
}
