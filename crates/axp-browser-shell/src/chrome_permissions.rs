//! Permission prompt queue and persisted permission row models for shell chrome.

use std::sync::LazyLock;
use std::time::Instant;

use axp_browser_proto::{PermissionDecision, PermissionKind};

/// Minimum time a permission prompt must stay visible before an Allow click is accepted.
///
/// Mitigates clickjacking where a page triggers a prompt directly under the user's cursor.
pub const PERMISSION_ALLOW_GUARD_MS: u64 = 400;

/// Maximum number of pending permission prompts queued simultaneously for a single tab.
pub const MAX_PENDING_PERMISSIONS_PER_TAB: usize = 4;

/// Active or queued permission prompt awaiting a human decision in the shell UI.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingPermissionPrompt {
    /// Opaque host request identifier used to correlate approvals or cancellations.
    pub request_id: String,
    /// Tab identifier that triggered the permission request.
    pub tab_id: u64,
    /// Requesting frame origin.
    pub origin: String,
    /// Top-level site owning the tab.
    pub top_site: String,
    /// Requested permission category.
    pub kind: PermissionKind,
    /// Monotonic timestamp (milliseconds) when the prompt was first shown.
    pub shown_at_ms: u64,
}

/// Display row for a persisted site permission decision on `browsr://settings`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredPermissionRow {
    /// Top-level site key.
    pub top_site: String,
    /// Requesting origin.
    pub origin: String,
    /// Permission category.
    pub kind: PermissionKind,
    /// Stored human decision.
    pub decision: PermissionDecision,
}

/// Bounded queue of pending human permission prompts across tabs.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PermissionQueue {
    prompts: Vec<PendingPermissionPrompt>,
}

impl PermissionQueue {
    /// Construct an empty permission queue.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            prompts: Vec::new(),
        }
    }

    /// Enqueue `prompt` unless a duplicate `(tab_id, origin, kind)` is already queued
    /// or `tab_id` has reached [`MAX_PENDING_PERMISSIONS_PER_TAB`].
    ///
    /// Returns `true` when the prompt was inserted.
    pub fn push(&mut self, prompt: PendingPermissionPrompt) -> bool {
        let duplicate = self.prompts.iter().any(|existing| {
            existing.tab_id == prompt.tab_id
                && existing.origin == prompt.origin
                && existing.kind == prompt.kind
        });
        if duplicate {
            return false;
        }
        let tab_count = self
            .prompts
            .iter()
            .filter(|existing| existing.tab_id == prompt.tab_id)
            .count();
        if tab_count >= MAX_PENDING_PERMISSIONS_PER_TAB {
            return false;
        }
        self.prompts.push(prompt);
        true
    }

    /// Cancel and remove the queued prompt matching `request_id`.
    ///
    /// Returns `true` when a matching prompt was removed.
    pub fn cancel_by_id(&mut self, request_id: &str) -> bool {
        let prev_len = self.prompts.len();
        self.prompts.retain(|p| p.request_id != request_id);
        self.prompts.len() != prev_len
    }

    /// Remove all queued prompts associated with `tab_id`.
    ///
    /// Returns the number of removed prompts.
    pub fn clear_tab(&mut self, tab_id: u64) -> usize {
        let prev_len = self.prompts.len();
        self.prompts.retain(|p| p.tab_id != tab_id);
        prev_len.saturating_sub(self.prompts.len())
    }

    /// Return the frontmost queued prompt for `tab_id`, if any.
    #[must_use]
    pub fn active_for_tab(&self, tab_id: u64) -> Option<&PendingPermissionPrompt> {
        self.prompts.iter().find(|p| p.tab_id == tab_id)
    }

    /// Return `true` when `prompt` has been visible for at least
    /// [`PERMISSION_ALLOW_GUARD_MS`] milliseconds.
    #[must_use]
    pub const fn can_accept_allow(prompt: &PendingPermissionPrompt, now_ms: u64) -> bool {
        now_ms.saturating_sub(prompt.shown_at_ms) >= PERMISSION_ALLOW_GUARD_MS
    }

    /// Return the total number of queued prompts across all tabs.
    #[must_use]
    pub fn pending_count(&self) -> usize {
        self.prompts.len()
    }
}

