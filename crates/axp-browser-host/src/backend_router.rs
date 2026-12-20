//! Strictly opt-in routing between the default `Core` engine and an optional
//! removable `Compat` sidecar backend.

use std::collections::{BTreeSet, VecDeque};
use std::path::{Path, PathBuf};

use axp_browser_proto::{
    ActionReceipt, ActionStatus, CompatSwitchFencingOutcome, EngineBackendKind,
    MissingCapabilityEvent,
};

use crate::error::HostError;
use crate::process_pool::{normalize_site_origin, origin_from_url};
use crate::receipts::{OutcomeWrite, ReceiptLedger};

/// Maximum number of local missing-capability events retained in memory.
pub const MAX_CAPABILITY_LOG_ENTRIES: usize = 1_024;

/// Outcome of an explicit per-`(profile_id, origin)` compatibility backend opt-in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CompatOptInResult {
    /// Selected backend after opt-in (`Compat`).
    pub backend: EngineBackendKind,
    /// `true` when the origin already had an authenticated session on `Core`.
    ///
    /// Callers must start a fresh session on `Compat` instead of migrating credentials.
    pub requires_fresh_session: bool,
}

/// Separate navigation counts for `Core` and `Compat` backends.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BackendUsageMetrics {
    /// Total navigations routed through [`EngineBackendKind::Core`].
    pub core_navigations: u64,
    /// Total navigations routed through [`EngineBackendKind::Compat`].
    pub compat_navigations: u64,
    /// Whether an optional `Compat` sidecar binary is configured.
    pub compat_installed: bool,
}

/// Host router enforcing opt-in `Compat` sidecar guardrails.
///
/// [`EngineBackendKind::Core`] is always the default. `Compat` is strictly optional,
/// separately installed, never auto-selected, and never silently migrates authenticated
/// sessions from `Core`.
#[derive(Debug, Default)]
pub struct EngineBackendRouter {
    compat_binary: Option<PathBuf>,
    compat_opt_ins: BTreeSet<(String, String)>,
    missing_capabilities: VecDeque<MissingCapabilityEvent>,
    core_navigations: u64,
    compat_navigations: u64,
}

impl EngineBackendRouter {
    /// Create a router with an optional, removable `Compat` sidecar binary path.
    ///
    /// Passing `None` runs exclusively on [`EngineBackendKind::Core`].
    #[must_use]
    pub fn new(compat_binary: Option<PathBuf>) -> Self {
        Self {
            compat_binary,
            compat_opt_ins: BTreeSet::new(),
            missing_capabilities: VecDeque::new(),
            core_navigations: 0,
            compat_navigations: 0,
        }
    }

    /// Return the configured `Compat` sidecar binary path, if installed.
    #[must_use]
    pub fn compat_binary(&self) -> Option<&Path> {
        self.compat_binary.as_deref()
    }

    /// Return `true` when a `Compat` sidecar binary path is configured.
    #[must_use]
    pub const fn is_compat_installed(&self) -> bool {
        self.compat_binary.is_some()
    }

    /// Check that a configured `Compat` sidecar path exists as a regular file on disk.
    #[must_use]
    pub fn verify_compat_binary(&self) -> bool {
        self.compat_binary.as_deref().is_some_and(Path::is_file)
    }

    /// Select the backend for `(profile_id, origin)`.
    ///
    /// Returns [`EngineBackendKind::Compat`] only when a `Compat` binary is configured
    /// and the user explicitly opted in for that exact `(profile_id, origin)` pair.
    ///
    /// Callers must run [`Self::verify_compat_binary`] before spawning the external
    /// sidecar binary.
    #[must_use]
    pub fn route(&self, profile_id: &str, origin: &str) -> EngineBackendKind {
        if !self.is_compat_installed() {
            return EngineBackendKind::Core;
        }
        let key = opt_in_key(profile_id, origin);
        if self.compat_opt_ins.contains(&key) {
            EngineBackendKind::Compat
        } else {
            EngineBackendKind::Core
        }
    }

    /// Record an explicit user opt-in for `(profile_id, origin)` to use `Compat`.
    ///
    /// Rejects unconfirmed requests with [`HostError::Unauthorized`], rejects empty
    /// or ASCII-control-character `profile_id` or `origin` with
    /// [`HostError::InvalidParams`], and rejects opt-in when no `Compat` binary is
    /// configured with [`HostError::UnsupportedCapability`]. Sets
    /// `requires_fresh_session` when `has_authenticated_session` is `true` so callers
    /// never silently migrate cookies or credentials across backends.
    ///
    /// Callers must run [`Self::verify_compat_binary`] before spawning the external
    /// sidecar binary.
    pub fn opt_in_compat(
        &mut self,
        profile_id: &str,
        origin: &str,
        user_explicitly_confirmed: bool,
        has_authenticated_session: bool,
    ) -> Result<CompatOptInResult, HostError> {
        if !user_explicitly_confirmed {
            return Err(HostError::Unauthorized(
                "explicit user opt-in required for compat backend".to_owned(),
            ));
        }
        let trimmed_profile = profile_id.trim();
        if trimmed_profile.is_empty() || profile_id.bytes().any(|b| b.is_ascii_control()) {
            return Err(HostError::InvalidParams(
                "profile_id must be non-empty without control characters".to_owned(),
            ));
        }
        let trimmed_origin = origin.trim();
        if trimmed_origin.is_empty() || origin.bytes().any(|b| b.is_ascii_control()) {
            return Err(HostError::InvalidParams(
                "origin must be non-empty without control characters".to_owned(),
            ));
        }
        let normalized_origin = origin_from_url(trimmed_origin);
        if !self.is_compat_installed() {
            return Err(HostError::UnsupportedCapability {
                origin: normalized_origin,
                capability: "compat_backend".to_owned(),
            });
        }
        self.compat_opt_ins
            .insert((trimmed_profile.to_owned(), normalized_origin));
        Ok(CompatOptInResult {
            backend: EngineBackendKind::Compat,
            requires_fresh_session: has_authenticated_session,
        })
    }

