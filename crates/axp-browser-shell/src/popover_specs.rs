//! Declarative `map.js` popover menu row tables and lookup specs.

use crate::chrome_icons::ChromeIcon;
use crate::popovers::{MenuRowKind, MenuSpec};

const fn act(
    icon: ChromeIcon,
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

const fn sub(icon: ChromeIcon, label: &'static str, target: &'static str) -> MenuRowKind {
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
    act(ChromeIcon::Home, "Personal", "profile0", None),
    act(ChromeIcon::SlidersHorizontal, "Work", "profile1", None),
    act(ChromeIcon::Star, "Studio", "profile2", None),
    act(ChromeIcon::ShieldOutline, "Guest window", "guest", None),
    act(ChromeIcon::Activity, "Temporary profile", "temporary", None),
    SEP,
    act(ChromeIcon::NewTab, "Create profile", "create-profile", None),
    act(ChromeIcon::Settings, "Manage profiles", "profiles", None),
];

const SPACE_ROWS: &[MenuRowKind] = &[
    act(ChromeIcon::Mountain, "Travel", "space0", None),
    act(ChromeIcon::Camera, "Photos", "space1", None),
    act(ChromeIcon::BookOpen, "Reading", "space2", None),
    SEP,
    act(ChromeIcon::NewTab, "New space", "create-space", None),
    act(ChromeIcon::Settings, "Manage spaces", "spaces", None),
];

const MOVE_ROWS: &[MenuRowKind] = &[
    act(ChromeIcon::Mountain, "Travel", "move0", None),
    act(ChromeIcon::Camera, "Photos", "move1", None),
    act(ChromeIcon::BookOpen, "Reading", "move2", None),
    act(ChromeIcon::NewTab, "New space", "create-space", None),
];

const PROFILEKEY_ROWS: &[MenuRowKind] = &[
    act(ChromeIcon::Home, "Personal", "profile0", Some("Alt 1")),
    act(
        ChromeIcon::SlidersHorizontal,
        "Work",
        "profile1",
        Some("Alt 2"),
    ),
    act(ChromeIcon::Star, "Studio", "profile2", Some("Alt 3")),
];

const ROUTING_ROWS: &[MenuRowKind] = &[
    act(ChromeIcon::SlidersHorizontal, "Work", "profile1", None),
    act(ChromeIcon::Home, "Personal", "profile0", None),
    act(ChromeIcon::ShieldOutline, "Guest", "guest", None),
    SEP,
    act(ChromeIcon::Settings, "Link rules", "routes", None),
];

const MENU_ROWS: &[MenuRowKind] = &[
    act(ChromeIcon::NewTab, "New tab", "new", Some("Ctrl T")),
    act(ChromeIcon::Home, "New window", "home", None),
    act(ChromeIcon::Moon, "Private window", "private", None),
    SEP,
    sub(ChromeIcon::Activity, "History", "history-pop"),
    act(ChromeIcon::Download, "Downloads", "downloads", None),
    sub(ChromeIcon::Star, "Bookmarks", "bookmark-menu"),
    act(ChromeIcon::Puzzle, "Extensions", "extensions-pop", None),
    sub(ChromeIcon::Search, "Zoom", "zoom"),
    act(ChromeIcon::FileText, "Print", "print", None),
    act(ChromeIcon::Search, "Find in page", "find", Some("Ctrl F")),
    SEP,
    sub(ChromeIcon::LayoutGrid, "More tools", "submenu"),
    act(ChromeIcon::Settings, "Settings", "general", None),
    act(ChromeIcon::Globe, "About browsr", "about", None),
];

const TAB_MENU_ROWS: &[MenuRowKind] = &[
    act(ChromeIcon::Reload, "Reload", "reload", None),
    act(ChromeIcon::FileText, "Duplicate", "duplicate", None),
    act(ChromeIcon::Pin, "Toggle pin", "pin", None),
    act(ChromeIcon::Close, "Mute tab", "mute", None),
    act(ChromeIcon::SplitPane, "Open in split", "split", None),
    sub(ChromeIcon::FolderOpen, "Move to space", "move"),
    act(ChromeIcon::FolderOpen, "Group tabs", "create-group", None),
    SEP,
    act(ChromeIcon::Close, "Close tab", "close-tab", None),
];

const PAGE_MENU_ROWS: &[MenuRowKind] = &[
    act(ChromeIcon::Back, "Back", "back", None),
    act(ChromeIcon::Reload, "Reload", "reload", None),
    act(ChromeIcon::Star, "Bookmark page", "bookmark", None),
    act(ChromeIcon::Download, "Save page", "save", None),
    act(ChromeIcon::FileText, "Print", "print", None),
    act(ChromeIcon::Globe, "Translate", "translate", None),
    act(ChromeIcon::FileText, "View source", "sources", None),
    act(ChromeIcon::SlidersHorizontal, "Inspect", "elements", None),
];

const LINK_MENU_ROWS: &[MenuRowKind] = &[
    act(ChromeIcon::NewTab, "Open in new tab", "new", None),
    act(ChromeIcon::SplitPane, "Open beside", "split", None),
    act(ChromeIcon::Search, "Peek", "peek", None),
    act(ChromeIcon::FolderOpen, "Open in space", "move", None),
    act(ChromeIcon::Download, "Save link as...", "download", None),
    act(ChromeIcon::Globe, "Copy link address", "copy", None),
];

const IMAGE_MENU_ROWS: &[MenuRowKind] = &[
    act(ChromeIcon::Camera, "Open image", "article", None),
    act(ChromeIcon::FileText, "Copy image", "copy", None),
    act(ChromeIcon::Globe, "Copy image address", "copy", None),
    act(ChromeIcon::Download, "Save image as...", "download", None),
    act(
        ChromeIcon::SlidersHorizontal,
        "Inspect image",
        "elements",
        None,
    ),
];

const VIDEO_MENU_ROWS: &[MenuRowKind] = &[
    act(ChromeIcon::Activity, "Play or pause", "media", None),
    act(ChromeIcon::Close, "Mute", "mute", None),
    act(ChromeIcon::LayoutGrid, "Picture in picture", "pip", None),
    act(ChromeIcon::LayoutGrid, "Fullscreen", "fullscreen", None),
    act(ChromeIcon::FileText, "Copy video URL", "copy", None),
];

const SELECTION_ROWS: &[MenuRowKind] = &[
    act(ChromeIcon::FileText, "Copy", "copy", Some("Ctrl C")),
    act(ChromeIcon::Search, "Search selection", "suggest", None),
    act(ChromeIcon::Globe, "Translate selection", "translate", None),
    act(ChromeIcon::Globe, "Share text", "share", None),
];

const BOOKMARK_MENU_ROWS: &[MenuRowKind] = &[
    act(ChromeIcon::Star, "Edit bookmark", "bookmark", None),
    act(ChromeIcon::SidebarToggle, "Bookmarks bar", "bookbar", None),
    act(ChromeIcon::BookOpen, "All bookmarks", "bookmarks", None),
    SEP,
    sub(ChromeIcon::FolderOpen, "Travel", "folder-menu"),
    act(ChromeIcon::Mountain, "Alpine sunrise", "article", None),
];

const FOLDER_MENU_ROWS: &[MenuRowKind] = &[
    act(ChromeIcon::Mountain, "Lake route", "article", None),
    act(ChromeIcon::FileText, "Trip notes", "notes", None),
    act(ChromeIcon::NewTab, "Open all in split", "split", None),
];

const HISTORY_POP_ROWS: &[MenuRowKind] = &[
    act(ChromeIcon::Reload, "Reopen closed tab", "restore", None),
    act(ChromeIcon::Activity, "North shore trail", "article", None),
    act(ChromeIcon::Activity, "Trip notes", "notes", None),
    act(ChromeIcon::Activity, "All history", "history", None),
];

const DOWNLOADS_POP_ROWS: &[MenuRowKind] = &[
    act(
        ChromeIcon::FileText,
        "Trail guide.pdf (2.4 MB)",
        "downloads",
        None,
    ),
    act(
        ChromeIcon::Close,
        "Survey.zip (Failed)",
        "download-error",
        None,
    ),
    act(ChromeIcon::FolderOpen, "Show downloads", "downloads", None),
];

const EXTENSIONS_POP_ROWS: &[MenuRowKind] = &[
    act(
        ChromeIcon::ShieldOutline,
        "Tracker guard",
        "extension-detail",
        None,
    ),
    act(
        ChromeIcon::SlidersHorizontal,
        "Key ring",
        "extension-detail",
        None,
    ),
    act(ChromeIcon::Puzzle, "AXP exporter", "extension-detail", None),
    act(
        ChromeIcon::Settings,
        "Manage extensions",
        "extensions",
        None,
    ),
];

const ZOOM_ROWS: &[MenuRowKind] = &[
    act(ChromeIcon::Close, "Zoom out", "smaller", Some("Ctrl -")),
    act(ChromeIcon::NewTab, "Zoom in", "larger", Some("Ctrl +")),
    act(ChromeIcon::Reload, "Reset to 100%", "resetzoom", None),
    act(ChromeIcon::LayoutGrid, "Fullscreen", "fullscreen", None),
];

const PERMISSION_ROWS: &[MenuRowKind] = &[
    act(ChromeIcon::Camera, "Allow this time", "allow", None),
    act(ChromeIcon::Activity, "Ask next time", "dismiss", None),
    act(
        ChromeIcon::ShieldOutline,
        "Block for this site",
        "deny",
        None,
    ),
];

const AUTOFILL_ROWS: &[MenuRowKind] = &[
    act(
        ChromeIcon::SlidersHorizontal,
        "alex@example.test",
        "unlock",
        None,
    ),
    act(
        ChromeIcon::SlidersHorizontal,
        "studio@example.test",
        "unlock",
        None,
    ),
    act(ChromeIcon::Settings, "Password manager", "passwords", None),
];

const TRANSLATE_ROWS: &[MenuRowKind] = &[
    act(ChromeIcon::Globe, "Translate page", "translated", None),
    act(ChromeIcon::Globe, "Choose language", "languages", None),
    act(ChromeIcon::Close, "Never for this site", "dismiss", None),
];

const SHARE_ROWS: &[MenuRowKind] = &[
    act(ChromeIcon::FileText, "Copy address", "copy", None),
    act(ChromeIcon::FileText, "Email link", "share-mail", None),
    act(ChromeIcon::LayoutGrid, "Send to device", "devices", None),
    act(
        ChromeIcon::SidebarToggle,
        "System share sheet",
        "system-share",
        None,
    ),
];

const SUBMENU_ROWS: &[MenuRowKind] = &[
    act(
        ChromeIcon::FileText,
        "Developer tools",
        "network",
        Some("F12"),
    ),
    act(ChromeIcon::Activity, "Task manager", "tasks", None),
    act(ChromeIcon::Camera, "Capture region", "capture", None),
    act(
        ChromeIcon::SlidersHorizontal,
        "Keyboard shortcuts",
        "shortcuts",
        None,
    ),
    act(ChromeIcon::Puzzle, "Agent sessions", "sessions-axp", None),
];

const IDENTITY_ROWS: &[MenuRowKind] = &[
    act(ChromeIcon::Shield, "Connection secure", "certificate", None),
    act(
        ChromeIcon::ShieldOutline,
        "Site controls",
        "permissions",
        None,
    ),
    act(
        ChromeIcon::Globe,
        "Site data (3.1 MB)",
        "storage-settings",
        None,
    ),
    act(ChromeIcon::Settings, "Permission history", "audit", None),
];

const TAB_HOVER_ROWS: &[MenuRowKind] = &[
    act(ChromeIcon::Activity, "Last used 4 min ago", "article", None),
    act(
        ChromeIcon::Activity,
        "47 MB (Sleeping)",
        "performance-settings",
        None,
    ),
];

const TOOLTIP_ROWS: &[MenuRowKind] = &[act(
    ChromeIcon::FileText,
    "Copy URL",
    "copy",
    Some("Ctrl Shift C"),
)];

const WINDOW_MENU_ROWS: &[MenuRowKind] = &[
    act(
        ChromeIcon::SidebarToggle,
        "Toggle sidebar",
        "toggle-side",
        None,
    ),
    act(ChromeIcon::LayoutGrid, "Tab overview", "overview", None),
    act(
        ChromeIcon::LayoutGrid,
        "Enter fullscreen",
        "fullscreen",
        None,
    ),
    act(ChromeIcon::Settings, "Appearance", "appearance", None),
];

const SEARCH_OPTIONS_ROWS: &[MenuRowKind] = &[
    act(ChromeIcon::Search, "DuckDuckGo", "use0", None),
    act(ChromeIcon::Globe, "Google", "use1", None),
    act(ChromeIcon::Globe, "Brave Search", "use2", None),
    act(ChromeIcon::Settings, "Manage engines", "engines", None),
];

const DEV_CONTEXT_ROWS: &[MenuRowKind] = &[
    act(ChromeIcon::FileText, "Copy URL", "copy", None),
    act(ChromeIcon::FileText, "Copy as fetch", "copy", None),
    act(ChromeIcon::Download, "Save HAR", "har", None),
    act(ChromeIcon::Search, "Filter by origin", "network", None),
    act(ChromeIcon::Activity, "Show timing", "timing", None),
];

const AGENT_POP_ROWS: &[MenuRowKind] = &[
    act(ChromeIcon::Activity, "Pause", "paused", None),
    act(ChromeIcon::ShieldOutline, "Take over", "takeover", None),
    act(ChromeIcon::Activity, "View activity", "activity-log", None),
    act(ChromeIcon::Close, "Disconnect", "disconnect", None),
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
