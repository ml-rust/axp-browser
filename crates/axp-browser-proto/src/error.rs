//! Error types for `axp-browser-proto`.

use thiserror::Error;

/// Errors produced when decoding or checking browser protocol values.
#[derive(Debug, Error, PartialEq, Eq)]
pub enum ProtoError {
    /// The encoded `OpaqueRef` byte length does not match the fixed binary layout.
    #[error("invalid opaque ref length: expected {expected} bytes, got {actual}")]
    InvalidOpaqueRefLength {
        /// Expected byte length.
        expected: usize,
        /// Actual byte length provided.
        actual: usize,
    },

    /// The `OpaqueRef` HMAC tag failed constant-time verification.
    #[error("opaque ref signature check failed")]
    InvalidSignature,

    /// The session signing key could not initialize the HMAC state.
    #[error("invalid session key")]
    InvalidKey,

    /// Control frame payload exceeded `MAX_CONTROL_FRAME_BYTES`.
    #[error("control frame too large: {len} bytes (max {max})")]
    ControlFrameTooLarge {
        /// Encoded payload byte length.
        len: usize,
        /// Maximum permitted payload byte length.
        max: usize,
    },

    /// Caller presented a missing or invalid shell control token.
    #[error("unauthorized shell control request: {0}")]
    Unauthorized(String),

    /// Unprivileged CLI caller attempted a privileged shell-only control action.
    #[error("privileged action denied for unprivileged caller: {0}")]
    PrivilegedActionDenied(String),

    /// JSON control frame serialization or deserialization failed.
    #[error("serialization error: {0}")]
    Serialization(String),

    /// Extension identifier failed validation (`[a-z0-9_-]{1,64}`).
    #[error("invalid extension id: {0}")]
    InvalidExtensionId(String),

    /// Extension capability action failed validation.
    #[error("invalid extension capability action: {0}")]
    InvalidCapabilityAction(String),

    /// Filesystem operation on settings storage failed.
    #[error("settings I/O error: {0}")]
    Io(String),

    /// Settings directory or file path is a symlink and was rejected.
    #[error("refusing to access symlink path: {0}")]
    SymlinkRejected(String),
}