    /// Revoke a previous `Compat` opt-in for `(profile_id, origin)`.
    ///
    /// Returns `true` if an entry was removed.
    pub fn revoke_compat_opt_in(&mut self, profile_id: &str, origin: &str) -> bool {
        let key = opt_in_key(profile_id, origin);
        self.compat_opt_ins.remove(&key)
    }

    /// Append a missing-capability event to the bounded local-only telemetry log.
    ///
    /// Oldest entries are evicted once [`MAX_CAPABILITY_LOG_ENTRIES`] is reached.
    /// No network requests are ever made.
    pub fn record_missing_capability(
        &mut self,
        origin: &str,
        capability: &str,
        timestamp_epoch_secs: u64,
    ) {
        if self.missing_capabilities.len() >= MAX_CAPABILITY_LOG_ENTRIES {
            self.missing_capabilities.pop_front();
        }
        self.missing_capabilities.push_back(MissingCapabilityEvent {
            origin: normalize_site_origin(origin),
            capability: capability.trim().to_owned(),
            timestamp_epoch_secs,
        });
    }

    /// Return a snapshot of all locally recorded missing-capability events in FIFO order.
    #[must_use]
    pub fn missing_capabilities(&self) -> Vec<MissingCapabilityEvent> {
        self.missing_capabilities.iter().cloned().collect()
    }

    /// Increment the separate navigation counter for `backend`.
    pub const fn record_navigation(&mut self, backend: EngineBackendKind) {
        match backend {
            EngineBackendKind::Core => {
                self.core_navigations = self.core_navigations.saturating_add(1);
            }
            EngineBackendKind::Compat => {
                self.compat_navigations = self.compat_navigations.saturating_add(1);
            }
        }
    }

    /// Return separate `Core` and `Compat` navigation counts without blending them.
    #[must_use]
    pub const fn metrics(&self) -> BackendUsageMetrics {
        BackendUsageMetrics {
            core_navigations: self.core_navigations,
            compat_navigations: self.compat_navigations,
            compat_installed: self.is_compat_installed(),
        }
    }

    /// Fence an active AXP session during a `Core` to `Compat` backend switch.
    ///
    /// Transitions every `in_flight_op_ids` entry currently in
    /// [`ActionStatus::Dispatched`] inside `ledger` to
    /// [`ActionStatus::OutcomeUnknown`], bumps `current_document_epoch` with saturation,
    /// and sets `reset_required: true` so all pre-switch `OpaqueRef` handles fail closed.
    pub fn fence_backend_switch(
        ledger: &ReceiptLedger,
        current_document_epoch: u64,
        in_flight_op_ids: &[String],
    ) -> Result<CompatSwitchFencingOutcome, HostError> {
        let new_document_epoch = current_document_epoch.saturating_add(1);
        let mut fenced_op_ids = Vec::new();
        for op_id in in_flight_op_ids {
            let Some(existing) = ledger.get(op_id)? else {
                continue;
            };
            if existing.status != ActionStatus::Dispatched {
                continue;
            }
            let fenced = ActionReceipt {
                op_id: existing.op_id,
                op_seq: existing.op_seq,
                status: ActionStatus::OutcomeUnknown,
                reason: Some("fenced by Core -> Compat backend switch".to_owned()),
                document_epoch: new_document_epoch,
            };
            let write = ledger.record_outcome(fenced)?;
            if matches!(write, OutcomeWrite::Applied) {
                fenced_op_ids.push(op_id.clone());
            }
        }
        Ok(CompatSwitchFencingOutcome {
            fenced_op_ids,
            new_document_epoch,
            reset_required: true,
        })
    }
}

