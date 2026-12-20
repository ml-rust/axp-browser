//! Tab lifecycle state machine enforcing non-bypassable sleep and hibernation guards.

use axp_browser_proto::{DiscardBlocker, DiscardBlockers, TabLifecycleState};

/// Outcome of attempting to demote a tab to [`TabLifecycleState::Sleeping`] or
/// [`TabLifecycleState::Hibernated`].
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum DemotionOutcome {
    /// Tab transitioned cleanly into the target lifecycle state.
    Transitioned(TabLifecycleState),
    /// Automatic demotion was refused due to active discard blockers.
    Declined(DiscardBlockers),
}

/// Outcome of waking a tab back into foreground activity.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum WakeOutcome {
    /// Tab was already active or pinned-active.
    AlreadyActive,
    /// Sleeping tab resumed immediately without reloading.
    ResumedFast,
    /// Hibernated tab must reload its document from navigation state.
    RequiresReload,
}

/// Stateless transition controller for [`TabLifecycleState`] and [`DiscardBlockers`].
#[derive(Copy, Clone, Debug, Default)]
pub struct TabLifecycleController;

impl TabLifecycleController {
    /// Attempt an automatic transition from `Background` to `Sleeping`.
    ///
    /// Declines if any sleep-blocking guard (including `Pinned`, `ActiveMediaOrCall`,
    /// `ActiveTransfer`, `ActiveAgentJob`, `ChangedTitleWhileHidden`,
    /// `AwaitingPermissionPrompt`, or `DevToolsConnected`) is active.
    #[must_use]
    pub fn try_sleep(state: TabLifecycleState, blockers: DiscardBlockers) -> DemotionOutcome {
        if matches!(state, TabLifecycleState::PinnedActive)
            || blockers.contains(DiscardBlocker::Pinned)
        {
            let mut active = blockers;
            active.insert(DiscardBlocker::Pinned);
            return DemotionOutcome::Declined(active.sleep_blockers());
        }
        if blockers.blocks_sleep() {
            return DemotionOutcome::Declined(blockers.sleep_blockers());
        }
        if matches!(
            state,
            TabLifecycleState::Sleeping | TabLifecycleState::Hibernated
        ) {
            return DemotionOutcome::Transitioned(state);
        }
        DemotionOutcome::Transitioned(TabLifecycleState::Sleeping)
    }

    /// Attempt an automatic transition from `Sleeping` (or `Background`) to `Hibernated`.
    ///
    /// In addition to all sleep blockers, `UnsavedForm` blocks automatic hibernation.
    #[must_use]
    pub fn try_hibernate(state: TabLifecycleState, blockers: DiscardBlockers) -> DemotionOutcome {
        if matches!(state, TabLifecycleState::PinnedActive)
            || blockers.contains(DiscardBlocker::Pinned)
        {
            let mut active = blockers;
            active.insert(DiscardBlocker::Pinned);
            return DemotionOutcome::Declined(active.hibernate_blockers());
        }
        if blockers.blocks_hibernate() {
            return DemotionOutcome::Declined(blockers.hibernate_blockers());
        }
        DemotionOutcome::Transitioned(TabLifecycleState::Hibernated)
    }

    /// Explicitly hibernate a tab under manual user request or OOM pressure.
    ///
    /// Overrides [`DiscardBlocker::Pinned`] only when `force_pinned` is `true`.
    #[must_use]
    pub fn manual_hibernate(
        state: TabLifecycleState,
        blockers: DiscardBlockers,
        force_pinned: bool,
    ) -> DemotionOutcome {
        let is_pinned = matches!(state, TabLifecycleState::PinnedActive)
            || blockers.contains(DiscardBlocker::Pinned);
        if is_pinned && !force_pinned {
            let mut active = blockers;
            active.insert(DiscardBlocker::Pinned);
            return DemotionOutcome::Declined(active.hibernate_blockers());
        }
        DemotionOutcome::Transitioned(TabLifecycleState::Hibernated)
    }

    /// Move a tab from foreground to background (or keep `PinnedActive` when pinned).
    #[must_use]
    pub fn move_to_background(
        state: TabLifecycleState,
        blockers: DiscardBlockers,
    ) -> TabLifecycleState {
        if matches!(state, TabLifecycleState::PinnedActive)
            || blockers.contains(DiscardBlocker::Pinned)
        {
            TabLifecycleState::PinnedActive
        } else {
            TabLifecycleState::Background
        }
    }

    /// Wake a tab into foreground activity and report whether reload is required.
    #[must_use]
    pub fn wake(state: TabLifecycleState, pinned: bool) -> (TabLifecycleState, WakeOutcome) {
        let next = if pinned {
            TabLifecycleState::PinnedActive
        } else {
            TabLifecycleState::Active
        };
        let outcome = match state {
            TabLifecycleState::Active | TabLifecycleState::PinnedActive => {
                WakeOutcome::AlreadyActive
            }
            TabLifecycleState::Background | TabLifecycleState::Sleeping => WakeOutcome::ResumedFast,
            TabLifecycleState::Hibernated => WakeOutcome::RequiresReload,
        };
        (next, outcome)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn guards_block_sleep_and_hibernate_and_unsaved_form_allows_sleep() {
        let mut unsaved = DiscardBlockers::empty();
        unsaved.insert(DiscardBlocker::UnsavedForm);
        assert_eq!(
            TabLifecycleController::try_sleep(TabLifecycleState::Background, unsaved),
            DemotionOutcome::Transitioned(TabLifecycleState::Sleeping)
        );
        assert_eq!(
            TabLifecycleController::try_hibernate(TabLifecycleState::Sleeping, unsaved),
            DemotionOutcome::Declined(unsaved)
        );

        for blocker in [
            DiscardBlocker::ActiveMediaOrCall,
            DiscardBlocker::ActiveTransfer,
            DiscardBlocker::ActiveAgentJob,
            DiscardBlocker::Pinned,
            DiscardBlocker::ChangedTitleWhileHidden,
            DiscardBlocker::AwaitingPermissionPrompt,
            DiscardBlocker::DevToolsConnected,
        ] {
            let mut set = DiscardBlockers::empty();
            set.insert(blocker);
            assert!(matches!(
                TabLifecycleController::try_sleep(TabLifecycleState::Background, set),
                DemotionOutcome::Declined(_)
            ));
            assert!(matches!(
                TabLifecycleController::try_hibernate(TabLifecycleState::Sleeping, set),
                DemotionOutcome::Declined(_)
            ));
        }
    }

    #[test]
    fn pinned_requires_explicit_force_override_and_wake_reports_reload() {
        assert!(matches!(
            TabLifecycleController::try_sleep(
                TabLifecycleState::PinnedActive,
                DiscardBlockers::empty()
            ),
            DemotionOutcome::Declined(_)
        ));
        assert!(matches!(
            TabLifecycleController::manual_hibernate(
                TabLifecycleState::PinnedActive,
                DiscardBlockers::empty(),
                false
            ),
            DemotionOutcome::Declined(_)
        ));
        assert_eq!(
            TabLifecycleController::manual_hibernate(
                TabLifecycleState::PinnedActive,
                DiscardBlockers::empty(),
                true
            ),
            DemotionOutcome::Transitioned(TabLifecycleState::Hibernated)
        );
        assert_eq!(
            TabLifecycleController::wake(TabLifecycleState::Sleeping, false),
            (TabLifecycleState::Active, WakeOutcome::ResumedFast)
        );
        assert_eq!(
            TabLifecycleController::wake(TabLifecycleState::Hibernated, true),
            (TabLifecycleState::PinnedActive, WakeOutcome::RequiresReload)
        );
    }
}
