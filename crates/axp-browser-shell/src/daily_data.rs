//! Daily-driver shell data entries (`history`, `downloads`, `passwords`) and
//! `FindBarState` / Home-button helper methods on [`ShellState`].

use axp_browser_proto::{DownloadProgressEvent, DownloadState};
use serde::{Deserialize, Serialize};

use crate::model::ShellState;
use crate::shell::layout::PixelRect;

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
    /// Stable download identifier assigned by the host.
    pub id: u64,
    /// Local filename.
    pub filename: String,
    /// Destination filesystem path.
    pub dest_path: String,
    /// Source URL string.
    pub url: String,
    /// Human-readable status label (`"Complete"`, `"In Progress"`, `"Failed"`).
    pub status: String,
    /// Total bytes received so far.
    pub bytes_received: u64,
    /// Expected total byte length, when known from headers.
    pub total_bytes: Option<u64>,
    /// Current transfer rate in bytes per second.
    pub speed_bps: u64,
    /// Current lifecycle state of the download.
    pub state: DownloadState,
}

impl DownloadEntry {
    /// Build a [`DownloadEntry`] from a host [`DownloadProgressEvent`].
    #[must_use]
    pub fn from_progress_event(ev: &DownloadProgressEvent) -> Self {
        let status = match &ev.state {
            DownloadState::Queued => "Queued".to_owned(),
            DownloadState::InProgress => "In Progress".to_owned(),
            DownloadState::Paused => "Paused".to_owned(),
            DownloadState::Completed => "Complete".to_owned(),
            DownloadState::Failed { reason } => {
                if reason.is_empty() {
                    "Failed".to_owned()
                } else {
                    format!("Failed: {reason}")
                }
            }
            DownloadState::Canceled => "Canceled".to_owned(),
        };
        Self {
            id: ev.id,
            filename: ev.filename.clone(),
            dest_path: ev.dest_path.clone(),
            url: ev.url.clone(),
            status,
            bytes_received: ev.bytes_received,
            total_bytes: ev.total_bytes,
            speed_bps: ev.speed_bps,
            state: ev.state.clone(),
        }
    }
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

    /// Navigate the active tab to `self.settings.home_url` (defaulting to `browsr://home`).
    pub fn open_home(&mut self) {
        let target = if self.settings.home_url.trim().is_empty() {
            "browsr://home".to_owned()
        } else {
            self.settings.home_url.clone()
        };
        let navigated_tab_id = if let Some(ws) = self.active_workspace_mut() {
            if let Some(active_id) = ws.active_tab_id {
                if let Some(tab) = ws.tabs.iter_mut().find(|t| t.tab_id == active_id) {
                    tab.url.clone_from(&target);
                    tab.title.clone_from(&target);
                    tab.tls_secure = target.starts_with("https://");
                    Some(active_id)
                } else {
                    None
                }
            } else {
                None
            }
        } else {
            None
        };
        if let Some(tab_id) = navigated_tab_id {
            self.omnibox.text = target.clone();
            self.pending_control_commands
                .push(axp_browser_proto::ShellControlCommand::Navigate {
                    tab_id,
                    url: target,
                });
        } else {
            self.open_tab("Home", &target);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axp_browser_proto::ShellControlCommand;

    #[test]
    fn open_home_defaults_to_browsr_home_and_emits_navigate() {
        let mut state = ShellState::new("default", Some("https://example.com"));
        state.apply_host_tab_sync(
            &[(5, "Example".to_owned(), "https://example.com".to_owned())],
            Some(5),
        );
        state.settings.home_url.clear();
        let _ = state.drain_control_commands();
        state.open_home();
        assert_eq!(
            state.active_tab().map(|t| t.url.as_str()),
            Some("browsr://home")
        );
        assert_eq!(
            state.drain_control_commands(),
            vec![ShellControlCommand::Navigate {
                tab_id: 5,
                url: "browsr://home".to_owned(),
            }]
        );
    }
}
