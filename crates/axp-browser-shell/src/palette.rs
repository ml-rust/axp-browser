//! Command palette overlay state and case-insensitive fuzzy matcher.

use axp_browser_proto::{REPORT_SITE_URL, sanitize_report_url};

use crate::model::ShellState;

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
            state.active_tab().map(|t| t.url.as_str()),
            Some(REPORT_SITE_URL)
        );
    }
}
