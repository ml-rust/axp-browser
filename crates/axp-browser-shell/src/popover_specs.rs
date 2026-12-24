//! Declarative `map.js` popover menu row tables and lookup specs.

use crate::popovers::{MenuRowKind, MenuSpec};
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

const SEP: MenuRowKind = MenuRowKind::Separator;

const PROFILE_ROWS: &[MenuRowKind] = &[
    act(UiIcon::Check, "Personal", "profile0", None),
    act(UiIcon::Users, "Work", "profile1", None),
    act(UiIcon::Users, "Studio", "profile2", None),
    act(UiIcon::Users, "Guest window", "guest", None),
    act(UiIcon::Clock, "Temporary profile", "temporary", None),
    SEP,
    act(UiIcon::NewTab, "Create profile", "create-profile", None),
    act(UiIcon::Settings, "Manage profiles", "profiles", None),
];

const SPACE_ROWS: &[MenuRowKind] = &[
    act(UiIcon::Home, "Main", "space0", None),
    act(UiIcon::Mountain, "Travel", "space1", None),
    act(UiIcon::Camera, "Photos", "space2", None),
    act(UiIcon::BookOpen, "Reading", "space3", None),
    SEP,
    act(UiIcon::NewTab, "New space", "create-space", None),
    act(UiIcon::Settings, "Manage spaces", "spaces", None),
];

const MOVE_ROWS: &[MenuRowKind] = &[
    act(UiIcon::Home, "Main", "move0", None),
    act(UiIcon::Mountain, "Travel", "move1", None),
    act(UiIcon::Camera, "Photos", "move2", None),
    act(UiIcon::BookOpen, "Reading", "move3", None),
    act(UiIcon::NewTab, "New space", "create-space", None),
];

const PROFILEKEY_ROWS: &[MenuRowKind] = &[
    act(UiIcon::Home, "Personal", "profile0", Some("Alt 1")),
    act(UiIcon::SlidersHorizontal, "Work", "profile1", Some("Alt 2")),
    act(UiIcon::Star, "Studio", "profile2", Some("Alt 3")),
];

const ROUTING_ROWS: &[MenuRowKind] = &[
    act(UiIcon::SlidersHorizontal, "Work", "profile1", None),
    act(UiIcon::Home, "Personal", "profile0", None),
    act(UiIcon::ShieldOutline, "Guest", "guest", None),
    SEP,
    act(UiIcon::Settings, "Link rules", "routes", None),
];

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
    act(UiIcon::Star, "Edit bookmark", "bookmark", None),
    act(UiIcon::SidebarToggle, "Bookmarks bar", "bookbar", None),
    act(UiIcon::BookOpen, "All bookmarks", "bookmarks", None),
    SEP,
    sub(UiIcon::FolderOpen, "Travel", "folder-menu"),
    act(UiIcon::Mountain, "Alpine sunrise", "article", None),
];

const FOLDER_MENU_ROWS: &[MenuRowKind] = &[
    act(UiIcon::Mountain, "Lake route", "article", None),
    act(UiIcon::FileText, "Trip notes", "notes", None),
    act(UiIcon::NewTab, "Open all in split", "split", None),
];

const HISTORY_POP_ROWS: &[MenuRowKind] = &[
    act(UiIcon::Reload, "Reopen closed tab", "restore", None),
    act(UiIcon::Activity, "North shore trail", "article", None),
    act(UiIcon::Activity, "Trip notes", "notes", None),
    act(UiIcon::Activity, "All history", "history", None),
];

const DOWNLOADS_POP_ROWS: &[MenuRowKind] = &[
    act(
        UiIcon::FileText,
        "Trail guide.pdf (2.4 MB)",
        "downloads",
        None,
    ),
    act(UiIcon::Close, "Survey.zip (Failed)", "download-error", None),
    act(UiIcon::FolderOpen, "Show downloads", "downloads", None),
];

const EXTENSIONS_POP_ROWS: &[MenuRowKind] = &[
    act(
        UiIcon::ShieldOutline,
        "Tracker guard",
        "extension-detail",
        None,
    ),
    act(
        UiIcon::SlidersHorizontal,
        "Key ring",
        "extension-detail",
        None,
    ),
    act(UiIcon::Puzzle, "AXP exporter", "extension-detail", None),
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
        "alex@example.test",
        "unlock",
        None,
    ),
    act(
        UiIcon::SlidersHorizontal,
        "studio@example.test",
        "unlock",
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
    act(UiIcon::Shield, "Connection secure", "certificate", None),
    act(UiIcon::ShieldOutline, "Site controls", "permissions", None),
    act(
        UiIcon::Globe,
        "Site data (3.1 MB)",
        "storage-settings",
        None,
    ),
    act(UiIcon::Settings, "Permission history", "audit", None),
];

const TAB_HOVER_ROWS: &[MenuRowKind] = &[
    act(UiIcon::Activity, "Last used 4 min ago", "article", None),
    act(
        UiIcon::Activity,
        "47 MB (Sleeping)",
        "performance-settings",
        None,
    ),
];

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

/// Resolve a [`MenuSpec`] by its `map.js` identifier.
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
        "folder-menu" => ("folder-menu", "Travel", FOLDER_MENU_ROWS),
        "history-pop" => ("history-pop", "Recently visited", HISTORY_POP_ROWS),
        "downloads-pop" => ("downloads-pop", "Recent downloads", DOWNLOADS_POP_ROWS),
        "extensions-pop" => ("extensions-pop", "Extensions", EXTENSIONS_POP_ROWS),
        "zoom" => ("zoom", "Page zoom", ZOOM_ROWS),
        "permission" => ("permission", "Allow camera access?", PERMISSION_ROWS),
        "autofill" => ("autofill", "Saved sign-ins", AUTOFILL_ROWS),
        "translate" => (
            "translate",
            "Translate Japanese to English?",
            TRANSLATE_ROWS,
        ),
        "share" => ("share", "Share this page", SHARE_ROWS),
        "submenu" => ("submenu", "More tools", SUBMENU_ROWS),
        "identity" => ("identity", "lake.example", IDENTITY_ROWS),
        "tab-hover" => ("tab-hover", "North shore trail", TAB_HOVER_ROWS),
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
