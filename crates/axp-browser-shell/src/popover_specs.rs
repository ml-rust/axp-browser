//! Declarative popover menu row tables and live [`ShellState`]-bound lookup specs.

use crate::model::ShellState;
use crate::popovers::{DynamicMenuRowKind, DynamicMenuSpec, MenuRowKind, MenuSpec};
use crate::shell::icons::UiIcon;

const fn act(
    icon: UiIcon,
    label: &'static str,
    target: &'static str,
    shortcut: Option<&'static str>,
) -> MenuRowKind {
    MenuRowKind::Action {
        icon,
        label,
        target,
        shortcut,
        submenu: false,
    }
}

const fn sub(icon: UiIcon, label: &'static str, target: &'static str) -> MenuRowKind {
    MenuRowKind::Action {
        icon,
        label,
        target,
        shortcut: None,
        submenu: true,
    }
}

fn dyn_act(
    icon: UiIcon,
    label: impl Into<String>,
    target: impl Into<String>,
    shortcut: Option<&str>,
) -> DynamicMenuRowKind {
    DynamicMenuRowKind::Action {
        icon,
        label: label.into(),
        target: target.into(),
        shortcut: shortcut.map(str::to_owned),
        submenu: false,
    }
}

fn dyn_row(
    icon: UiIcon,
    label: impl Into<String>,
    target: impl Into<String>,
) -> DynamicMenuRowKind {
    dyn_act(icon, label, target, None)
}

const SEP: MenuRowKind = MenuRowKind::Separator;

const PROFILE_ROWS: &[MenuRowKind] = &[
    act(UiIcon::NewTab, "Create profile", "create-profile", None),
    act(UiIcon::Settings, "Manage profiles", "profiles", None),
];

const SPACE_ROWS: &[MenuRowKind] = &[
    act(UiIcon::NewTab, "New space", "create-space", None),
    act(UiIcon::Settings, "Manage spaces", "spaces", None),
];

const MOVE_ROWS: &[MenuRowKind] = &[act(UiIcon::NewTab, "New space", "create-space", None)];

const PROFILEKEY_ROWS: &[MenuRowKind] = &[act(UiIcon::Users, "Manage profiles", "profiles", None)];

const ROUTING_ROWS: &[MenuRowKind] = &[act(UiIcon::Settings, "Link rules", "routes", None)];

const MENU_ROWS: &[MenuRowKind] = &[
    act(UiIcon::NewTab, "New tab", "new", Some("Ctrl T")),
    act(UiIcon::AppWindow, "New window", "home", None),
    act(UiIcon::Moon, "Private window", "private", None),
    SEP,
    sub(UiIcon::Clock, "History", "history-pop"),
    act(UiIcon::Download, "Downloads", "downloads", None),
    sub(UiIcon::Star, "Bookmarks", "bookmark-menu"),
    act(UiIcon::Puzzle, "Extensions", "extensions-pop", None),
    sub(UiIcon::ZoomIn, "Zoom", "zoom"),
    act(UiIcon::FileText, "Print", "print", None),
    act(UiIcon::Search, "Find in page", "find", Some("Ctrl F")),
    SEP,
    sub(UiIcon::Layers, "More tools", "submenu"),
    act(UiIcon::Settings, "Settings", "general", None),
    act(UiIcon::Info, "About browsr", "about", None),
];

const TAB_MENU_ROWS: &[MenuRowKind] = &[
    act(UiIcon::Reload, "Reload", "reload", None),
    act(UiIcon::FileText, "Duplicate", "duplicate", None),
    act(UiIcon::Pin, "Toggle pin", "pin", None),
    act(UiIcon::Close, "Mute tab", "mute", None),
    act(UiIcon::SplitPane, "Open in split", "split", None),
    sub(UiIcon::FolderOpen, "Move to space", "move"),
    act(UiIcon::FolderOpen, "Group tabs", "create-group", None),
    SEP,
    act(UiIcon::Close, "Close tab", "close-tab", None),
];

