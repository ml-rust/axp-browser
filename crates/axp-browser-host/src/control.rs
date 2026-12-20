//! Human/agent control arbiter enforcing atomic `control_generation` handoffs.

use std::collections::HashMap;
use std::sync::{Arc, Mutex as StdMutex};

use axp_browser_present::PresentationMode;
use axp_browser_proto::ControlOwner;
use tokio::sync::Notify;

use crate::error::HostError;

/// Default bounded drain deadline in milliseconds for an in-flight agent op during takeover.
pub const DEFAULT_TAKEOVER_DRAIN_MS: u64 = 50;

/// Return the AXP wire protocol version served by the host runtime.
#[must_use]
pub const fn host_protocol_version() -> &'static str {
    axp_proto::PROTOCOL_VERSION
}

/// Lifecycle phase of a tab's human/agent control handoff.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TakeoverPhase {
    /// Agent holds active control and may dispatch actions.
    #[default]
    AgentActive,
    /// Human takeover initiated; agent dispatches are blocked while draining in-flight ops.
    TakeoverDraining,
    /// Human holds live control after drain completed or timed out.
    HumanLive,
    /// Resume requested; waiting for renderer `control_generation` acknowledgement.
    AgentResuming,
}

/// Metadata tracked for a single in-flight agent dispatch on a tab.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InFlightOp {
    /// Optional caller-supplied idempotency key for receipt reconciliation.
    pub op_id: Option<String>,
    /// Caller-supplied monotonic operation sequence number.
    pub op_seq: u64,
    /// Control generation stamped when dispatch was authorized.
    pub control_generation: u64,
    /// Document epoch observed when dispatch was authorized.
    pub document_epoch: u64,
}

/// Per-tab tracker for in-flight agent operations awaiting IPC completion.
#[derive(Debug)]
pub struct TabInFlightTracker {
    ops: HashMap<u64, InFlightOp>,
    next_dispatch_id: u64,
    drain_notify: Arc<Notify>,
}

impl Default for TabInFlightTracker {
    fn default() -> Self {
        Self::new()
    }
}

impl TabInFlightTracker {
    /// Create an empty in-flight operation tracker.
    #[must_use]
    pub fn new() -> Self {
        Self {
            ops: HashMap::new(),
            next_dispatch_id: 1,
            drain_notify: Arc::new(Notify::new()),
        }
    }

    /// Register an in-flight operation and return its unique dispatch identifier.
    pub fn register(&mut self, op: InFlightOp) -> u64 {
        let dispatch_id = self.next_dispatch_id;
        self.next_dispatch_id = self.next_dispatch_id.saturating_add(1);
        self.ops.insert(dispatch_id, op);
        dispatch_id
    }

    /// Remove a completed dispatch identifier and wake drain waiters when empty.
    pub fn finish(&mut self, dispatch_id: u64) -> Option<InFlightOp> {
        let removed = self.ops.remove(&dispatch_id);
        if self.ops.is_empty() {
            self.drain_notify.notify_waiters();
        }
        removed
    }

    /// Return `true` when no agent operations are currently in flight.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.ops.is_empty()
    }

    /// Snapshot all currently unresolved in-flight operations.
    #[must_use]
    pub fn snapshot_unresolved(&self) -> Vec<InFlightOp> {
        self.ops.values().cloned().collect()
    }

    /// Clone the notification handle signalled when the tracker drains to empty.
    #[must_use]
    pub fn drain_notify(&self) -> Arc<Notify> {
        Arc::clone(&self.drain_notify)
    }
}

/// RAII guard removing a registered dispatch from [`TabInFlightTracker`] on completion or drop.
#[derive(Debug)]
pub struct InFlightGuard {
    tracker: Arc<StdMutex<TabInFlightTracker>>,
    dispatch_id: Option<u64>,
}

impl InFlightGuard {
    /// Wrap a registered `dispatch_id` belonging to `tracker`.
    #[must_use]
    pub const fn new(tracker: Arc<StdMutex<TabInFlightTracker>>, dispatch_id: u64) -> Self {
        Self {
            tracker,
            dispatch_id: Some(dispatch_id),
        }
    }

    /// Explicitly mark the dispatch complete and wake drain waiters if the tracker is now empty.
    pub fn complete(mut self) {
        self.remove_entry();
    }

    fn remove_entry(&mut self) {
        if let Some(dispatch_id) = self.dispatch_id.take()
            && let Ok(mut guard) = self.tracker.lock()
        {
            let _ = guard.finish(dispatch_id);
        }
    }
}

impl Drop for InFlightGuard {
    fn drop(&mut self) {
        self.remove_entry();
    }
}

/// Host-side authority arbitrating live human vs agent control of a tab.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ControlArbiter {
    owner: ControlOwner,
    mode: PresentationMode,
    phase: TakeoverPhase,
    control_generation: u64,
    takeover_drain_ms: u64,
}

impl Default for ControlArbiter {
    fn default() -> Self {
        Self {
            owner: ControlOwner::Agent,
            mode: PresentationMode::Unwatched,
            phase: TakeoverPhase::AgentActive,
            control_generation: 0,
            takeover_drain_ms: DEFAULT_TAKEOVER_DRAIN_MS,
        }
    }
}

impl ControlArbiter {
    /// Current active input controller (`Agent` or `Human`).
    #[must_use]
    pub const fn owner(&self) -> ControlOwner {
        self.owner
    }

    /// Current presentation mode of the tab.
    #[must_use]
    pub const fn mode(&self) -> PresentationMode {
        self.mode
    }

