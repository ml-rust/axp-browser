//! Prototype route table, metadata lookup, and `browsr://` URL parsing.

/// High-level surface category for a prototype route.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum RouteKind {
    /// Primary browser shell screen.
    Shell,
    /// Anchored popup menu or popover.
    Menu,
    /// Omnibox, command palette, or search overlay.
    Search,
    /// Full-page library, management, or agent overview screen.
    Manage,
    /// Settings category page.
    Settings,
    /// Modal dialog or editor prompt.
    Dialog,
    /// First-launch onboarding step.
    Welcome,
    /// Error, offline, or empty-state screen.
    Error,
    /// Developer tools panel or inspection view.
    DevTools,
    /// Device or DPI simulation frame.
    Device,
    /// Foundation design-system kit page.
    Kit,
}

/// Static descriptor for a single prototype route.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct RouteMeta {
    /// Stable prototype route identifier.
    pub id: &'static str,
    /// Human-readable route title.
    pub title: &'static str,
    /// Prototype group name from `scripts/map.js`.
    pub group: &'static str,
    /// Surface kind controlling how the route renders.
    pub kind: RouteKind,
}

const fn route(
    id: &'static str,
    title: &'static str,
    group: &'static str,
    kind: RouteKind,
) -> RouteMeta {
    RouteMeta {
        id,
        title,
        group,
        kind,
    }
}

