//! Error types for window-independent UI layout, control lookup, and command dispatch.

use thiserror::Error;

/// Errors returned by [`crate::CommandDispatcher`] and control registry operations.
#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum UiError {
    /// Referenced control identifier does not exist in the current [`crate::ControlRegistry`].
    #[error("unknown control: {0}")]
    UnknownControl(String),
    /// Operation cannot proceed given the current UI state.
    #[error("invalid UI state: {0}")]
    InvalidState(String),
    /// A command was rejected by the active command handler.
    #[error("command `{command}` rejected: {reason}")]
    CommandRejected {
        /// Canonical command name that was rejected.
        command: String,
        /// Human- and agent-readable rejection reason.
        reason: String,
    },
    /// Attempted to activate or interact with a disabled control.
    #[error("control is disabled: {0}")]
    DisabledControl(String),
}
