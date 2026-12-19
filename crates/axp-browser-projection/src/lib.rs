//! Pure-Rust semantic projection engine for `axp-browser`.
//!
//! Keeps projection lifecycle, coalescing dirty tracking, and incremental delta
//! planning completely isolated from JavaScript, paint, network, and IPC crates.

mod dirty;
mod error;
mod lifecycle;

pub use dirty::{CoalescingDirtyMap, DirtyMask, SlotIndex};
pub use error::ProjectionError;
pub use lifecycle::{ProjectionLifecycle, ProjectionPhase};