const PAGE_MENU_ROWS: &[MenuRowKind] = &[
    act(UiIcon::Back, "Back", "back", None),
    act(UiIcon::Reload, "Reload", "reload", None),
    act(UiIcon::Star, "Bookmark page", "bookmark", None),
    act(UiIcon::Download, "Save page", "save", None),
    act(UiIcon::FileText, "Print", "print", None),
    act(UiIcon::Globe, "Translate", "translate", None),
    act(UiIcon::FileText, "View source", "sources", None),
    act(UiIcon::SlidersHorizontal, "Inspect", "elements", None),
];

const LINK_MENU_ROWS: &[MenuRowKind] = &[
    act(UiIcon::NewTab, "Open in new tab", "new", None),
    act(UiIcon::SplitPane, "Open beside", "split", None),
    act(UiIcon::Search, "Peek", "peek", None),
    act(UiIcon::FolderOpen, "Open in space", "move", None),
    act(UiIcon::Download, "Save link as...", "download", None),
    act(UiIcon::Globe, "Copy link address", "copy", None),
];

const IMAGE_MENU_ROWS: &[MenuRowKind] = &[
    act(UiIcon::Camera, "Open image", "article", None),
    act(UiIcon::FileText, "Copy image", "copy", None),
    act(UiIcon::Globe, "Copy image address", "copy", None),
    act(UiIcon::Download, "Save image as...", "download", None),
    act(UiIcon::SlidersHorizontal, "Inspect image", "elements", None),
];

const VIDEO_MENU_ROWS: &[MenuRowKind] = &[
    act(UiIcon::Activity, "Play or pause", "media", None),
    act(UiIcon::Close, "Mute", "mute", None),
    act(UiIcon::LayoutGrid, "Picture in picture", "pip", None),
    act(UiIcon::LayoutGrid, "Fullscreen", "fullscreen", None),
    act(UiIcon::FileText, "Copy video URL", "copy", None),
];

const SELECTION_ROWS: &[MenuRowKind] = &[
    act(UiIcon::FileText, "Copy", "copy", Some("Ctrl C")),
    act(UiIcon::Search, "Search selection", "suggest", None),
    act(UiIcon::Globe, "Translate selection", "translate", None),
    act(UiIcon::Globe, "Share text", "share", None),
];

const BOOKMARK_MENU_ROWS: &[MenuRowKind] = &[
    act(UiIcon::Star, "Bookmark this page", "bookmark", None),
    act(UiIcon::SidebarToggle, "Bookmarks bar", "bookbar", None),
    act(UiIcon::BookOpen, "All bookmarks", "bookmarks", None),
];

const FOLDER_MENU_ROWS: &[MenuRowKind] =
    &[act(UiIcon::BookOpen, "All bookmarks", "bookmarks", None)];

const HISTORY_POP_ROWS: &[MenuRowKind] = &[
    act(UiIcon::Reload, "Reopen closed tab", "restore", None),
    act(UiIcon::Activity, "All history", "history", None),
];

const DOWNLOADS_POP_ROWS: &[MenuRowKind] = &[
    act(UiIcon::Download, "No recent downloads", "downloads", None),
    act(UiIcon::FolderOpen, "Show downloads", "downloads", None),
];

const EXTENSIONS_POP_ROWS: &[MenuRowKind] = &[
    act(
        UiIcon::Puzzle,
        "No extensions installed",
        "extensions",
        None,
    ),
    act(UiIcon::Settings, "Manage extensions", "extensions", None),
];

const ZOOM_ROWS: &[MenuRowKind] = &[
    act(UiIcon::Close, "Zoom out", "smaller", Some("Ctrl -")),
    act(UiIcon::NewTab, "Zoom in", "larger", Some("Ctrl +")),
    act(UiIcon::Reload, "Reset to 100%", "resetzoom", None),
    act(UiIcon::LayoutGrid, "Fullscreen", "fullscreen", None),
];

const PERMISSION_ROWS: &[MenuRowKind] = &[
    act(UiIcon::Camera, "Allow this time", "allow", None),
    act(UiIcon::Activity, "Ask next time", "dismiss", None),
    act(UiIcon::ShieldOutline, "Block for this site", "deny", None),
];

