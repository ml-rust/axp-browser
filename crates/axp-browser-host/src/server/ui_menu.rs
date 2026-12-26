//! Canonical browser menu definitions and keyboard shortcut mappings for `browser.ui.*`.

use axp_browser_ui::UiCommand;
use serde::{Deserialize, Serialize};

/// Canonical browser menu entry exposed via `browser.ui.menu_list` and `browser.ui.menu_invoke`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MenuEntry {
    /// Stable menu entry identifier (e.g., `"new_tab"`, `"file.new_tab"`).
    pub id: String,
    /// Top-level menu group label (e.g., `"Browser"`, `"File"`, `"View"`).
    pub menu: String,
    /// User-facing menu item label.
    pub label: String,
    /// Canonical [`UiCommand`] name invoked by this entry.
    pub command: String,
    /// Optional keyboard shortcut string.
    pub shortcut: Option<String>,
    /// Whether this menu item is currently enabled.
    pub enabled: bool,
}

struct MenuRow {
    id: &'static str,
    menu: &'static str,
    label: &'static str,
    command: &'static str,
    shortcut: Option<&'static str>,
    enabled: bool,
}

fn to_menu_entry(row: MenuRow) -> MenuEntry {
    MenuEntry {
        id: row.id.to_owned(),
        menu: row.menu.to_owned(),
        label: row.label.to_owned(),
        command: row.command.to_owned(),
        shortcut: row.shortcut.map(str::to_owned),
        enabled: row.enabled,
    }
}

const BROWSER_MENU_ROWS: [MenuRow; 14] = [
    MenuRow {
        id: "new_tab",
        menu: "Browser",
        label: "New Tab",
        command: "tabs.create",
        shortcut: Some("Ctrl+T"),
        enabled: true,
    },
    MenuRow {
        id: "new_window",
        menu: "Browser",
        label: "New Window",
        command: "window.create",
        shortcut: Some("Ctrl+N"),
        enabled: true,
    },
    MenuRow {
        id: "private_window",
        menu: "Browser",
        label: "New Private Window",
        command: "window.create_private",
        shortcut: Some("Ctrl+Shift+N"),
        enabled: true,
    },
    MenuRow {
        id: "history",
        menu: "Browser",
        label: "History",
        command: "app.open_internal",
        shortcut: Some("Ctrl+H"),
        enabled: true,
    },
    MenuRow {
        id: "downloads",
        menu: "Browser",
        label: "Downloads",
        command: "app.open_internal",
        shortcut: Some("Ctrl+J"),
        enabled: true,
    },
    MenuRow {
        id: "bookmarks",
        menu: "Browser",
        label: "Bookmarks",
        command: "app.open_internal",
        shortcut: Some("Ctrl+Shift+O"),
        enabled: true,
    },
    MenuRow {
        id: "extensions",
        menu: "Browser",
        label: "Extensions",
        command: "app.open_internal",
        shortcut: None,
        enabled: true,
    },
    MenuRow {
        id: "zoom_in",
        menu: "Browser",
        label: "Zoom In",
        command: "ui.zoom.in",
        shortcut: Some("Ctrl++"),
        enabled: true,
    },
    MenuRow {
        id: "zoom_out",
        menu: "Browser",
        label: "Zoom Out",
        command: "ui.zoom.out",
        shortcut: Some("Ctrl+-"),
        enabled: true,
    },
    MenuRow {
        id: "zoom_reset",
        menu: "Browser",
        label: "Actual Size",
        command: "ui.zoom.reset",
        shortcut: Some("Ctrl+0"),
        enabled: true,
    },
    MenuRow {
        id: "find_in_page",
        menu: "Browser",
        label: "Find in Page",
        command: "ui.find_in_page",
        shortcut: Some("Ctrl+F"),
        enabled: true,
    },
    MenuRow {
        id: "devtools",
        menu: "Browser",
        label: "Developer Tools",
        command: "devtools.focus",
        shortcut: Some("F12"),
        enabled: true,
    },
    MenuRow {
        id: "settings",
        menu: "Browser",
        label: "Settings",
        command: "app.open_internal",
        shortcut: Some("Ctrl+,"),
        enabled: true,
    },
    MenuRow {
        id: "about",
        menu: "Browser",
        label: "About",
        command: "app.open_internal",
        shortcut: None,
        enabled: true,
    },
];

