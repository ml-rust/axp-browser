//! Browser-first sticky and transient user activation state owned exclusively by the host.

use std::collections::HashMap;
use std::time::{Duration, Instant};

/// Duration during which a human input gesture grants transient activation.
pub const TRANSIENT_ACTIVATION_WINDOW: Duration = Duration::from_secs(5);

#[derive(Debug, Clone, Copy, Default)]
struct FrameActivation {
    has_been_active: bool,
    last_activated_at: Option<Instant>,
}

/// Host-owned tracker for per-frame sticky and transient user activation bits.
///
/// Only verified local human input invokes [`Self::notify_human_input`]. Automated agent
/// dispatch never grants activation.
#[derive(Debug, Clone, Default)]
pub struct UserActivationState {
    frames: HashMap<u64, FrameActivation>,
}

impl UserActivationState {
    /// Create an empty activation table with no activated frames.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Record verified human input on `frame_id` at timestamp `now`.
    ///
    /// Sets both sticky (`has_been_active`) and transient (`last_activated_at`) bits.
    pub fn notify_human_input(&mut self, frame_id: u64, now: Instant) {
        let entry = self.frames.entry(frame_id).or_default();
        entry.has_been_active = true;
        entry.last_activated_at = Some(now);
    }

    /// Return `true` if `frame_id` has ever received verified human input.
    #[must_use]
    pub fn has_sticky_activation(&self, frame_id: u64) -> bool {
        self.frames
            .get(&frame_id)
            .is_some_and(|entry| entry.has_been_active)
    }

    /// Return `true` if `frame_id` holds an unexpired transient activation at `now`.
    #[must_use]
    pub fn has_transient_activation(&self, frame_id: u64, now: Instant) -> bool {
        self.frames
            .get(&frame_id)
            .and_then(|entry| entry.last_activated_at)
            .is_some_and(|ts| now.saturating_duration_since(ts) < TRANSIENT_ACTIVATION_WINDOW)
    }

    /// Consume transient activation across all frames in `frame_ids` if any frame is active.
    ///
    /// Returns `true` when at least one frame held unexpired transient activation and clears
    /// transient state across every frame in `frame_ids`. Sticky bits remain intact.
    pub fn consume_transient_frame_tree(&mut self, frame_ids: &[u64], now: Instant) -> bool {
        let any_active = frame_ids
            .iter()
            .any(|&frame_id| self.has_transient_activation(frame_id, now));
        if !any_active {
            return false;
        }
        for &frame_id in frame_ids {
            if let Some(entry) = self.frames.get_mut(&frame_id) {
                entry.last_activated_at = None;
            }
        }
        true
    }

    /// Remove activation state for a closed frame.
    pub fn remove_frame(&mut self, frame_id: u64) {
        self.frames.remove(&frame_id);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::control::ControlArbiter;
    use axp_browser_proto::ControlOwner;

    #[test]
    fn sticky_persists_after_transient_expiry() {
        let mut state = UserActivationState::new();
        let t0 = Instant::now();
        state.notify_human_input(1, t0);

        assert!(state.has_sticky_activation(1));
        assert!(state.has_transient_activation(1, t0 + Duration::from_millis(4_999)));
        assert!(!state.has_transient_activation(1, t0 + TRANSIENT_ACTIVATION_WINDOW));
        assert!(state.has_sticky_activation(1));
    }

    #[test]
    fn consume_clears_transient_across_entire_frame_tree() {
        let mut state = UserActivationState::new();
        let t0 = Instant::now();
        state.notify_human_input(10, t0);
        state.notify_human_input(20, t0 + Duration::from_secs(1));

        let tree = [10, 20, 30];
        let t1 = t0 + Duration::from_secs(2);
        assert!(state.consume_transient_frame_tree(&tree, t1));

        for frame_id in tree {
            assert!(!state.has_transient_activation(frame_id, t1));
        }
        assert!(state.has_sticky_activation(10));
        assert!(state.has_sticky_activation(20));
        assert!(!state.has_sticky_activation(30));
        assert!(!state.consume_transient_frame_tree(&tree, t1));
    }

    #[test]
    fn agent_dispatch_never_grants_activation() {
        let state = UserActivationState::new();
        let arbiter = ControlArbiter::default();
        assert_eq!(arbiter.owner(), ControlOwner::Agent);
        assert!(arbiter.check_agent_dispatch(Some(0)).is_ok());

        let now = Instant::now();
        assert!(!state.has_sticky_activation(1));
        assert!(!state.has_transient_activation(1, now));
    }
}