/// Return a monotonic timestamp in milliseconds relative to process initialization.
#[must_use]
pub fn monotonic_now_ms() -> u64 {
    static START: LazyLock<Instant> = LazyLock::new(Instant::now);
    u64::try_from(START.elapsed().as_millis()).unwrap_or(u64::MAX)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_prompt(
        request_id: &str,
        tab_id: u64,
        origin: &str,
        kind: PermissionKind,
        shown_at_ms: u64,
    ) -> PendingPermissionPrompt {
        PendingPermissionPrompt {
            request_id: request_id.to_owned(),
            tab_id,
            origin: origin.to_owned(),
            top_site: origin.to_owned(),
            kind,
            shown_at_ms,
        }
    }

    #[test]
    fn allow_guard_enforces_400ms_delay() {
        let prompt = sample_prompt("r1", 1, "https://a.example", PermissionKind::Camera, 1_000);
        assert!(!PermissionQueue::can_accept_allow(&prompt, 999));
        assert!(!PermissionQueue::can_accept_allow(&prompt, 1_000));
        assert!(!PermissionQueue::can_accept_allow(&prompt, 1_399));
        assert!(PermissionQueue::can_accept_allow(&prompt, 1_400));
        assert!(PermissionQueue::can_accept_allow(&prompt, 2_000));
    }

    #[test]
    fn queue_deduplicates_by_tab_origin_and_kind() {
        let mut q = PermissionQueue::new();
        assert!(q.push(sample_prompt(
            "r1",
            1,
            "https://a.example",
            PermissionKind::Camera,
            10,
        )));
        // Exact same (tab, origin, kind) with a different request_id is rejected.
        assert!(!q.push(sample_prompt(
            "r2",
            1,
            "https://a.example",
            PermissionKind::Camera,
            20,
        )));
        // Different kind on the same tab/origin is accepted.
        assert!(q.push(sample_prompt(
            "r3",
            1,
            "https://a.example",
            PermissionKind::Microphone,
            30,
        )));
        // Same origin and kind on a different tab is accepted.
        assert!(q.push(sample_prompt(
            "r4",
            2,
            "https://a.example",
            PermissionKind::Camera,
            40,
        )));
        assert_eq!(q.pending_count(), 3);
        assert_eq!(
            q.active_for_tab(1).map(|p| p.request_id.as_str()),
            Some("r1")
        );
        assert_eq!(
            q.active_for_tab(2).map(|p| p.request_id.as_str()),
            Some("r4")
        );
    }

    #[test]
    fn queue_caps_pending_prompts_at_four_per_tab() {
        let mut q = PermissionQueue::new();
        let kinds = [
            PermissionKind::Camera,
            PermissionKind::Microphone,
            PermissionKind::Notifications,
            PermissionKind::Geolocation,
        ];
        for (idx, kind) in kinds.into_iter().enumerate() {
            assert!(q.push(sample_prompt(
                &format!("r{idx}"),
                7,
                "https://cap.example",
                kind,
                100,
            )));
        }
        assert!(!q.push(sample_prompt(
            "r-overflow",
            7,
            "https://cap.example",
            PermissionKind::ClipboardRead,
            100,
        )));
        // Other tabs are unaffected by tab 7's cap.
        assert!(q.push(sample_prompt(
            "r-other-tab",
            8,
            "https://cap.example",
            PermissionKind::ClipboardRead,
            100,
        )));
        assert_eq!(q.pending_count(), MAX_PENDING_PERMISSIONS_PER_TAB + 1);
    }

    #[test]
    fn cancel_by_id_and_clear_tab_remove_expected_prompts() {
        let mut q = PermissionQueue::new();
        q.push(sample_prompt(
            "r1",
            1,
            "https://a.example",
            PermissionKind::Camera,
            10,
        ));
        q.push(sample_prompt(
            "r2",
            1,
            "https://b.example",
            PermissionKind::Microphone,
            20,
        ));
        q.push(sample_prompt(
            "r3",
            2,
            "https://a.example",
            PermissionKind::Camera,
            30,
        ));

        assert!(q.cancel_by_id("r1"));
        assert!(!q.cancel_by_id("missing"));
        assert_eq!(
            q.active_for_tab(1).map(|p| p.request_id.as_str()),
            Some("r2")
        );

        assert_eq!(q.clear_tab(1), 1);
        assert_eq!(q.clear_tab(1), 0);
        assert!(q.active_for_tab(1).is_none());
        assert_eq!(q.pending_count(), 1);
    }
}
