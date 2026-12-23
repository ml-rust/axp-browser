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

    /// Projection patch failed host `NodeValidityTable` checks.
    #[error("invalid projection patch: {0}")]
    InvalidPatch(String),

    /// Framed IPC or wire codec error.
    #[error("ipc error: {0}")]
    Ipc(String),

    /// Renderer IPC transport closed before a reply arrived.
    #[error("renderer ipc transport closed")]
    TransportClosed,

    /// Renderer replied with a message variant incompatible with the request.
    #[error("unexpected renderer reply: expected {0}")]
    UnexpectedReply(&'static str),

    /// Renderer returned an explicit error reply.
    #[error("renderer error ({code}): {message}")]
    RendererError {
        /// Numeric renderer error code.
        code: u32,
        /// Human-readable renderer error detail.
        message: String,
    },

    /// Fault injected by a test adapter.
    #[error("injected adapter fault: {0}")]
    FaultInjected(String),

    /// Tab identifier was not found in the host server state.
    #[error("unknown tab id: {0}")]
    UnknownTab(u64),

    /// Caller supplied invalid input to a host subsystem or optional adapter.
    #[error("invalid input: {0}")]
    InvalidInput(String),

    /// Caller supplied invalid parameters to a browser capability.
    #[error("invalid params: {0}")]
    InvalidParams(String),

    /// Protocol or `OpaqueRef` verification error.
    #[error("protocol error: {0}")]
    Protocol(String),

    /// Failed to obtain cryptographic entropy for session keys.
    #[error("entropy error: {0}")]
    Entropy(String),

    /// AXP runtime or transport policy initialization error.
    #[error("server error: {0}")]
    Server(String),

    /// Durable receipt ledger storage or serialization error.
    #[error("receipt ledger error: {0}")]
    Storage(String),

    /// Cross-origin site isolation boundary violation.
    #[error("site isolation violation: {0}")]
    SiteIsolationViolation(String),

    /// Renderer failed to confirm its revision within the bounded deadline.
    #[error("renderer unresponsive confirming revision (last known rev {last_known_rev})")]
    RendererUnresponsive {
        /// Last cached mutation sequence known to the host.
        last_known_rev: u64,
    },

    /// Caller failed authentication or peer credential checks.
    #[error("unauthorized: {0}")]
    Unauthorized(String),

    /// Requested capability or optional backend is unavailable for the target origin.
    #[error("unsupported capability `{capability}` for origin `{origin}`")]
    UnsupportedCapability {
        /// Serialized origin for which the capability was requested.
        origin: String,
        /// Name of the missing or uninstalled capability.
        capability: String,
    },

    /// Caller supplied an `expected_revision` that does not match the current state revision.
    #[error("revision conflict: expected {expected}, actual {actual}")]
    RevisionConflict {
        /// Revision expected by the caller.
        expected: u64,
        /// Current authoritative host state revision.
        actual: u64,
    },

    /// Caller attempted to invoke a control that is currently disabled.
    #[error("control `{control}` is disabled: {reason}")]
    ControlDisabled {
        /// Name of the disabled control or command.
        control: String,
        /// Human-readable reason the control cannot execute.
        reason: String,
    },
}