fn opt_in_key(profile_id: &str, origin: &str) -> (String, String) {
    (profile_id.trim().to_owned(), origin_from_url(origin))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::receipts::DispatchDecision;

    #[test]
    fn defaults_to_core_and_runs_without_compat_binary() {
        let mut router = EngineBackendRouter::new(None);
        assert!(!router.is_compat_installed());
        assert!(!router.verify_compat_binary());
        assert_eq!(
            router.route("default", "https://example.test"),
            EngineBackendKind::Core
        );
        let err = router
            .opt_in_compat("default", "https://example.test", true, false)
            .expect_err("missing compat binary must fail");
        assert_eq!(
            err,
            HostError::UnsupportedCapability {
                origin: "https://example.test".to_owned(),
                capability: "compat_backend".to_owned(),
            }
        );
    }

    #[test]
    fn opt_in_requires_confirmation_and_flags_fresh_session() -> Result<(), HostError> {
        let mut router = EngineBackendRouter::new(Some(PathBuf::from("/opt/axp/compat-sidecar")));
        assert!(router.is_compat_installed());

        let unconfirmed = router
            .opt_in_compat("work", "https://app.test", false, true)
            .expect_err("unconfirmed opt-in must fail");
        assert!(matches!(unconfirmed, HostError::Unauthorized(_)));
        assert_eq!(
            router.route("work", "https://app.test"),
            EngineBackendKind::Core
        );

        let result = router.opt_in_compat("work", "https://APP.TEST:443/foo?a=1", true, true)?;
        assert_eq!(result.backend, EngineBackendKind::Compat);
        assert!(result.requires_fresh_session);
        assert_eq!(
            router.route("work", "https://app.test/bar"),
            EngineBackendKind::Compat
        );
        assert_eq!(
            router.route("personal", "https://app.test"),
            EngineBackendKind::Core
        );
        assert_eq!(
            router.route("work", "https://other.test"),
            EngineBackendKind::Core
        );

        assert!(router.revoke_compat_opt_in("work", "https://app.test/baz"));
        assert!(!router.revoke_compat_opt_in("work", "https://app.test"));
        assert_eq!(
            router.route("work", "https://app.test"),
            EngineBackendKind::Core
        );
        Ok(())
    }

    #[test]
    fn opt_in_rejects_empty_or_control_char_inputs() {
        let mut router = EngineBackendRouter::new(Some(PathBuf::from("/opt/axp/compat-sidecar")));
        for (profile_id, origin) in [
            ("", "https://app.test"),
            ("   ", "https://app.test"),
            ("work\n", "https://app.test"),
            ("work", ""),
            ("work", "   "),
            ("work", "https://app.test/\x00"),
        ] {
            let err = router
                .opt_in_compat(profile_id, origin, true, false)
                .expect_err("invalid opt-in input must fail");
            assert!(matches!(err, HostError::InvalidParams(_)));
        }
    }

    #[test]
    fn capability_log_is_bounded_fifo_and_metrics_stay_separate() {
        let mut router = EngineBackendRouter::new(Some(PathBuf::from("/opt/axp/compat-sidecar")));
        for i in 0..=(MAX_CAPABILITY_LOG_ENTRIES + 2) {
            router.record_missing_capability("https://example.test", &format!("cap-{i}"), i as u64);
        }
        let log = router.missing_capabilities();
        assert_eq!(log.len(), MAX_CAPABILITY_LOG_ENTRIES);
        assert_eq!(log[0].capability, "cap-3");
        assert_eq!(
            log[MAX_CAPABILITY_LOG_ENTRIES - 1].capability,
            format!("cap-{}", MAX_CAPABILITY_LOG_ENTRIES + 2)
        );

        router.record_navigation(EngineBackendKind::Core);
        router.record_navigation(EngineBackendKind::Core);
        router.record_navigation(EngineBackendKind::Compat);
        assert_eq!(
            router.metrics(),
            BackendUsageMetrics {
                core_navigations: 2,
                compat_navigations: 1,
                compat_installed: true,
            }
        );
    }

    #[test]
    fn fence_backend_switch_transitions_only_dispatched_receipts() -> Result<(), HostError> {
        let ledger = ReceiptLedger::in_memory()?;
        assert_eq!(
            ledger.begin_dispatch("op-inflight", 1)?,
            DispatchDecision::Proceed
        );
        assert_eq!(
            ledger.begin_dispatch("op-done", 2)?,
            DispatchDecision::Proceed
        );
        ledger.record_outcome(ActionReceipt {
            op_id: "op-done".to_owned(),
            op_seq: 2,
            status: ActionStatus::Verified,
            reason: None,
            document_epoch: 4,
        })?;

        let outcome = EngineBackendRouter::fence_backend_switch(
            &ledger,
            4,
            &[
                "op-inflight".to_owned(),
                "op-done".to_owned(),
                "op-missing".to_owned(),
            ],
        )?;
        assert_eq!(outcome.fenced_op_ids, vec!["op-inflight".to_owned()]);
        assert_eq!(outcome.new_document_epoch, 5);
        assert!(outcome.reset_required);

        let inflight = ledger
            .get("op-inflight")?
            .ok_or_else(|| HostError::InvalidParams("expected op-inflight receipt".to_owned()))?;
        assert_eq!(inflight.status, ActionStatus::OutcomeUnknown);
        assert_eq!(inflight.document_epoch, 5);

        let done = ledger
            .get("op-done")?
            .ok_or_else(|| HostError::InvalidParams("expected op-done receipt".to_owned()))?;
        assert_eq!(done.status, ActionStatus::Verified);
        Ok(())
    }
}
