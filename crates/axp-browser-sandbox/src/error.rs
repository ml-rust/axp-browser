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

    /// Requested sandbox profile or option combination violates isolation invariants.
    #[error("invalid sandbox profile: {0}")]
    InvalidProfile(&'static str),

    /// Failed to compile or install the `seccomp-bpf` syscall filter.
    #[error("seccomp error: {0}")]
    Seccomp(String),

    /// Failed to construct or apply the Landlock filesystem ruleset.
    #[error("landlock error: {0}")]
    Landlock(String),

    /// A Linux sandbox setup syscall returned an error.
    #[error("sandbox syscall failed during {stage}: errno {errno}")]
    Syscall {
        /// Sandbox setup stage where the syscall failed.
        stage: &'static str,
        /// Raw kernel `errno` value returned by the syscall.
        errno: i32,
    },
}
