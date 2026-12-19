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
}
