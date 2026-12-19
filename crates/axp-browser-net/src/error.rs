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
}
