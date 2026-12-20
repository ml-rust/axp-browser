//! Command palette overlay state and case-insensitive fuzzy matcher.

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
