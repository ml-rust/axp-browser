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
}
