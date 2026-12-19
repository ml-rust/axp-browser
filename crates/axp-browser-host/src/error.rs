//! Error types for `axp-browser-host`.

use thiserror::Error;

/// Errors returned by host-side frame tree and control arbitration checks.
#[derive(Debug, Error, PartialEq, Eq)]
pub enum HostError {
    /// Agent attempted to dispatch an action while a human holds control.
    #[error("agent dispatch rejected while human holds control (generation {generation})")]
    HumanControlActive {
        /// Active control generation owned by the human viewer.
        generation: u64,
    },

    /// Caller supplied a stale `control_generation` token.
    #[error("stale control generation: expected {expected}, got {actual}")]
    StaleControlGeneration {
        /// Current host control generation.
        expected: u64,
        /// Generation supplied by the caller.
        actual: u64,
    },

    /// Frame identifier was not found in the host `FrameTree`.
    #[error("unknown frame id: {0}")]
    UnknownFrame(u64),
}
