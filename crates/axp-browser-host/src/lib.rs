//! Trusted browser host coordinating AXP `1.0` sessions, authoritative
//! `FrameTree` ownership, human/agent control arbitration, and brokered services.

mod control;
mod error;
mod frame_tree;

pub use control::{ControlArbiter, DEFAULT_TAKEOVER_DRAIN_MS, host_protocol_version};
pub use error::HostError;
pub use frame_tree::{FrameEntry, FrameTree, RectF32};