const AUTOFILL_ROWS: &[MenuRowKind] = &[
    act(
        UiIcon::SlidersHorizontal,
        "No saved sign-ins",
        "passwords",
        None,
    ),
    act(UiIcon::Settings, "Password manager", "passwords", None),
];

const TRANSLATE_ROWS: &[MenuRowKind] = &[
    act(UiIcon::Globe, "Translate page", "translated", None),
    act(UiIcon::Globe, "Choose language", "languages", None),
    act(UiIcon::Close, "Never for this site", "dismiss", None),
];

const SHARE_ROWS: &[MenuRowKind] = &[
    act(UiIcon::FileText, "Copy address", "copy", None),
    act(UiIcon::FileText, "Email link", "share-mail", None),
    act(UiIcon::LayoutGrid, "Send to device", "devices", None),
    act(
        UiIcon::SidebarToggle,
        "System share sheet",
        "system-share",
        None,
    ),
];

const SUBMENU_ROWS: &[MenuRowKind] = &[
    act(UiIcon::FileText, "Developer tools", "network", Some("F12")),
    act(UiIcon::Activity, "Task manager", "tasks", None),
    act(UiIcon::Camera, "Capture region", "capture", None),
    act(
        UiIcon::SlidersHorizontal,
        "Keyboard shortcuts",
        "shortcuts",
        None,
    ),
    act(UiIcon::Puzzle, "Agent sessions", "sessions-axp", None),
];

const IDENTITY_ROWS: &[MenuRowKind] = &[
    act(UiIcon::Shield, "Connection details", "certificate", None),
    act(
        UiIcon::ShieldOutline,
        "Site permissions",
        "permissions",
        None,
    ),
    act(
        UiIcon::Globe,
        "Cookies and site data",
        "storage-settings",
        None,
    ),
    act(UiIcon::Settings, "Permission history", "audit", None),
];

const TAB_HOVER_ROWS: &[MenuRowKind] = &[act(
    UiIcon::Activity,
    "Tab memory and performance",
    "performance-settings",
    None,
)];

const TOOLTIP_ROWS: &[MenuRowKind] = &[act(
    UiIcon::FileText,
    "Copy URL",
    "copy",
    Some("Ctrl Shift C"),
)];

const WINDOW_MENU_ROWS: &[MenuRowKind] = &[
    act(UiIcon::SidebarToggle, "Toggle sidebar", "toggle-side", None),
    act(UiIcon::LayoutGrid, "Tab overview", "overview", None),
    act(UiIcon::LayoutGrid, "Enter fullscreen", "fullscreen", None),
    act(UiIcon::Settings, "Appearance", "appearance", None),
];

const SEARCH_OPTIONS_ROWS: &[MenuRowKind] = &[
    act(UiIcon::Search, "DuckDuckGo", "use0", None),
    act(UiIcon::Globe, "Google", "use1", None),
    act(UiIcon::Globe, "Brave Search", "use2", None),
    act(UiIcon::Settings, "Manage engines", "engines", None),
];

const DEV_CONTEXT_ROWS: &[MenuRowKind] = &[
    act(UiIcon::FileText, "Copy URL", "copy", None),
    act(UiIcon::FileText, "Copy as fetch", "copy", None),
    act(UiIcon::Download, "Save HAR", "har", None),
    act(UiIcon::Search, "Filter by origin", "network", None),
    act(UiIcon::Activity, "Show timing", "timing", None),
];

const AGENT_POP_ROWS: &[MenuRowKind] = &[
    act(UiIcon::Activity, "Pause", "paused", None),
    act(UiIcon::ShieldOutline, "Take over", "takeover", None),
    act(UiIcon::Activity, "View activity", "activity-log", None),
    act(UiIcon::Close, "Disconnect", "disconnect", None),
];

