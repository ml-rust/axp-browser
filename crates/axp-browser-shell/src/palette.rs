//! Command palette overlay state and case-insensitive fuzzy matcher.

use axp_browser_proto::{
    BOOKMARKS_URL, CRASHES_URL, DOWNLOADS_URL, HISTORY_URL, REPORT_SITE_URL, SETTINGS_URL,
    sanitize_report_url,
};

use crate::model::{ShellState, SplitAxis};

/// Entry displayed inside the command palette.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PaletteEntry {
    /// Category label (`command`, `tab`, or `profile`).
    pub kind: &'static str,
    /// Display title matched by fuzzy search.
    pub label: String,
    /// Secondary detail (for example URL or profile ID).
    pub detail: String,
}

/// Command palette overlay state and case-insensitive fuzzy matcher.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct CommandPalette {
    /// Whether the command palette is visible.
    pub open: bool,
    /// Current filter query.
    pub query: String,
    /// Index of the currently highlighted entry in [`Self::matching_entries`].
    pub selected_index: usize,
}

impl CommandPalette {
    /// Return `true` if every character in `query` appears in `candidate` in order (ASCII case-insensitive).
    #[must_use]
    pub fn fuzzy_matches(query: &str, candidate: &str) -> bool {
        if query.is_empty() {
            return true;
        }
        let mut q_chars = query.chars().flat_map(char::to_lowercase);
        let mut current = q_chars.next();
        for ch in candidate.chars().flat_map(char::to_lowercase) {
            if let Some(target) = current {
                if ch == target {
                    current = q_chars.next();
                }
            } else {
                return true;
            }
        }
        current.is_none()
    }

    /// Filter commands, tabs, and profiles using the active palette query.
    #[must_use]
    pub fn matching_entries(&self, state: &ShellState) -> Vec<PaletteEntry> {
        let mut entries = vec![
            PaletteEntry {
                kind: "command",
                label: "New Tab".to_owned(),
                detail: "Ctrl+T".to_owned(),
            },
            PaletteEntry {
                kind: "command",
                label: "Close Tab".to_owned(),
                detail: "Ctrl+W".to_owned(),
            },
            PaletteEntry {
                kind: "command",
                label: "Toggle Sidebar".to_owned(),
                detail: "Cycle layout mode".to_owned(),
            },
            PaletteEntry {
                kind: "command",
                label: "Split Pane".to_owned(),
                detail: "Ctrl+\\".to_owned(),
            },
            PaletteEntry {
                kind: "command",
                label: "Find in Page".to_owned(),
                detail: "Ctrl+F".to_owned(),
            },
            PaletteEntry {
                kind: "command",
                label: "Focus Omnibox".to_owned(),
                detail: "Ctrl+L".to_owned(),
            },
            PaletteEntry {
                kind: "command",
                label: "Report Broken Site".to_owned(),
                detail: "Open redacted compatibility report".to_owned(),
            },
            PaletteEntry {
                kind: "command",
                label: "Settings".to_owned(),
                detail: SETTINGS_URL.to_owned(),
            },
            PaletteEntry {
                kind: "command",
                label: "Downloads".to_owned(),
                detail: DOWNLOADS_URL.to_owned(),
            },
            PaletteEntry {
                kind: "command",
                label: "History".to_owned(),
                detail: HISTORY_URL.to_owned(),
            },
            PaletteEntry {
                kind: "command",
                label: "Bookmarks".to_owned(),
                detail: BOOKMARKS_URL.to_owned(),
            },
            PaletteEntry {
                kind: "command",
                label: "Crashes".to_owned(),
                detail: CRASHES_URL.to_owned(),
            },
        ];

        for profile in &state.profiles {
            entries.push(PaletteEntry {
                kind: "profile",
                label: profile.meta.display_name.clone(),
                detail: profile.meta.id.clone(),
            });
            for ws in &profile.workspaces {
                for tab in &ws.tabs {
                    entries.push(PaletteEntry {
                        kind: "tab",
                        label: tab.title.clone(),
                        detail: tab.url.clone(),
                    });
                }
            }
        }

        entries
            .into_iter()
            .filter(|entry| {
                Self::fuzzy_matches(&self.query, &entry.label)
                    || Self::fuzzy_matches(&self.query, &entry.detail)
            })
            .collect()
    }
}