/// Return all canonical browser menu entries backed by [`UiCommand`].
#[must_use]
pub(crate) fn build_menu_entries(agent_active: bool) -> Vec<MenuEntry> {
    let mut entries: Vec<MenuEntry> = BROWSER_MENU_ROWS.into_iter().map(to_menu_entry).collect();
    let legacy_rows = [
        MenuRow {
            id: "file.new_tab",
            menu: "File",
            label: "New Tab",
            command: "tabs.create",
            shortcut: Some("Ctrl+T"),
            enabled: true,
        },
        MenuRow {
            id: "view.toggle_theme",
            menu: "View",
            label: "Toggle Theme",
            command: "ui.theme.toggle",
            shortcut: Some("Ctrl+Shift+D"),
            enabled: true,
        },
        MenuRow {
            id: "view.toggle_sidebar",
            menu: "View",
            label: "Toggle Sidebar",
            command: "ui.sidebar.toggle_mode",
            shortcut: Some("Ctrl+Shift+B"),
            enabled: true,
        },
        MenuRow {
            id: "view.toggle_devtools",
            menu: "View",
            label: "Toggle DevTools",
            command: "devtools.focus",
            shortcut: Some("Ctrl+Shift+I"),
            enabled: true,
        },
        MenuRow {
            id: "profile.toggle_switcher",
            menu: "Profile",
            label: "Toggle Switcher",
            command: "ui.profile_switcher.toggle",
            shortcut: None,
            enabled: true,
        },
        MenuRow {
            id: "control.human_takeover",
            menu: "Control",
            label: "Human Takeover",
            command: "control.takeover_human",
            shortcut: None,
            enabled: agent_active,
        },
    ];
    entries.extend(legacy_rows.into_iter().map(to_menu_entry));
    entries
}

/// Resolve a canonical menu entry identifier to its [`UiCommand`].
#[must_use]
pub(crate) fn command_for_menu_id(menu_id: &str) -> Option<UiCommand> {
    let open = |page: &str| {
        Some(UiCommand::AppOpenInternal {
            page: page.to_owned(),
        })
    };
    match menu_id {
        "new_tab" | "file.new_tab" => Some(UiCommand::TabsCreate),
        "new_window" => Some(UiCommand::WindowCreate { private: false }),
        "private_window" => Some(UiCommand::WindowCreate { private: true }),
        "history" => open("history"),
        "downloads" => open("downloads"),
        "bookmarks" => open("bookmarks"),
        "extensions" => open("extensions"),
        "zoom_in" => Some(UiCommand::UiZoomIn),
        "zoom_out" => Some(UiCommand::UiZoomOut),
        "zoom_reset" => Some(UiCommand::UiZoomReset),
        "find_in_page" => Some(UiCommand::UiFindInPage),
        "devtools" | "view.toggle_devtools" => Some(UiCommand::DevToolsFocus),
        "settings" => open("settings"),
        "about" => open("about"),
        "view.toggle_theme" => Some(UiCommand::UiThemeToggle),
        "view.toggle_sidebar" => Some(UiCommand::UiSidebarToggleMode),
        "profile.toggle_switcher" => Some(UiCommand::UiProfileSwitcherToggle),
        "control.human_takeover" => Some(UiCommand::ControlTakeoverHuman),
        _ => None,
    }
}

/// Resolve a normalized keyboard shortcut string to its canonical [`UiCommand`].
#[must_use]
pub(crate) fn command_for_shortcut(shortcut: &str) -> Option<UiCommand> {
    let normalized = shortcut.trim().to_ascii_lowercase();
    match normalized.as_str() {
        "ctrl+t" => Some(UiCommand::TabsCreate),
        "ctrl+shift+i" | "f12" => Some(UiCommand::DevToolsFocus),
        "ctrl+l" => Some(UiCommand::OmniboxFocus),
        "ctrl+shift+b" | "ctrl+shift+s" => Some(UiCommand::UiSidebarToggleMode),
        "alt+home" => Some(UiCommand::TabsNavigateHome),
        "alt+left" => Some(UiCommand::NavBack),
        "alt+right" => Some(UiCommand::NavForward),
        "ctrl+r" => Some(UiCommand::NavReload),
        "ctrl+f" => Some(UiCommand::UiFindInPage),
        "ctrl++" | "ctrl+=" => Some(UiCommand::UiZoomIn),
        "ctrl+-" => Some(UiCommand::UiZoomOut),
        "ctrl+0" => Some(UiCommand::UiZoomReset),
        "ctrl+shift+d" => Some(UiCommand::UiThemeToggle),
        "ctrl+," => Some(UiCommand::AppOpenInternal {
            page: "settings".to_owned(),
        }),
        _ => None,
    }
}