/// Complete list of all popover and menu IDs defined in `map.js`.
pub const POPOVER_MENU_IDS: &[&str] = &[
    "profile",
    "space",
    "move",
    "profilekey",
    "routing",
    "menu",
    "tab-menu",
    "page-menu",
    "link-menu",
    "image-menu",
    "video-menu",
    "selection",
    "bookmark-menu",
    "folder-menu",
    "history-pop",
    "downloads-pop",
    "extensions-pop",
    "zoom",
    "permission",
    "autofill",
    "translate",
    "share",
    "submenu",
    "identity",
    "tab-hover",
    "tooltip",
    "window-menu",
    "search-options",
    "dev-context",
    "agent-pop",
];

/// Resolve a static [`MenuSpec`] by its identifier.
#[must_use]
pub fn menu_spec(id: &str) -> Option<MenuSpec> {
    let (canonical, title, rows) = match id {
        "profile" => ("profile", "Switch profile", PROFILE_ROWS),
        "space" => ("space", "Switch space", SPACE_ROWS),
        "move" => ("move", "Move tab to", MOVE_ROWS),
        "profilekey" => ("profilekey", "Quick switch profiles", PROFILEKEY_ROWS),
        "routing" => ("routing", "Open link in...", ROUTING_ROWS),
        "menu" => ("menu", "Browser menu", MENU_ROWS),
        "tab-menu" => ("tab-menu", "Tab options", TAB_MENU_ROWS),
        "page-menu" => ("page-menu", "Page options", PAGE_MENU_ROWS),
        "link-menu" => ("link-menu", "Link options", LINK_MENU_ROWS),
        "image-menu" => ("image-menu", "Image options", IMAGE_MENU_ROWS),
        "video-menu" => ("video-menu", "Video options", VIDEO_MENU_ROWS),
        "selection" => ("selection", "Selected text", SELECTION_ROWS),
        "bookmark-menu" => ("bookmark-menu", "Bookmarks", BOOKMARK_MENU_ROWS),
        "folder-menu" => ("folder-menu", "Bookmarks", FOLDER_MENU_ROWS),
        "history-pop" => ("history-pop", "Recently visited", HISTORY_POP_ROWS),
        "downloads-pop" => ("downloads-pop", "Recent downloads", DOWNLOADS_POP_ROWS),
        "extensions-pop" => ("extensions-pop", "Extensions", EXTENSIONS_POP_ROWS),
        "zoom" => ("zoom", "Page zoom", ZOOM_ROWS),
        "permission" => ("permission", "Site permission", PERMISSION_ROWS),
        "autofill" => ("autofill", "Saved sign-ins", AUTOFILL_ROWS),
        "translate" => ("translate", "Translate this page?", TRANSLATE_ROWS),
        "share" => ("share", "Share this page", SHARE_ROWS),
        "submenu" => ("submenu", "More tools", SUBMENU_ROWS),
        "identity" => ("identity", "Site information", IDENTITY_ROWS),
        "tab-hover" => ("tab-hover", "Current tab", TAB_HOVER_ROWS),
        "tooltip" => ("tooltip", "Copy page address", TOOLTIP_ROWS),
        "window-menu" => ("window-menu", "Window", WINDOW_MENU_ROWS),
        "search-options" => ("search-options", "Search engine", SEARCH_OPTIONS_ROWS),
        "dev-context" => ("dev-context", "Request actions", DEV_CONTEXT_ROWS),
        "agent-pop" => ("agent-pop", "Agent connected", AGENT_POP_ROWS),
        _ => return None,
    };
    Some(MenuSpec {
        id: canonical,
        title,
        rows,
    })
}

/// Resolve a live [`DynamicMenuSpec`] bound to authoritative [`ShellState`].
#[must_use]
pub fn menu_spec_for_state(id: &str, state: &ShellState) -> Option<DynamicMenuSpec> {
    match id {
        "extensions-pop" => Some(build_extensions_pop(state)),
        "bookmark-menu" => Some(build_bookmark_pop(state)),
        "folder-menu" => Some(build_folder_pop(state)),
        "profile" => Some(build_profile_pop(state)),
        "profilekey" => Some(build_profilekey_pop(state)),
        "routing" => Some(build_routing_pop(state)),
        "space" => Some(build_space_pop(state, false)),
        "move" => Some(build_space_pop(state, true)),
        "history-pop" => Some(build_history_pop(state)),
        "downloads-pop" => Some(build_downloads_pop(state)),
        "autofill" => Some(build_autofill_pop(state)),
        "identity" => Some(build_identity_pop(state)),
        "tab-hover" => Some(build_tab_hover_pop(state)),
        "permission" => Some(build_permission_pop(state)),
        _ => menu_spec(id).map(DynamicMenuSpec::from_static),
    }
}