    /// Current handoff lifecycle phase of the tab.
    #[must_use]
    pub const fn takeover_phase(&self) -> TakeoverPhase {
        self.phase
    }

    /// Monotonic control generation bumped on every handoff boundary.
    #[must_use]
    pub const fn control_generation(&self) -> u64 {
        self.control_generation
    }

    /// Configured bounded drain deadline in milliseconds.
    #[must_use]
    pub const fn takeover_drain_ms(&self) -> u64 {
        self.takeover_drain_ms
    }

    /// Attach a read-only viewer without revoking agent control.
    pub fn watch(&mut self) {
        if self.owner == ControlOwner::Agent {
            self.mode = PresentationMode::Watched;
        }
    }

    /// Detach the last viewer and return to `Unwatched` mode when agent owns control.
    pub fn detach(&mut self) {
        if self.owner == ControlOwner::Agent {
            self.mode = PresentationMode::Unwatched;
        }
    }

    /// Revoke agent dispatch atomically and enter [`TakeoverPhase::TakeoverDraining`].
    pub fn request_human_control(&mut self) -> u64 {
        self.control_generation = self.control_generation.saturating_add(1);
        self.owner = ControlOwner::Human;
        self.mode = PresentationMode::HumanControl;
        self.phase = TakeoverPhase::TakeoverDraining;
        self.control_generation
    }

    /// Transition to [`TakeoverPhase::HumanLive`] without reverting `owner`.
    pub fn finish_takeover(&mut self) {
        self.owner = ControlOwner::Human;
        self.mode = PresentationMode::HumanControl;
        self.phase = TakeoverPhase::HumanLive;
    }

    /// Transition to [`TakeoverPhase::AgentResuming`] while keeping `owner = Human`.
    pub fn begin_resume(&mut self) {
        self.owner = ControlOwner::Human;
        self.mode = PresentationMode::HumanControl;
        self.phase = TakeoverPhase::AgentResuming;
    }

    /// Release human control and restore agent dispatch, bumping `control_generation`.
    pub fn release_human_control(&mut self, keep_watching: bool) -> u64 {
        self.control_generation = self.control_generation.saturating_add(1);
        self.owner = ControlOwner::Agent;
        self.phase = TakeoverPhase::AgentActive;
        self.mode = if keep_watching {
            PresentationMode::Watched
        } else {
            PresentationMode::Unwatched
        };
        self.control_generation
    }

    /// Check whether an agent action may dispatch under the current ownership and generation.
    pub fn check_agent_dispatch(&self, expected_control_gen: Option<u64>) -> Result<(), HostError> {
        if self.owner != ControlOwner::Agent {
            return Err(HostError::HumanControlActive {
                generation: self.control_generation,
            });
        }
        if let Some(expected) = expected_control_gen
            && expected != self.control_generation
        {
            return Err(HostError::StaleControlGeneration {
                expected: self.control_generation,
                actual: expected,
            });
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn takeover_bumps_generation_and_blocks_agent_dispatch() -> Result<(), HostError> {
        let mut arbiter = ControlArbiter::default();
        assert_eq!(host_protocol_version(), "1.0.0");
        assert_eq!(arbiter.takeover_phase(), TakeoverPhase::AgentActive);
        arbiter.check_agent_dispatch(Some(0))?;

        arbiter.watch();
        assert_eq!(arbiter.mode(), PresentationMode::Watched);

        let gen1 = arbiter.request_human_control();
        assert_eq!(gen1, 1);
        assert_eq!(arbiter.owner(), ControlOwner::Human);
        assert_eq!(arbiter.takeover_phase(), TakeoverPhase::TakeoverDraining);
        assert_eq!(
            arbiter.check_agent_dispatch(Some(0)),
            Err(HostError::HumanControlActive { generation: 1 })
        );

        arbiter.finish_takeover();
        assert_eq!(arbiter.owner(), ControlOwner::Human);
        assert_eq!(arbiter.takeover_phase(), TakeoverPhase::HumanLive);

        arbiter.begin_resume();
        assert_eq!(arbiter.owner(), ControlOwner::Human);
        assert_eq!(arbiter.takeover_phase(), TakeoverPhase::AgentResuming);
        assert_eq!(
            arbiter.check_agent_dispatch(Some(1)),
            Err(HostError::HumanControlActive { generation: 1 })
        );

        let gen2 = arbiter.release_human_control(false);
        assert_eq!(gen2, 2);
        assert_eq!(arbiter.takeover_phase(), TakeoverPhase::AgentActive);
        assert_eq!(arbiter.mode(), PresentationMode::Unwatched);
        assert_eq!(
            arbiter.check_agent_dispatch(Some(0)),
            Err(HostError::StaleControlGeneration {
                expected: 2,
                actual: 0,
            })
        );
        arbiter.check_agent_dispatch(Some(2))?;
        Ok(())
    }

    #[test]
    fn in_flight_tracker_guard_notifies_on_drop() {
        let tracker = Arc::new(StdMutex::new(TabInFlightTracker::new()));
        let notify = tracker.lock().expect("tracker lock").drain_notify();
        let notified = notify.notified();
        tokio::pin!(notified);
        notified.as_mut().enable();

        let id1 = tracker.lock().expect("lock").register(InFlightOp {
            op_id: Some("op-1".to_owned()),
            op_seq: 1,
            control_generation: 0,
            document_epoch: 1,
        });
        let guard = InFlightGuard::new(Arc::clone(&tracker), id1);
        assert!(!tracker.lock().expect("lock").is_empty());
        drop(guard);
        assert!(tracker.lock().expect("lock").is_empty());
    }
}
