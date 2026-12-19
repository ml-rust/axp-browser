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

    /// Delta referenced a node slot absent from the projected tree.
    #[error("unknown projected node slot {slot}")]
    UnknownNode {
        /// Missing node slot index.
        slot: u32,
    },

    /// Reparent operation referenced a parent slot absent from the projected tree.
    #[error("projected node {slot} references missing parent {parent}")]
    MissingParent {
        /// Child node slot index.
        slot: u32,
        /// Missing parent slot index.
        parent: u32,
    },

    /// Reparent operation would introduce a cycle in the projected tree.
    #[error("cannot reparent node {slot} under {new_parent}: would create cycle")]
    InvalidReparent {
        /// Node slot index being reparented.
        slot: u32,
        /// Target parent slot index.
        new_parent: u32,
    },

    /// Structural journal ring reached its bounded capacity even after compaction.
    #[error("structural journal exceeded bounded capacity of {capacity} entries")]
    JournalOverflow {
        /// Maximum number of structural entries permitted in the ring.
        capacity: usize,
    },

    /// Semantic query supplied more predicates than permitted.
    #[error("semantic query has {actual} predicates, exceeding limit of {max}")]
    TooManyPredicates {
        /// Maximum allowed predicate count.
        max: usize,
        /// Supplied predicate count.
        actual: usize,
    },

    /// Semantic query predicate failed validation.
    #[error("invalid query predicate for field `{field}`: {reason}")]
    InvalidQueryPredicate {
        /// Predicate target field name.
        field: String,
        /// Human-readable reason the predicate was rejected.
        reason: String,
    },
}