/// Complete table of prototype routes mirrored from `design/prototype/browsr/scripts/map.js`.
#[rustfmt::skip]
pub const PROTOTYPE_ROUTES: &[RouteMeta] = &[
    // Browser (shell)
    route("home", "New tab", "Browser", RouteKind::Shell),
    route("article", "Reading a page", "Browser", RouteKind::Shell),
    route("horizontal", "Horizontal tabs", "Browser", RouteKind::Shell),
    route("rail", "Collapsed sidebar", "Browser", RouteKind::Shell),
    route("bookbar", "Bookmarks bar", "Browser", RouteKind::Shell),
    route("compact", "Compact window", "Browser", RouteKind::Shell),
    route("fullscreen", "Fullscreen", "Browser", RouteKind::Shell),
    route("private", "Private browsing", "Browser", RouteKind::Shell),
    route("split", "Split view", "Browser", RouteKind::Shell),
    route("pip", "Picture in picture", "Browser", RouteKind::Shell),
    route("overview", "Tab overview and search", "Browser", RouteKind::Shell),
    route("loading", "Navigation in progress", "Browser", RouteKind::Shell),
    route("drag", "Drop tab into split", "Browser", RouteKind::Shell),
    route("pinned", "Pinned folder", "Browser", RouteKind::Shell),
    route("strips", "Scrollable space icons", "Browser", RouteKind::Shell),
    route("notes", "Travel notes", "Browser", RouteKind::Shell),
    route("media", "Video playback", "Browser", RouteKind::Shell),
    // Profiles & spaces (menu + shell)
    route("profile", "Switch profile", "Profiles & spaces", RouteKind::Menu),
    route("space", "Switch space", "Profiles & spaces", RouteKind::Menu),
    route("move", "Move tab to", "Profiles & spaces", RouteKind::Menu),
    route("profilekey", "Quick switch profiles", "Profiles & spaces", RouteKind::Menu),
    route("routing", "Open link in…", "Profiles & spaces", RouteKind::Menu),
    route("guest", "Guest window", "Profiles & spaces", RouteKind::Shell),
    route("temporary", "Temporary profile", "Profiles & spaces", RouteKind::Shell),
    // Search & navigation (search)
    route("focus", "Address bar focused", "Search & navigation", RouteKind::Search),
    route("suggest", "Search suggestions", "Search & navigation", RouteKind::Search),
    route("editurl", "Edit full URL", "Search & navigation", RouteKind::Search),
    route("commands", "Command palette", "Search & navigation", RouteKind::Search),
    route("engine", "Search engine selection", "Search & navigation", RouteKind::Search),
    route("tabsearch", "Find open tabs", "Search & navigation", RouteKind::Search),
    // Menus & popovers (menu + shell)
    route("menu", "Browser menu", "Menus & popovers", RouteKind::Menu),
    route("tab-menu", "Tab options", "Menus & popovers", RouteKind::Menu),
    route("page-menu", "Page options", "Menus & popovers", RouteKind::Menu),
    route("link-menu", "Link options", "Menus & popovers", RouteKind::Menu),
    route("image-menu", "Image options", "Menus & popovers", RouteKind::Menu),
    route("video-menu", "Video options", "Menus & popovers", RouteKind::Menu),
    route("selection", "Selected text", "Menus & popovers", RouteKind::Menu),
    route("bookmark-menu", "Bookmarks", "Menus & popovers", RouteKind::Menu),
    route("folder-menu", "Travel", "Menus & popovers", RouteKind::Menu),
    route("history-pop", "Recently visited", "Menus & popovers", RouteKind::Menu),
    route("downloads-pop", "Recent downloads", "Menus & popovers", RouteKind::Menu),
    route("extensions-pop", "Extensions", "Menus & popovers", RouteKind::Menu),
    route("zoom", "Page zoom", "Menus & popovers", RouteKind::Menu),
    route("permission", "Allow camera access?", "Menus & popovers", RouteKind::Menu),
    route("autofill", "Saved sign-ins", "Menus & popovers", RouteKind::Menu),
    route("translate", "Translate Japanese to English?", "Menus & popovers", RouteKind::Menu),
    route("share", "Share this page", "Menus & popovers", RouteKind::Menu),
    route("submenu", "More tools", "Menus & popovers", RouteKind::Menu),
    route("identity", "lake.example", "Menus & popovers", RouteKind::Menu),
    route("tab-hover", "North shore trail", "Menus & popovers", RouteKind::Menu),
    route("tooltip", "Copy page address", "Menus & popovers", RouteKind::Menu),
    route("window-menu", "Window", "Menus & popovers", RouteKind::Menu),
    route("search-options", "Search engine", "Menus & popovers", RouteKind::Menu),
    route("dev-context", "Request actions", "Menus & popovers", RouteKind::Menu),
    route("agent-pop", "Agent connected", "Menus & popovers", RouteKind::Menu),
    route("find", "Find in page", "Menus & popovers", RouteKind::Shell),
    route("peek", "Link preview", "Menus & popovers", RouteKind::Shell),
    route("translated", "Translated article", "Menus & popovers", RouteKind::Shell),
    route("capture", "Region capture", "Menus & popovers", RouteKind::Shell),
    // Library & management (manage)
    route("profiles", "Profiles", "Library & management", RouteKind::Manage),
    route("spaces", "Spaces", "Library & management", RouteKind::Manage),
    route("routes", "External link rules", "Library & management", RouteKind::Manage),
    route("bookmarks", "Bookmarks", "Library & management", RouteKind::Manage),
    route("history", "History", "Library & management", RouteKind::Manage),
    route("downloads", "Downloads", "Library & management", RouteKind::Manage),
    route("reading", "Reading list", "Library & management", RouteKind::Manage),
    route("extensions", "Extensions", "Library & management", RouteKind::Manage),
    route("passwords", "Passwords", "Library & management", RouteKind::Manage),
    route("addresses", "Autofill", "Library & management", RouteKind::Manage),
    route("sessions", "Saved sessions", "Library & management", RouteKind::Manage),
    route("groups", "Tab groups", "Library & management", RouteKind::Manage),
    route("tasks", "Browser task manager", "Library & management", RouteKind::Manage),
    route("shortcuts", "Keyboard shortcuts", "Library & management", RouteKind::Manage),
    route("about", "About & updates", "Library & management", RouteKind::Manage),
    // Settings (settings)
    route("general", "General", "Settings", RouteKind::Settings),
    route("appearance", "Appearance", "Settings", RouteKind::Settings),
    route("tabs-settings", "Tabs & sidebar", "Settings", RouteKind::Settings),
    route("profile-settings", "Profiles & spaces", "Settings", RouteKind::Settings),
    route("engines", "Search engines", "Settings", RouteKind::Settings),
    route("privacy", "Privacy & security", "Settings", RouteKind::Settings),
    route("permissions", "Site permissions", "Settings", RouteKind::Settings),
    route("storage-settings", "Cookies & storage", "Settings", RouteKind::Settings),
    route("autofill-settings", "Passwords & autofill", "Settings", RouteKind::Settings),
    route("download-settings", "Downloads", "Settings", RouteKind::Settings),
    route("languages", "Languages & translation", "Settings", RouteKind::Settings),
    route("access", "Accessibility", "Settings", RouteKind::Settings),
    route("performance-settings", "Performance & memory", "Settings", RouteKind::Settings),
    route("proxy", "Network & proxy", "Settings", RouteKind::Settings),
    route("extension-settings", "Extension access", "Settings", RouteKind::Settings),
    route("providers", "Optional AI", "Settings", RouteKind::Settings),
    route("axp", "AXP & agents", "Settings", RouteKind::Settings),
    route("developer", "Developer settings", "Settings", RouteKind::Settings),
    route("transfer", "Import, export & reset", "Settings", RouteKind::Settings),
    // Editors (dialog)
    route("create-profile", "Create a local profile", "Editors", RouteKind::Dialog),
    route("edit-profile", "Edit profile", "Editors", RouteKind::Dialog),
    route("create-space", "Create space", "Editors", RouteKind::Dialog),
    route("edit-space", "Edit space", "Editors", RouteKind::Dialog),
    route("edit-rule", "Edit routing rule", "Editors", RouteKind::Dialog),
    route("add-rule", "New routing rule", "Editors", RouteKind::Dialog),
    route("bookmark", "Edit bookmark", "Editors", RouteKind::Dialog),
    route("file-info", "Trail guide.pdf", "Editors", RouteKind::Dialog),
    route("download-progress", "Downloading Photos.zip", "Editors", RouteKind::Dialog),
    route("extension-detail", "Extension permissions", "Editors", RouteKind::Dialog),
    route("credential", "New password", "Editors", RouteKind::Dialog),
    route("address", "Edit address", "Editors", RouteKind::Dialog),
    route("new-address", "Add address", "Editors", RouteKind::Dialog),
    route("save-session", "Save session", "Editors", RouteKind::Dialog),
    route("create-group", "Group open tabs", "Editors", RouteKind::Dialog),
    route("process", "End tab process?", "Editors", RouteKind::Dialog),
    route("edit-key", "Change shortcut", "Editors", RouteKind::Dialog),
    route("version", "Preview channel", "Editors", RouteKind::Dialog),
    route("licenses", "Open-source licences", "Editors", RouteKind::Dialog),
    route("wallpaper", "New tab appearance", "Editors", RouteKind::Dialog),
    route("add-engine", "Add search engine", "Editors", RouteKind::Dialog),
    route("site-edit", "lake.example", "Editors", RouteKind::Dialog),
    route("path", "Download folder", "Editors", RouteKind::Dialog),
    route("language-order", "Language preference", "Editors", RouteKind::Dialog),
    route("proxy-edit", "Manual proxy", "Editors", RouteKind::Dialog),
    route("exceptions", "Proxy exclusions", "Editors", RouteKind::Dialog),
    route("endpoint", "Local model", "Editors", RouteKind::Dialog),
    route("byok", "Connect a provider", "Editors", RouteKind::Dialog),
    route("export", "Export bookmarks", "Editors", RouteKind::Dialog),
    route("backup", "Back up profile", "Editors", RouteKind::Dialog),
    route("reset", "Reset this profile?", "Editors", RouteKind::Dialog),
    // Dialogs & system (dialog)
    route("alert", "lake.example says", "Dialogs & system", RouteKind::Dialog),
    route("confirm", "lake.example asks", "Dialogs & system", RouteKind::Dialog),
    route("prompt", "lake.example asks", "Dialogs & system", RouteKind::Dialog),
    route("leave", "Leave this page?", "Dialogs & system", RouteKind::Dialog),
    route("upload", "Choose files", "Dialogs & system", RouteKind::Dialog),
    route("download", "Download file?", "Dialogs & system", RouteKind::Dialog),
    route("save", "Save page", "Dialogs & system", RouteKind::Dialog),
    route("print", "Print preview", "Dialogs & system", RouteKind::Dialog),
    route("auth", "Sign in to lake.example", "Dialogs & system", RouteKind::Dialog),
    route("unlock", "Unlock passwords", "Dialogs & system", RouteKind::Dialog),
    route("certificate", "Connection details", "Dialogs & system", RouteKind::Dialog),
    route("cert-warning", "Certificate expired", "Dialogs & system", RouteKind::Dialog),
    route("clear", "Clear browsing data", "Dialogs & system", RouteKind::Dialog),
    route("delete-profile", "Delete profile?", "Dialogs & system", RouteKind::Dialog),
    route("restore", "Restore your session?", "Dialogs & system", RouteKind::Dialog),
    route("default", "Set as your default browser?", "Dialogs & system", RouteKind::Dialog),
    route("import", "Import browser data", "Dialogs & system", RouteKind::Dialog),
    route("import-review", "Ready to import", "Dialogs & system", RouteKind::Dialog),
    route("update", "Restart to update?", "Dialogs & system", RouteKind::Dialog),
    route("install", "Review extension", "Dialogs & system", RouteKind::Dialog),
    route("share-mail", "Email this link", "Dialogs & system", RouteKind::Dialog),
    route("devices", "Send to device", "Dialogs & system", RouteKind::Dialog),
    route("system-share", "Share via system", "Dialogs & system", RouteKind::Dialog),
    // First launch (welcome)
    route("welcome", "Make it yours.", "First launch", RouteKind::Welcome),
    route("on-import", "Bring your favourites.", "First launch", RouteKind::Welcome),
    route("on-profile", "A place of your own.", "First launch", RouteKind::Welcome),
    route("on-appearance", "Choose your look.", "First launch", RouteKind::Welcome),
    route("on-default", "Open links here?", "First launch", RouteKind::Welcome),
    route("on-privacy", "Private from the start.", "First launch", RouteKind::Welcome),
    route("on-discover", "Explore at your pace.", "First launch", RouteKind::Welcome),
    route("on-complete", "Ready to explore.", "First launch", RouteKind::Welcome),
    // Exceptions (error + shell)
    route("offline", "You’re offline", "Exceptions", RouteKind::Error),
    route("dns", "Address not found", "Exceptions", RouteKind::Error),
    route("timeout", "The page took too long", "Exceptions", RouteKind::Error),
    route("invalid", "This connection is unsafe", "Exceptions", RouteKind::Error),
    route("blocked", "Page blocked", "Exceptions", RouteKind::Error),
    route("crash", "This tab stopped responding", "Exceptions", RouteKind::Error),
    route("recovery", "Recover your windows", "Exceptions", RouteKind::Error),
    route("oom", "This tab ran out of memory", "Exceptions", RouteKind::Error),
    route("extension-error", "Extension stopped", "Exceptions", RouteKind::Error),
    route("download-error", "Download interrupted", "Exceptions", RouteKind::Error),
    route("empty", "Nothing here yet", "Exceptions", RouteKind::Error),
    route("skeleton", "Loading pages", "Exceptions", RouteKind::Error),
    route("agent-error", "Connection lost", "Exceptions", RouteKind::Error),
    route("toast", "Closed tab · Undo", "Exceptions", RouteKind::Shell),
    route("notification", "Download complete", "Exceptions", RouteKind::Shell),
    route("done", "Saved confirmation", "Exceptions", RouteKind::Shell),
    // Agents (manage + dialog + shell)
    route("connections", "Agent connections", "Agents", RouteKind::Manage),
    route("discover", "Available sessions", "Agents", RouteKind::Manage),
    route("sessions-axp", "Agent sessions", "Agents", RouteKind::Manage),
    route("headless", "Headless session AX-113", "Agents", RouteKind::Manage),
    route("activity-log", "Live activity", "Agents", RouteKind::Manage),
    route("audit", "Activity receipts", "Agents", RouteKind::Manage),
    route("connect", "Connect local assistant?", "Agents", RouteKind::Dialog),
    route("grant", "Allow page access?", "Agents", RouteKind::Dialog),
    route("approve", "Send this form?", "Agents", RouteKind::Dialog),
    route("attach", "Attach a window?", "Agents", RouteKind::Dialog),
    route("disconnect", "Disconnect assistant?", "Agents", RouteKind::Dialog),
    route("receipt", "Action receipt", "Agents", RouteKind::Dialog),
    route("active", "Active assistant", "Agents", RouteKind::Shell),
    route("paused", "Agent paused", "Agents", RouteKind::Shell),
    route("takeover", "Human control", "Agents", RouteKind::Shell),
    // Developer tools (studio + lab)
    route("network", "Network waterfall", "Developer tools", RouteKind::DevTools),
    route("failed", "Failed request", "Developer tools", RouteKind::DevTools),
    route("response", "Response body", "Developer tools", RouteKind::DevTools),
    route("timing", "Timing breakdown", "Developer tools", RouteKind::DevTools),
    route("console", "Interactive console", "Developer tools", RouteKind::DevTools),
    route("elements", "Elements & styles", "Developer tools", RouteKind::DevTools),
    route("sources", "Sources & debugger", "Developer tools", RouteKind::DevTools),
    route("performance", "Performance trace", "Developer tools", RouteKind::DevTools),
    route("storage", "Application storage", "Developer tools", RouteKind::DevTools),
    route("axp-inspect", "AXP inspector", "Developer tools", RouteKind::DevTools),
    route("emulation", "Device emulation", "Developer tools", RouteKind::DevTools),
    route("side-console", "Dock right", "Developer tools", RouteKind::DevTools),
    route("drawer-console", "Console drawer", "Developer tools", RouteKind::DevTools),
    route("recording", "Network recording", "Developer tools", RouteKind::DevTools),
    route("light-network", "Light waterfall", "Developer tools", RouteKind::DevTools),
    route("clear-log", "Cleared log", "Developer tools", RouteKind::DevTools),
    route("phone-network", "Phone network", "Developer tools", RouteKind::DevTools),
    route("phone-request", "Phone request", "Developer tools", RouteKind::DevTools),
    route("phone-console", "Phone console", "Developer tools", RouteKind::DevTools),
    route("phone-axp", "Phone AXP", "Developer tools", RouteKind::DevTools),
    route("detached", "Detached inspector", "Developer tools", RouteKind::DevTools),
    route("shadow", "Shadow DOM", "Developer tools", RouteKind::DevTools),
    route("computed", "Computed styles", "Developer tools", RouteKind::DevTools),
    route("layout", "Layout & box model", "Developer tools", RouteKind::DevTools),
    route("breakpoints", "Breakpoint editor", "Developer tools", RouteKind::DevTools),
    route("memory", "Memory snapshots", "Developer tools", RouteKind::DevTools),
    route("a11y-tree", "Accessibility tree", "Developer tools", RouteKind::DevTools),
    route("security", "Security overview", "Developer tools", RouteKind::DevTools),
    route("websocket", "WebSocket messages", "Developer tools", RouteKind::DevTools),
    route("dev-settings", "DevTools settings", "Developer tools", RouteKind::DevTools),
    route("replay", "AXP timeline & replay", "Developer tools", RouteKind::DevTools),
    // Devices (device)
    route("windows", "Windows 11", "Devices", RouteKind::Device),
    route("mac", "macOS", "Devices", RouteKind::Device),
    route("linux", "Linux · XFCE", "Devices", RouteKind::Device),
    route("android", "Android", "Devices", RouteKind::Device),
    route("ios", "iOS", "Devices", RouteKind::Device),
    route("tablet", "Tablet", "Devices", RouteKind::Device),
    route("small", "Small phone", "Devices", RouteKind::Device),
    route("retina", "High DPI · 2×", "Devices", RouteKind::Device),
    // Foundation (kit)
    route("identitykit", "Brand assets", "Foundation", RouteKind::Kit),
    route("palette", "Colour & elevation", "Foundation", RouteKind::Kit),
    route("type", "Typography & rhythm", "Foundation", RouteKind::Kit),
    route("icons", "SVG library", "Foundation", RouteKind::Kit),
    route("controls", "Buttons & fields", "Foundation", RouteKind::Kit),
    route("choices", "Selection controls", "Foundation", RouteKind::Kit),
    route("containers", "Navigation & surfaces", "Foundation", RouteKind::Kit),
    route("feedback", "Interaction states", "Foundation", RouteKind::Kit),
    route("motion", "Motion & focus", "Foundation", RouteKind::Kit),
    route("dragkit", "Resizing & drag states", "Foundation", RouteKind::Kit),
];

