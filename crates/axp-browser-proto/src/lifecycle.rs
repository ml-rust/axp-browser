//! Tab lifecycle state machine types and discard-blocker bitmask.

use serde::{Deserialize, Serialize};

/// Lifecycle state of a browser tab governing resource retention and wake behavior.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TabLifecycleState {
    /// Foreground tab receiving full rendering and event delivery.
    #[default]
    Active,
    /// Pinned tab protected from automatic demotion.
    PinnedActive,
    /// Background tab eligible for sleep once unblocked.
    Background,
    /// Frozen tab preserving live process state for fast resume.
    Sleeping,
    /// Discarded tab whose process was torn down; waking requires reload.
    Hibernated,
}

/// Conditions that block automatic tab sleeping or hibernation.
#[derive(Copy, Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DiscardBlocker {
    /// Tab contains unsaved form input; blocks hibernation.
    UnsavedForm,
    /// Tab has active audio/video playback or an active call.
    ActiveMediaOrCall,
    /// Tab has an active download or upload transfer.
    ActiveTransfer,
    /// Tab has an active AXP agent job in flight.
    ActiveAgentJob,
    /// Tab is pinned by the user; blocks automatic sleep and hibernation.
    Pinned,
    /// Tab title changed while hidden (for example unread notification badge).
    ChangedTitleWhileHidden,
    /// Tab is awaiting a human permission prompt decision.
    AwaitingPermissionPrompt,
    /// DevTools is currently attached to the tab.
    DevToolsConnected,
}

impl DiscardBlocker {
    const fn mask(self) -> u16 {
        match self {
            Self::UnsavedForm => 1 << 0,
            Self::ActiveMediaOrCall => 1 << 1,
            Self::ActiveTransfer => 1 << 2,
            Self::ActiveAgentJob => 1 << 3,
            Self::Pinned => 1 << 4,
            Self::ChangedTitleWhileHidden => 1 << 5,
            Self::AwaitingPermissionPrompt => 1 << 6,
            Self::DevToolsConnected => 1 << 7,
        }
    }
}

/// Bitmask of active [`DiscardBlocker`] guards on a tab.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiscardBlockers(u16);

impl DiscardBlockers {
    const SLEEP_MASK: u16 = DiscardBlocker::ActiveMediaOrCall.mask()
        | DiscardBlocker::ActiveTransfer.mask()
        | DiscardBlocker::ActiveAgentJob.mask()
        | DiscardBlocker::Pinned.mask()
        | DiscardBlocker::ChangedTitleWhileHidden.mask()
        | DiscardBlocker::AwaitingPermissionPrompt.mask()
        | DiscardBlocker::DevToolsConnected.mask();

    const HIBERNATE_MASK: u16 = Self::SLEEP_MASK | DiscardBlocker::UnsavedForm.mask();

    /// Create an empty blocker set with no guards active.
    #[must_use]
    pub const fn empty() -> Self {
        Self(0)
    }

    /// Set the bit corresponding to `blocker`.
    pub fn insert(&mut self, blocker: DiscardBlocker) {
        self.0 |= blocker.mask();
    }

    /// Clear the bit corresponding to `blocker`.
    pub fn remove(&mut self, blocker: DiscardBlocker) {
        self.0 &= !blocker.mask();
    }

    /// Return `true` when `blocker` is currently set.
    #[must_use]
    pub const fn contains(self, blocker: DiscardBlocker) -> bool {
        (self.0 & blocker.mask()) != 0
    }

    /// Return `true` when no blockers are set.
    #[must_use]
    pub const fn is_empty(self) -> bool {
        self.0 == 0
    }

    /// Return the raw bitmask value.
    #[must_use]
    pub const fn bits(self) -> u16 {
        self.0
    }

    /// Return `true` if any active blocker prevents `Background -> Sleeping`.
    #[must_use]
    pub const fn blocks_sleep(self) -> bool {
        (self.0 & Self::SLEEP_MASK) != 0
    }

    /// Return `true` if any active blocker prevents `Sleeping -> Hibernated`.
    #[must_use]
    pub const fn blocks_hibernate(self) -> bool {
        (self.0 & Self::HIBERNATE_MASK) != 0
    }

    /// Return a new [`DiscardBlockers`] containing only guards that block sleep.
    #[must_use]
    pub const fn sleep_blockers(self) -> Self {
        Self(self.0 & Self::SLEEP_MASK)
    }

    /// Return a new [`DiscardBlockers`] containing only guards that block hibernation.
    #[must_use]
    pub const fn hibernate_blockers(self) -> Self {
        Self(self.0 & Self::HIBERNATE_MASK)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unsaved_form_blocks_hibernate_but_not_sleep() {
        let mut blockers = DiscardBlockers::empty();
        assert!(blockers.is_empty());
        assert!(!blockers.blocks_sleep());
        assert!(!blockers.blocks_hibernate());

        blockers.insert(DiscardBlocker::UnsavedForm);
        assert!(blockers.contains(DiscardBlocker::UnsavedForm));
        assert!(!blockers.blocks_sleep());
        assert!(blockers.blocks_hibernate());

        blockers.remove(DiscardBlocker::UnsavedForm);
        assert!(blockers.is_empty());
    }

    #[test]
    fn all_other_blockers_block_both_sleep_and_hibernate() {
        for blocker in [
            DiscardBlocker::ActiveMediaOrCall,
            DiscardBlocker::ActiveTransfer,
            DiscardBlocker::ActiveAgentJob,
            DiscardBlocker::Pinned,
            DiscardBlocker::ChangedTitleWhileHidden,
            DiscardBlocker::AwaitingPermissionPrompt,
            DiscardBlocker::DevToolsConnected,
        ] {
            let mut blockers = DiscardBlockers::empty();
            blockers.insert(blocker);
            assert!(blockers.blocks_sleep(), "{blocker:?} must block sleep");
            assert!(
                blockers.blocks_hibernate(),
                "{blocker:?} must block hibernate"
            );
        }
    }
}
