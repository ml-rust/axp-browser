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
    /// Authoritative tab identifier for `"tab"` entries.
    pub tab_id: Option<u64>,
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
        let mut entries = default_command_entries();

        for profile in &state.profiles {
            entries.push(PaletteEntry {
                kind: "profile",
                label: profile.meta.display_name.clone(),
                detail: profile.meta.id.clone(),
                tab_id: None,
            });
            for ws in &profile.workspaces {
                for tab in &ws.tabs {
                    entries.push(PaletteEntry {
                        kind: "tab",
                        label: tab.title.clone(),
                        detail: tab.url.clone(),
                        tab_id: Some(tab.tab_id),
                    });
                }
            }
        }

        let needle = self.query.to_ascii_lowercase();
        if needle.is_empty() {
            return entries;
        }
        let mut ranked: Vec<(u8, usize, PaletteEntry)> = entries
            .into_iter()
            .enumerate()
            .filter_map(|(idx, entry)| {
                let rank = match_rank(&needle, &entry.label, &entry.detail)?;
                Some((rank, idx, entry))
            })
            .collect();
        ranked.sort_by_key(|(rank, idx, _)| (*rank, *idx));
        ranked.into_iter().map(|(_, _, entry)| entry).collect()
    }
}

fn default_command_entries() -> Vec<PaletteEntry> {
    [
        ("New Tab", "Ctrl+T"),
        ("Close Tab", "Ctrl+W"),
        ("Toggle Sidebar", "Ctrl+Shift+S"),
        ("Split Pane", "Ctrl+\\"),
        ("Find in Page", "Ctrl+F"),
        ("Focus Omnibox", "Ctrl+L"),
        ("Report Broken Site", "Open redacted compatibility report"),
        ("Settings", SETTINGS_URL),
        ("Downloads", DOWNLOADS_URL),
        ("History", HISTORY_URL),
        ("Bookmarks", BOOKMARKS_URL),
        ("Crashes", CRASHES_URL),
    ]
    .into_iter()
    .map(|(label, detail)| PaletteEntry {
        kind: "command",
        label: label.to_owned(),
        detail: detail.to_owned(),
        tab_id: None,
    })
    .collect()
}

/// Execute a single [`PaletteEntry`] against `state` and close the command palette.
pub fn execute_palette_entry(state: &mut ShellState, entry: &PaletteEntry) -> bool {
    let executed = match entry.kind {
        "command" => execute_palette_command(state, entry.label.as_str()),
        "tab" => execute_palette_tab(state, entry),
        "profile" => execute_palette_profile(state, entry),
        _ => false,
    };
    state.command_palette.open = false;
    state.command_palette.selected_index = 0;
    executed
}

fn execute_palette_command(state: &mut ShellState, label: &str) -> bool {
    use axp_browser_proto::ShellControlCommand as Cmd;
    match label {
        "New Tab" => {
            state.open_new_home_tab();
            true
        }
        "Close Tab" => {
            if let Some(tid) = state.active_workspace().and_then(|w| w.active_tab_id) {
                state.close_tab(tid);
                state
                    .pending_control_commands
                    .push(Cmd::CloseTab { tab_id: tid });
            }
            true
        }
        "Toggle Sidebar" => {
            let mode = state.toggle_sidebar();
            let val = match mode {
                crate::model::SidebarMode::VerticalCompact => "compact",
                _ => "expanded",
            };
            state.pending_control_commands.push(Cmd::SettingsUpdate {
                key: "sidebar_mode".to_owned(),
                value: val.to_owned(),
            });
            true
        }
        "Split Pane" => {
            let _ = state.split_active_tab(SplitAxis::Horizontal, "about:blank");
            state
                .pending_control_commands
                .push(Cmd::ToggleSplitPane { window_id: 1 });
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
    }
}

fn execute_palette_tab(state: &mut ShellState, entry: &PaletteEntry) -> bool {
    let target = state.profiles.iter().find_map(|profile| {
        profile.workspaces.iter().find_map(|ws| {
            ws.tabs
                .iter()
                .find(|tab| match entry.tab_id {
                    Some(tid) => tab.tab_id == tid,
                    None => tab.title == entry.label && tab.url == entry.detail,
                })
                .map(|tab| (profile.meta.id.clone(), ws.id.clone(), tab.tab_id))
        })
    });
    let Some((profile_id, workspace_id, tab_id)) = target else {
        return false;
    };
    let ok = state
        .switch_to(&profile_id, &workspace_id, Some(tab_id))
        .is_ok();
    if ok {
        state
            .pending_control_commands
            .push(axp_browser_proto::ShellControlCommand::ActivateTab { tab_id });
    }
    ok
}

fn execute_palette_profile(state: &mut ShellState, entry: &PaletteEntry) -> bool {
    let target = state
        .profiles
        .iter()
        .find(|profile| profile.meta.display_name == entry.label && profile.meta.id == entry.detail)
        .and_then(|profile| {
            let ws = profile
                .workspaces
                .iter()
                .find(|w| w.id == profile.active_workspace_id)
                .or_else(|| profile.workspaces.first())?;
            Some((profile.meta.id.clone(), ws.id.clone(), ws.active_tab_id))
        });
    let Some((profile_id, workspace_id, tab_id)) = target else {
        return false;
    };
    let ok = state.switch_to(&profile_id, &workspace_id, tab_id).is_ok();
    if ok {
        state.pending_control_commands.push(
            axp_browser_proto::ShellControlCommand::SwitchWorkspace {
                profile_id,
                workspace_id,
                tab_id,
            },
        );
    }
    ok
}

fn match_rank(needle: &str, label: &str, detail: &str) -> Option<u8> {
    let label_lower = label.to_ascii_lowercase();
    let detail_lower = detail.to_ascii_lowercase();
    if label_lower == needle {
        Some(0)
    } else if label_lower.starts_with(needle) {
        Some(1)
    } else if label_lower.contains(needle) {
        Some(2)
    } else if detail_lower == needle {
        Some(3)
    } else if detail_lower.starts_with(needle) {
        Some(4)
    } else if detail_lower.contains(needle) {
        Some(5)
    } else if CommandPalette::fuzzy_matches(needle, label)
        || CommandPalette::fuzzy_matches(needle, detail)
    {
        Some(6)
    } else {
        None
    }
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
