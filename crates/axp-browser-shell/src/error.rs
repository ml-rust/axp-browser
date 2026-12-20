//! Error types for the optional desktop shell crate.

use thiserror::Error;

/// Errors returned by desktop shell state, control protocol, GPU compositor, or window lifecycle operations.
#[derive(Debug, Error)]
pub enum ShellError {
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
    /// Window creation or event loop startup failed.
    #[error("window init error: {0}")]
    WindowInit(String),
    /// GPU instance, adapter, device, or pipeline initialization failed.
    #[error("gpu init error: {0}")]
    GpuInit(String),
    /// GPU surface configuration or frame presentation failed.
    #[error("surface error: {0}")]
    Surface(String),
    /// Presentation crate validation error (for example canvas budget exceeded).
    #[error("present error: {0}")]
    Present(String),
    /// Invalid shell state transition or lookup.
    #[error("invalid shell state: {0}")]
    InvalidState(String),
    /// JSON control frame serialization or deserialization failed.
    #[error("serialization error: {0}")]
    Serialization(String),
}
