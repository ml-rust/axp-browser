//! Versioned `browser.*` capability schemas, authenticated `OpaqueRef` codec,
//! and action receipt contracts bound to AXP `1.0`.

mod capabilities;
mod error;
mod lifecycle;
mod opaque_ref;
mod permissions;
mod privacy;

pub use capabilities::{
    ALL_BROWSER_CAPABILITIES, ActionReceipt, ActionStatus, BROWSER_ACT, BROWSER_BATCH,
    BROWSER_CAPTURE, BROWSER_CLOSE, BROWSER_CONTROL, BROWSER_FIND, BROWSER_OBSERVE, BROWSER_OPEN,
    BROWSER_QUERY, BROWSER_TRANSFER, BROWSER_WAIT, ControlAction, ControlOwner,
    axp_protocol_version,
};
pub use error::ProtoError;
pub use lifecycle::{DiscardBlocker, DiscardBlockers, TabLifecycleState};
pub use opaque_ref::{OPAQUE_REF_BYTES, OpaqueRef, OpaqueRefPayload, SessionKey};
pub use permissions::{AgentGrantScope, ModalityKind, PermissionDecision, PermissionKind};
pub use privacy::{ShieldMode, ThirdPartyCookiePolicy, TlsCertSummary};