fn build_extensions_pop(state: &ShellState) -> DynamicMenuSpec {
    let mut rows = Vec::new();
    if state.extensions.is_empty() {
        rows.push(dyn_act(
            UiIcon::Puzzle,
            "No extensions installed",
            "extensions",
            None,
        ));
    } else {
        for (idx, ext) in state.extensions.iter().take(8).enumerate() {
            let icon = if ext.enabled {
                UiIcon::Check
            } else {
                UiIcon::Puzzle
            };
            let label = if ext.enabled {
                ext.name.clone()
            } else {
                format!("{} (Disabled)", ext.name)
            };
            rows.push(dyn_act(icon, label, format!("ext-toggle:{idx}"), None));
        }
    }
    rows.push(DynamicMenuRowKind::Separator);
    rows.push(dyn_act(
        UiIcon::Settings,
        "Manage extensions",
        "extensions",
        None,
    ));
    DynamicMenuSpec {
        id: "extensions-pop",
        title: "Extensions".to_owned(),
        rows,
    }
}

fn build_bookmark_pop(state: &ShellState) -> DynamicMenuSpec {
    let active_url = state.active_tab().map(|t| t.url.as_str()).unwrap_or("");
    let is_bookmarked =
        !active_url.is_empty() && state.bookmarks.iter().any(|b| b.url == active_url);
    let mut rows = Vec::new();
    if is_bookmarked {
        rows.push(dyn_act(UiIcon::Star, "Edit bookmark", "bookmark", None));
        rows.push(dyn_act(
            UiIcon::Close,
            "Remove bookmark",
            "remove-bookmark",
            None,
        ));
    } else {
        rows.push(dyn_act(
            UiIcon::Star,
            "Bookmark this page",
            "add-bookmark",
            None,
        ));
    }
    rows.push(dyn_act(
        UiIcon::SidebarToggle,
        "Bookmarks bar",
        "bookbar",
        None,
    ));
    rows.push(dyn_act(
        UiIcon::BookOpen,
        "All bookmarks",
        "bookmarks",
        None,
    ));
    rows.push(DynamicMenuRowKind::Separator);
    if state.bookmarks.is_empty() {
        rows.push(dyn_act(
            UiIcon::BookOpen,
            "No bookmarks saved",
            "bookmarks",
            None,
        ));
    } else {
        for bm in state.bookmarks.iter().take(8) {
            let label = if bm.title.is_empty() {
                bm.url.clone()
            } else {
                bm.title.clone()
            };
            rows.push(dyn_act(
                UiIcon::Star,
                label,
                format!("open-url:{}", bm.url),
                None,
            ));
        }
    }
    DynamicMenuSpec {
        id: "bookmark-menu",
        title: "Bookmarks".to_owned(),
        rows,
    }
}

fn build_folder_pop(state: &ShellState) -> DynamicMenuSpec {
    let mut rows = Vec::new();
    if state.bookmarks.is_empty() {
        rows.push(dyn_act(
            UiIcon::BookOpen,
            "No bookmarks saved",
            "bookmarks",
            None,
        ));
    } else {
        for bm in state.bookmarks.iter().take(8) {
            let label = if bm.title.is_empty() {
                bm.url.clone()
            } else {
                bm.title.clone()
            };
            rows.push(dyn_act(
                UiIcon::Star,
                label,
                format!("open-url:{}", bm.url),
                None,
            ));
        }
    }
    DynamicMenuSpec {
        id: "folder-menu",
        title: "Bookmarks".to_owned(),
        rows,
    }
}