/// Look up prototype route metadata by its stable identifier.
#[must_use]
pub fn lookup_route(id: &str) -> Option<RouteMeta> {
    PROTOTYPE_ROUTES.iter().copied().find(|meta| meta.id == id)
}

/// Extract the route identifier from a `browsr://<id>` or `axp://<id>` URL.
///
/// Ignores surrounding ASCII whitespace, trailing slashes, query strings, and fragments.
/// Returns `None` for other schemes or empty route identifiers.
#[must_use]
pub fn parse_browsr_url(url: &str) -> Option<&str> {
    let trimmed = url.trim();
    let rest = trimmed
        .strip_prefix("browsr://")
        .or_else(|| trimmed.strip_prefix("axp://"))?;
    let id = rest.split(['/', '?', '#']).next()?;
    if id.is_empty() { None } else { Some(id) }
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use super::*;

    #[test]
    fn parse_browsr_url_extracts_route_id() {
        assert_eq!(parse_browsr_url("browsr://privacy"), Some("privacy"));
        assert_eq!(parse_browsr_url("browsr://privacy/"), Some("privacy"));
        assert_eq!(
            parse_browsr_url("  browsr://axp-inspect?tab=1#top  "),
            Some("axp-inspect")
        );
        assert_eq!(parse_browsr_url("browsr://"), None);
        assert_eq!(parse_browsr_url("axp://privacy"), Some("privacy"));
        assert_eq!(parse_browsr_url("axp://settings/"), Some("settings"));
        assert_eq!(
            parse_browsr_url("  axp://axp-inspect?tab=1#top  "),
            Some("axp-inspect")
        );
        assert_eq!(parse_browsr_url("axp://"), None);
        assert_eq!(parse_browsr_url("https://example.com"), None);
    }

    #[test]
    fn lookup_route_finds_core_prototype_screens() {
        let split = lookup_route("split").expect("split route present");
        assert_eq!(split.kind, RouteKind::Shell);
        assert_eq!(split.group, "Browser");

        let general = lookup_route("general").expect("general route present");
        assert_eq!(general.kind, RouteKind::Settings);
        assert_eq!(general.group, "Settings");

        let axp = lookup_route("axp-inspect").expect("axp-inspect route present");
        assert_eq!(axp.kind, RouteKind::DevTools);
        assert_eq!(axp.title, "AXP inspector");

        assert!(lookup_route("does-not-exist").is_none());
    }

    #[test]
    fn route_ids_are_unique_and_non_empty() {
        let mut seen = HashSet::new();
        for meta in PROTOTYPE_ROUTES {
            assert!(!meta.id.is_empty());
            assert!(!meta.title.is_empty());
            assert!(!meta.group.is_empty());
            assert!(seen.insert(meta.id), "duplicate route id: {}", meta.id);
        }
    }
}
