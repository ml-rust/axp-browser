//! Error types returned by `axp-browser-ai`.

use thiserror::Error;

/// Errors produced during AI framing, routing, provider calls, or local indexing.
#[derive(Debug, Error)]
pub enum AiError {
    /// AI execution is disabled by [`axp_browser_proto::AiMode::Disabled`].
    #[error("AI features are disabled")]
    Disabled,
    /// No provider matching the active mode is configured.
    #[error("no AI provider configured for {0}")]
    ProviderNotConfigured(&'static str),
    /// Configured provider violates the active [`axp_browser_proto::AiMode`].
    #[error("AI mode violation: {0}")]
    ModeViolation(String),
    /// Caller cancelled the operation before or during dispatch.
    #[error("AI request cancelled")]
    Cancelled,
    /// Underlying HTTP or transport error.
    #[error("AI network error: {0}")]
    Network(String),
    /// JSON serialization or deserialization error.
    #[error("AI serialization error: {0}")]
    Serialization(String),
    /// Provider returned an unexpected status or malformed response payload.
    #[error("invalid AI response: {0}")]
    InvalidResponse(String),
    /// Caller supplied invalid input parameters.
    #[error("invalid AI input: {0}")]
    InvalidInput(String),
}
