//! Daily-driver shell data entries (`history`, `downloads`, `passwords`) and
//! `FindBarState` / Home-button helper methods on [`ShellState`].

use serde::{Deserialize, Serialize};

use crate::chrome::PixelRect;
use crate::model::ShellState;

/// Single local browsing history record shown on `browsr://history`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HistoryEntry {
    /// Document title at visit time.
    pub title: String,
    /// Visited URL string.
    pub url: String,
    /// Unix timestamp in seconds when visited.
    pub visited_at_secs: u64,
}

/// Single download entry shown on `browsr://downloads`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DownloadEntry {
    /// Local filename.
    pub filename: String,
    /// Source URL string.
    pub url: String,
    /// Human-readable status label (`"Complete"`, `"In Progress"`, `"Failed"`).
    pub status: String,
    /// Total bytes received so far.
    pub bytes_received: u64,
}

/// Saved login metadata shown on `browsr://passwords` (never stores plaintext secrets).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SavedLoginEntry {
    /// Origin string (e.g., `https://example.com`).
    pub origin: String,
    /// Account username or email identifier.
    pub username: String,
}

impl ShellState {
    /// Update the active Find-in-Page query and reset match counters.
    pub fn set_find_query(&mut self, query: impl Into<String>) {
        self.find_bar.query = query.into();
        self.find_bar.active_match = 0;
        self.find_bar.match_count = 0;
        self.find_bar.highlights.clear();
    }

    /// Apply Find-in-Page match results reported by the renderer.
    pub fn set_find_results(
        &mut self,
        match_count: usize,
        active_match: usize,
        highlights: Vec<PixelRect>,
    ) {
        self.find_bar.match_count = match_count;
        self.find_bar.active_match = if match_count == 0 {
            0
        } else {
            active_match % match_count
        };
        self.find_bar.highlights = highlights;
    }

    /// Advance the active Find-in-Page match index cyclically.
    pub fn find_next(&mut self) {
        if self.find_bar.match_count > 0 {
            self.find_bar.active_match =
                (self.find_bar.active_match + 1) % self.find_bar.match_count;
        }
    }

    /// Move the active Find-in-Page match index backward cyclically.
    pub fn find_prev(&mut self) {
        if self.find_bar.match_count > 0 {
            self.find_bar.active_match = (self.find_bar.active_match + self.find_bar.match_count
                - 1)
                % self.find_bar.match_count;
        }
    }

    /// Close the Find-in-Page bar and clear highlight overlays.
    pub fn close_find_bar(&mut self) {
        self.find_bar.open = false;
        self.find_bar.highlights.clear();
    }

    /// Navigate the active tab to `self.settings.home_url` (or open a tab if none is active).
    pub fn open_home(&mut self) {
        let target = if self.settings.home_url.trim().is_empty() {
            axp_browser_proto::WELCOME_URL.to_owned()
        } else {
            self.settings.home_url.clone()
        };
        let updated = if let Some(ws) = self.active_workspace_mut() {
            if let Some(active_id) = ws.active_tab_id {
                if let Some(tab) = ws.tabs.iter_mut().find(|t| t.tab_id == active_id) {
                    tab.url.clone_from(&target);
                    tab.title.clone_from(&target);
                    tab.tls_secure = target.starts_with("https://");
                    true
                } else {
                    false
                }
            } else {
                false
            }
        } else {
            false
        };
        if updated {
            self.omnibox.text = target;
        } else {
            self.open_tab("Home", &target);
        }
    }
}
