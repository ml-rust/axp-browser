//! Trusted browser host coordinating AXP `1.0` sessions, authoritative
//! `FrameTree` ownership, human/agent control arbitration, and brokered services.

mod adapter;
mod cache;
mod control;
mod error;
mod frame_tree;
mod socket_adapter;
mod validity;

pub use adapter::{
    ActRequest, ActionResult, CaptureResult, EngineAdapter, InProcessTestAdapter, NavigatedState,
    WatermarkState,
};
pub use cache::{CachedObservation, ObservationCache, ObserveConsistency};
pub use control::{ControlArbiter, DEFAULT_TAKEOVER_DRAIN_MS, host_protocol_version};
pub use error::HostError;
pub use frame_tree::{FrameEntry, FrameTree, RectF32};
pub use socket_adapter::{SocketPairAdapter, serve_renderer_loop};
pub use validity::{MAX_VALIDITY_NODES, NO_PARENT, NodeValidityTable, ValidityEntry};
