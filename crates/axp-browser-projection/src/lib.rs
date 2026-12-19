//! Pure-Rust semantic projection engine for `axp-browser`.
//!
//! Keeps projection lifecycle, coalescing dirty tracking, and incremental delta
//! planning completely isolated from JavaScript, paint, network, and IPC crates.

mod delta;
mod dirty;
mod error;
mod lifecycle;
mod query;
mod relations;

pub use delta::{
    DeltaOp, NO_PARENT_SLOT, ProjectedNode, ProjectedTree, ProjectionDelta,
    STRUCTURAL_RING_CAPACITY, StructuralJournal, apply_delta, compute_reparenting_lca,
};
pub use dirty::{CoalescingDirtyMap, DirtyMask, SlotIndex};
pub use error::ProjectionError;
pub use lifecycle::{ProjectionLifecycle, ProjectionPhase};
pub use query::{
    MAX_QUERY_LIMIT, MAX_QUERY_PREDICATES, ProjectedItem, QueryOp, QueryPlanResult, QueryPredicate,
    QueryRow, SemanticQuery, execute_query,
};
pub use relations::{RelationKind, ReverseRelationCache};
