//! Profile-switcher query, selection, and scroll helpers on [`ShellState`].

use crate::model::{ProfileMeta, ShellState};
use crate::tokens::MAX_VISIBLE_PROFILE_ROWS;

impl ShellState {
    /// Toggle visibility of the top-bar profile switcher popover.
    pub fn toggle_profile_switcher(&mut self) -> bool {
        self.profile_switcher.open = !self.profile_switcher.open;
        if !self.profile_switcher.open {
            self.profile_switcher.query.clear();
            self.profile_switcher.scroll_offset = 0;
        }
        self.profile_switcher.open
    }

    /// Replace the profile switcher search query and reset its scroll offset.
    pub fn set_profile_switcher_query(&mut self, query: String) {
        self.profile_switcher.query = query;
        self.profile_switcher.scroll_offset = 0;
    }

    /// Return profiles matching the switcher query (case-insensitive on name or ID).
    #[must_use]
    pub fn filtered_profiles(&self) -> Vec<&ProfileMeta> {
        let q = self.profile_switcher.query.trim().to_ascii_lowercase();
        self.profiles
            .iter()
            .map(|p| &p.meta)
            .filter(|m| {
                q.is_empty()
                    || m.display_name.to_ascii_lowercase().contains(&q)
                    || m.id.to_ascii_lowercase().contains(&q)
            })
            .collect()
    }

    /// Switch active profile by ID and close the switcher popover.
    pub fn select_profile(&mut self, profile_id: &str) -> bool {
        let Some(ws_id) = self
            .profiles
            .iter()
            .find(|p| p.meta.id == profile_id)
            .map(|p| p.active_workspace_id.clone())
        else {
            return false;
        };
        if self.switch_to(profile_id, &ws_id, None).is_err() {
            return false;
        }
        self.profile_switcher.open = false;
        self.profile_switcher.query.clear();
        self.profile_switcher.scroll_offset = 0;
        true
    }

    /// Adjust the profile switcher scroll offset, clamped to valid row bounds.
    pub fn scroll_profile_switcher(&mut self, delta: isize) {
        let total = self.filtered_profiles().len();
        let max_offset = total.saturating_sub(MAX_VISIBLE_PROFILE_ROWS);
        let next = self
            .profile_switcher
            .scroll_offset
            .saturating_add_signed(delta);
        self.profile_switcher.scroll_offset = next.min(max_offset);
    }
}