fn build_profile_pop(state: &ShellState) -> DynamicMenuSpec {
    let mut rows = Vec::new();
    for (idx, p) in state.profiles.iter().enumerate() {
        let icon = if p.meta.id == state.active_profile_id {
            UiIcon::Check
        } else {
            UiIcon::Users
        };
        rows.push(dyn_act(
            icon,
            p.meta.display_name.clone(),
            format!("profile{idx}"),
            None,
        ));
    }
    rows.push(DynamicMenuRowKind::Separator);
    rows.push(dyn_act(
        UiIcon::NewTab,
        "Create profile",
        "create-profile",
        None,
    ));
    rows.push(dyn_act(
        UiIcon::Settings,
        "Manage profiles",
        "profiles",
        None,
    ));
    DynamicMenuSpec {
        id: "profile",
        title: "Switch profile".to_owned(),
        rows,
    }
}

fn build_profilekey_pop(state: &ShellState) -> DynamicMenuSpec {
    let mut rows = Vec::new();
    for (idx, p) in state.profiles.iter().take(9).enumerate() {
        let sc = format!("Alt {}", idx + 1);
        rows.push(dyn_act(
            UiIcon::Users,
            p.meta.display_name.clone(),
            format!("profile{idx}"),
            Some(&sc),
        ));
    }
    if rows.is_empty() {
        rows.push(dyn_act(
            UiIcon::Settings,
            "Manage profiles",
            "profiles",
            None,
        ));
    }
    DynamicMenuSpec {
        id: "profilekey",
        title: "Quick switch profiles".to_owned(),
        rows,
    }
}

fn build_routing_pop(state: &ShellState) -> DynamicMenuSpec {
    let mut rows: Vec<DynamicMenuRowKind> = state
        .profiles
        .iter()
        .enumerate()
        .map(|(idx, p)| dyn_row(UiIcon::Users, &p.meta.display_name, format!("profile{idx}")))
        .collect();
    rows.push(DynamicMenuRowKind::Separator);
    rows.push(dyn_row(UiIcon::Settings, "Link rules", "routes"));
    DynamicMenuSpec {
        id: "routing",
        title: "Open link in...".to_owned(),
        rows,
    }
}

fn build_space_pop(state: &ShellState, is_move: bool) -> DynamicMenuSpec {
    let mut rows = Vec::new();
    let prefix = if is_move { "move" } else { "space" };
    if let Some(profile) = state.active_profile() {
        for (idx, ws) in profile.workspaces.iter().enumerate() {
            let icon = if !is_move && ws.id == profile.active_workspace_id {
                UiIcon::Check
            } else {
                UiIcon::Layers
            };
            rows.push(dyn_row(icon, &ws.name, format!("{prefix}{idx}")));
        }
    }
    rows.push(DynamicMenuRowKind::Separator);
    rows.push(dyn_row(UiIcon::NewTab, "New space", "create-space"));
    if !is_move {
        rows.push(dyn_row(UiIcon::Settings, "Manage spaces", "spaces"));
    }
    DynamicMenuSpec {
        id: if is_move { "move" } else { "space" },
        title: if is_move {
            "Move tab to"
        } else {
            "Switch space"
        }
        .to_owned(),
        rows,
    }
}

fn build_history_pop(state: &ShellState) -> DynamicMenuSpec {
    let mut rows = vec![dyn_row(UiIcon::Reload, "Reopen closed tab", "restore")];
    for entry in state.history.iter().rev().take(6) {
        let label = if entry.title.is_empty() {
            &entry.url
        } else {
            &entry.title
        };
        rows.push(dyn_row(
            UiIcon::Clock,
            label,
            format!("open-url:{}", entry.url),
        ));
    }
    rows.push(dyn_row(UiIcon::Activity, "All history", "history"));
    DynamicMenuSpec {
        id: "history-pop",
        title: "Recently visited".to_owned(),
        rows,
    }
}

