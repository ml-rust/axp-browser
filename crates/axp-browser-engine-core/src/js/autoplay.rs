//! Media autoplay policy evaluation and per-realm activation state.

use std::collections::{BTreeMap, VecDeque};
use std::sync::LazyLock;
use std::time::Instant;

use axp_browser_proto::{AutoplayPolicy, PermissionDecision};
use ecmar::Vm;

use crate::js::ecmar_rt::{get_vm_data, get_vm_data_mut, set_vm_data};

static MONOTONIC_EPOCH: LazyLock<Instant> = LazyLock::new(Instant::now);

/// Return monotonic milliseconds since the process's first autoplay clock read.
#[must_use]
pub(crate) fn monotonic_now_ms() -> u64 {
    u64::try_from(MONOTONIC_EPOCH.elapsed().as_millis()).unwrap_or(u64::MAX)
}

/// Evaluate autoplay for `origin`/`muted` at the current monotonic time, recording
/// a blocked notice on `vm` if playback is denied.
pub(crate) fn check_and_record_autoplay(
    vm: &mut Vm,
    origin: String,
    muted: bool,
    src: String,
) -> AutoplayDecision {
    let now_ms = monotonic_now_ms();
    let decision = get_vm_data::<AutoplayState>(vm).map_or_else(
        || {
            evaluate_autoplay(
                AutoplayPolicy::default(),
                PermissionDecision::Prompt,
                muted,
                false,
            )
        },
        |state| state.evaluate(&origin, muted, now_ms),
    );
    if decision == AutoplayDecision::Block {
        if let Some(state) = get_vm_data_mut::<AutoplayState>(vm) {
            state.record_blocked_notice(origin, src);
        } else {
            let mut state = AutoplayState::default();
            state.record_blocked_notice(origin, src);
            set_vm_data(vm, state);
        }
    }
    decision
}

/// Transient user activation window in milliseconds (HTML spec default: 5 s).
pub const USER_ACTIVATION_WINDOW_MS: u64 = 5_000;

/// Maximum number of blocked autoplay notices retained per realm.
pub const MAX_BLOCKED_NOTICES: usize = 32;

/// Outcome of evaluating whether a media element may begin playback.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AutoplayDecision {
    /// Playback may proceed immediately.
    Allow,
    /// Playback must be blocked and its `play()` promise rejected with `NotAllowedError`.
    Block,
}

/// Return whether a prior user activation timestamp is still within [`USER_ACTIVATION_WINDOW_MS`].
#[must_use]
pub fn has_transient_user_activation(now_ms: u64, last_activation_ms: Option<u64>) -> bool {
    last_activation_ms
        .and_then(|ts| now_ms.checked_sub(ts))
        .is_some_and(|elapsed| elapsed <= USER_ACTIVATION_WINDOW_MS)
}

/// Evaluate whether media playback is allowed under the active policy, site override,
/// element mute state, and transient user activation state.
#[must_use]
pub fn evaluate_autoplay(
    policy: AutoplayPolicy,
    site_override: PermissionDecision,
    muted: bool,
    has_user_activation: bool,
) -> AutoplayDecision {
    match site_override {
        PermissionDecision::Allow => AutoplayDecision::Allow,
        PermissionDecision::Deny => {
            if has_user_activation {
                AutoplayDecision::Allow
            } else {
                AutoplayDecision::Block
            }
        }
        PermissionDecision::Prompt => match policy {
            AutoplayPolicy::AllowAll => AutoplayDecision::Allow,
            AutoplayPolicy::BlockAudible => {
                if muted || has_user_activation {
                    AutoplayDecision::Allow
                } else {
                    AutoplayDecision::Block
                }
            }
            AutoplayPolicy::BlockAll => {
                if has_user_activation {
                    AutoplayDecision::Allow
                } else {
                    AutoplayDecision::Block
                }
            }
        },
    }
}

/// Per-realm autoplay policy, site overrides, activation timestamp, and blocked notices.
#[derive(Debug, Clone)]
pub struct AutoplayState {
    /// Default autoplay policy when no site-specific override exists.
    pub policy: AutoplayPolicy,
    /// Per-origin overrides (`origin -> PermissionDecision`).
    pub site_overrides: BTreeMap<String, PermissionDecision>,
    /// Monotonic ms since process clock initialization of the most recent transient user activation.
    pub last_user_activation_ms: Option<u64>,
    /// Recent blocked playback attempts as `(origin, media_src)`, bounded to [`MAX_BLOCKED_NOTICES`].
    pub blocked_notices: VecDeque<(String, String)>,
}

impl Default for AutoplayState {
    fn default() -> Self {
        Self::new(AutoplayPolicy::default())
    }
}

