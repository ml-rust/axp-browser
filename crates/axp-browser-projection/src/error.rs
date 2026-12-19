//! Error types for `axp-browser-projection`.

use thiserror::Error;

use crate::lifecycle::ProjectionPhase;

/// Errors returned by semantic projection lifecycle and dirty-set operations.
#[derive(Debug, Error, PartialEq, Eq)]
pub enum ProjectionError {
    /// Attempted an invalid phase transition in the projection state machine.
    #[error("invalid projection lifecycle transition from {from:?} to {to:?}")]
    InvalidTransition {
        /// Current lifecycle phase.
        from: ProjectionPhase,
        /// Requested lifecycle phase.
        to: ProjectionPhase,
    },

    /// Attempted a semantic read while layout flush was still deferred.
    #[error("semantic read requires FlushLayout before reading in phase {0:?}")]
    ReadBeforeFlush(ProjectionPhase),
}