fn build_downloads_pop(state: &ShellState) -> DynamicMenuSpec {
    let mut rows = Vec::new();
    if state.downloads.is_empty() {
        rows.push(dyn_row(
            UiIcon::Download,
            "No recent downloads",
            "downloads",
        ));
    } else {
        for dl in state.downloads.iter().rev().take(6) {
            rows.push(dyn_row(
                UiIcon::FileText,
                format!("{} ({})", dl.filename, dl.status),
                "downloads",
            ));
        }
    }
    rows.push(dyn_row(UiIcon::FolderOpen, "Show downloads", "downloads"));
    DynamicMenuSpec {
        id: "downloads-pop",
        title: "Recent downloads".to_owned(),
        rows,
    }
}

fn build_autofill_pop(state: &ShellState) -> DynamicMenuSpec {
    let mut rows = Vec::new();
    if state.saved_logins.is_empty() {
        rows.push(dyn_row(
            UiIcon::SlidersHorizontal,
            "No saved sign-ins",
            "passwords",
        ));
    } else {
        for login in state.saved_logins.iter().take(6) {
            rows.push(dyn_row(
                UiIcon::SlidersHorizontal,
                &login.username,
                "unlock",
            ));
        }
    }
    rows.push(dyn_row(UiIcon::Settings, "Password manager", "passwords"));
    DynamicMenuSpec {
        id: "autofill",
        title: "Saved sign-ins".to_owned(),
        rows,
    }
}

fn build_identity_pop(state: &ShellState) -> DynamicMenuSpec {
    let (title, conn_label, conn_icon) = if let Some(tab) = state.active_tab() {
        let rest = tab
            .url
            .split_once("://")
            .map_or(tab.url.as_str(), |(_, r)| r);
        let host = rest.split(['/', '?', '#']).next().unwrap_or(rest);
        let title = if host.is_empty() {
            tab.url.clone()
        } else {
            host.to_owned()
        };
        if tab.url.starts_with("browsr://") || tab.url.starts_with("axp://") {
            (title, "Internal browser page", UiIcon::Shield)
        } else if tab.tls_secure {
            (title, "Connection is secure", UiIcon::Shield)
        } else {
            (title, "Connection is not secure", UiIcon::ShieldOutline)
        }
    } else {
        ("Current page".to_owned(), "No active page", UiIcon::Globe)
    };
    DynamicMenuSpec {
        id: "identity",
        title,
        rows: vec![
            dyn_row(conn_icon, conn_label, "certificate"),
            dyn_row(UiIcon::ShieldOutline, "Site permissions", "permissions"),
            dyn_row(UiIcon::Globe, "Cookies and site data", "storage-settings"),
            dyn_row(UiIcon::Settings, "Permission history", "audit"),
        ],
    }
}

fn build_tab_hover_pop(state: &ShellState) -> DynamicMenuSpec {
    let (title, url_label) = if let Some(tab) = state.active_tab() {
        let title = if tab.title.is_empty() {
            &tab.url
        } else {
            &tab.title
        };
        (title.to_owned(), tab.url.clone())
    } else {
        ("Current tab".to_owned(), "No active tab".to_owned())
    };
    let ws_name = state.active_workspace().map_or("Main", |w| w.name.as_str());
    DynamicMenuSpec {
        id: "tab-hover",
        title,
        rows: vec![
            dyn_row(UiIcon::Globe, url_label, "dismiss"),
            dyn_row(
                UiIcon::Layers,
                format!("Space: {ws_name}"),
                "performance-settings",
            ),
        ],
    }
}

fn build_permission_pop(state: &ShellState) -> DynamicMenuSpec {
    let title = state
        .active_workspace()
        .and_then(|w| w.active_tab_id)
        .and_then(|tid| state.permissions.active_for_tab(tid))
        .map_or_else(
            || "Site permission".to_owned(),
            |p| format!("Allow {:?} access?", p.kind),
        );
    DynamicMenuSpec {
        id: "permission",
        title,
        rows: vec![
            dyn_row(UiIcon::Camera, "Allow this time", "allow"),
            dyn_row(UiIcon::Activity, "Ask next time", "dismiss"),
            dyn_row(UiIcon::ShieldOutline, "Block for this site", "deny"),
        ],
    }
}