impl AutoplayState {
    /// Create a new state with the given default [`AutoplayPolicy`].
    #[must_use]
    pub fn new(policy: AutoplayPolicy) -> Self {
        Self {
            policy,
            site_overrides: BTreeMap::new(),
            last_user_activation_ms: None,
            blocked_notices: VecDeque::new(),
        }
    }

    /// Set or replace the autoplay permission override for `origin`.
    pub fn set_site_override(&mut self, origin: impl Into<String>, decision: PermissionDecision) {
        self.site_overrides.insert(origin.into(), decision);
    }

    /// Return the site override for `origin`, defaulting to [`PermissionDecision::Prompt`].
    #[must_use]
    pub fn site_override(&self, origin: &str) -> PermissionDecision {
        self.site_overrides
            .get(origin)
            .copied()
            .unwrap_or(PermissionDecision::Prompt)
    }

    /// Record a transient user activation at `now_ms`.
    pub fn record_user_activation(&mut self, now_ms: u64) {
        self.last_user_activation_ms = Some(now_ms);
    }

    /// Return whether transient user activation is active at `now_ms`.
    #[must_use]
    pub fn has_user_activation(&self, now_ms: u64) -> bool {
        has_transient_user_activation(now_ms, self.last_user_activation_ms)
    }

    /// Evaluate playback permission for `origin` at `now_ms`.
    #[must_use]
    pub fn evaluate(&self, origin: &str, muted: bool, now_ms: u64) -> AutoplayDecision {
        evaluate_autoplay(
            self.policy,
            self.site_override(origin),
            muted,
            self.has_user_activation(now_ms),
        )
    }

    /// Record a blocked autoplay notice, evicting the oldest entry past [`MAX_BLOCKED_NOTICES`].
    pub fn record_blocked_notice(
        &mut self,
        origin: impl Into<String>,
        media_src: impl Into<String>,
    ) {
        if self.blocked_notices.len() >= MAX_BLOCKED_NOTICES {
            self.blocked_notices.pop_front();
        }
        self.blocked_notices
            .push_back((origin.into(), media_src.into()));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn truth_table_all_36_combinations() {
        let policies = [
            AutoplayPolicy::AllowAll,
            AutoplayPolicy::BlockAudible,
            AutoplayPolicy::BlockAll,
        ];
        let overrides = [
            PermissionDecision::Allow,
            PermissionDecision::Deny,
            PermissionDecision::Prompt,
        ];

        for policy in policies {
            for site_override in overrides {
                for muted in [false, true] {
                    for activated in [false, true] {
                        let expected = match site_override {
                            PermissionDecision::Allow => AutoplayDecision::Allow,
                            PermissionDecision::Deny => {
                                if activated {
                                    AutoplayDecision::Allow
                                } else {
                                    AutoplayDecision::Block
                                }
                            }
                            PermissionDecision::Prompt => match policy {
                                AutoplayPolicy::AllowAll => AutoplayDecision::Allow,
                                AutoplayPolicy::BlockAudible => {
                                    if muted || activated {
                                        AutoplayDecision::Allow
                                    } else {
                                        AutoplayDecision::Block
                                    }
                                }
                                AutoplayPolicy::BlockAll => {
                                    if activated {
                                        AutoplayDecision::Allow
                                    } else {
                                        AutoplayDecision::Block
                                    }
                                }
                            },
                        };
                        let actual = evaluate_autoplay(policy, site_override, muted, activated);
                        assert_eq!(
                            actual, expected,
                            "mismatch for policy={policy:?} override={site_override:?} muted={muted} activated={activated}"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn user_activation_window_boundaries() {
        assert!(!has_transient_user_activation(10_000, None));
        assert!(has_transient_user_activation(10_000, Some(10_000)));
        assert!(has_transient_user_activation(15_000, Some(10_000)));
        assert!(!has_transient_user_activation(15_001, Some(10_000)));
        assert!(!has_transient_user_activation(9_999, Some(10_000)));
    }

    #[test]
    fn blocked_notices_are_bounded() {
        let mut state = AutoplayState::default();
        for i in 0..(MAX_BLOCKED_NOTICES + 5) {
            state.record_blocked_notice("https://example.com", format!("clip-{i}.mp4"));
        }
        assert_eq!(state.blocked_notices.len(), MAX_BLOCKED_NOTICES);
        assert_eq!(state.blocked_notices[0].1, "clip-5.mp4");
        assert_eq!(
            state.blocked_notices[MAX_BLOCKED_NOTICES - 1].1,
            format!("clip-{}.mp4", MAX_BLOCKED_NOTICES + 4)
        );
    }
}