/// Execute a single [`PaletteEntry`] against `state` and close the command palette.
pub fn execute_palette_entry(state: &mut ShellState, entry: &PaletteEntry) -> bool {
    let executed = match entry.kind {
        "command" => match entry.label.as_str() {
            "New Tab" => {
                state.open_tab("New Tab", "about:blank");
                true
            }
            "Close Tab" => {
                if let Some(tid) = state.active_workspace().and_then(|w| w.active_tab_id) {
                    state.close_tab(tid);
                }
                true
            }
            "Toggle Sidebar" => {
                let _ = state.toggle_sidebar();
                true
            }
            "Split Pane" => {
                let _ = state.split_active_tab(SplitAxis::Horizontal, "about:blank");
                true
            }
            "Find in Page" => {
                state.toggle_find_bar();
                true
            }
            "Focus Omnibox" => {
                state.omnibox.focused = true;
                true
            }
            "Report Broken Site" => {
                state.open_report_broken_site();
                true
            }
            "Settings" => {
                state.open_tab("Settings", SETTINGS_URL);
                true
            }
            "Downloads" => {
                state.open_tab("Downloads", DOWNLOADS_URL);
                true
            }
            "History" => {
                state.open_tab("History", HISTORY_URL);
                true
            }
            "Bookmarks" => {
                state.open_tab("Bookmarks", BOOKMARKS_URL);
                true
            }
            "Crashes" => {
                state.open_tab("Crashes", CRASHES_URL);
                true
            }
            _ => false,
        },
        "tab" => {
            let target = state.profiles.iter().find_map(|profile| {
                profile.workspaces.iter().find_map(|ws| {
                    ws.tabs
                        .iter()
                        .find(|tab| tab.title == entry.label && tab.url == entry.detail)
                        .map(|tab| (profile.meta.id.clone(), ws.id.clone(), tab.tab_id))
                })
            });
            match target {
                Some((profile_id, workspace_id, tab_id)) => state
                    .switch_to(&profile_id, &workspace_id, Some(tab_id))
                    .is_ok(),
                None => false,
            }
        }
        "profile" => {
            let target = state
                .profiles
                .iter()
                .find(|profile| {
                    profile.meta.display_name == entry.label && profile.meta.id == entry.detail
                })
                .and_then(|profile| {
                    let ws = profile
                        .workspaces
                        .iter()
                        .find(|w| w.id == profile.active_workspace_id)
                        .or_else(|| profile.workspaces.first())?;
                    Some((profile.meta.id.clone(), ws.id.clone(), ws.active_tab_id))
                });
            match target {
                Some((profile_id, workspace_id, tab_id)) => {
                    state.switch_to(&profile_id, &workspace_id, tab_id).is_ok()
                }
                None => false,
            }
        }
        _ => false,
    };
    state.command_palette.open = false;
    state.command_palette.selected_index = 0;
    executed
}

/// Execute the currently selected entry from [`CommandPalette::matching_entries`].
pub fn execute_selected_palette_entry(state: &mut ShellState) -> bool {
    let entry = state
        .command_palette
        .matching_entries(state)
        .get(state.command_palette.selected_index)
        .cloned();
    match entry {
        Some(entry) => execute_palette_entry(state, &entry),
        None => {
            state.command_palette.open = false;
            state.command_palette.selected_index = 0;
            false
        }
    }
}

impl ShellState {
    /// Capture a sanitized URL from the active tab and open `browsr://report`.
    pub fn open_report_broken_site(&mut self) {
        self.report_site_url = self.active_tab().and_then(|t| sanitize_report_url(&t.url));
        self.open_tab("Report Broken Site", REPORT_SITE_URL);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn palette_matches_report_broken_site_and_redacts_url() {
        let mut state = ShellState::new(
            "default",
            Some("https://user:secret@example.com/path/page?token=123#frag"),
        );
        state.apply_host_tab_sync(
            &[(
                10,
                "Example".to_owned(),
                "https://user:secret@example.com/path/page?token=123#frag".to_owned(),
            )],
            Some(10),
        );
        state.command_palette.query = "report broken".to_owned();
        let hits = state.command_palette.matching_entries(&state);
        assert!(
            hits.iter()
                .any(|e| e.kind == "command" && e.label == "Report Broken Site")
        );

        state.open_report_broken_site();
        assert_eq!(
            state.report_site_url.as_deref(),
            Some("https://example.com/path/page")
        );
        assert_eq!(
            state.drain_control_commands(),
            vec![axp_browser_proto::ShellControlCommand::CreateTab {
                url: Some(REPORT_SITE_URL.to_owned()),
            }]
        );
    }

    #[test]
    fn palette_executes_selected_report_broken_site_entry() {
        let mut state = ShellState::new(
            "default",
            Some("https://user:secret@example.com/path/page?token=123#frag"),
        );
        state.apply_host_tab_sync(
            &[(
                10,
                "Example".to_owned(),
                "https://user:secret@example.com/path/page?token=123#frag".to_owned(),
            )],
            Some(10),
        );
        state.command_palette.open = true;
        state.command_palette.query = "broken".to_owned();
        state.command_palette.selected_index = 0;

        assert!(execute_selected_palette_entry(&mut state));
        assert!(!state.command_palette.open);
        assert_eq!(state.command_palette.selected_index, 0);
        assert_eq!(
            state.report_site_url.as_deref(),
            Some("https://example.com/path/page")
        );
        assert_eq!(
            state.drain_control_commands(),
            vec![axp_browser_proto::ShellControlCommand::CreateTab {
                url: Some(REPORT_SITE_URL.to_owned()),
            }]
        );
    }
}
