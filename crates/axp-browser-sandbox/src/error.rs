//! Error types for `axp-browser-sandbox`.

use thiserror::Error;

/// Errors returned when checking or applying a renderer sandbox profile.
#[derive(Debug, Error, PartialEq, Eq)]
pub enum SandboxError {
    /// The host operating system does not support the Linux renderer sandbox.
    #[error("renderer sandbox requires Linux")]
    UnsupportedPlatform,

    /// An inherited file descriptor limit or memory cap is invalid.
    #[error("invalid sandbox limit: {0}")]
    InvalidLimit(&'static str),
}
