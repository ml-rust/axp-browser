//! Unified 19-section Settings route definitions and live state bindings.

use axp_browser_proto::{
    AutoplayPolicy, LastTabCloseBehavior, LayoutPreference, SearchEngine, ShieldMode,
    ThemePreference,
};

use super::sync_settings::SyncBackendOption;

use crate::model::ShellState;

const ACCENT_MINT: [u8; 3] = [0x08, 0x69, 0x5f];
const ACCENT_BLUE: [u8; 3] = [0x36, 0x56, 0xc6];
const ACCENT_PEACH: [u8; 3] = [0x99, 0x42, 0x25];

/// Ordered `(route_id, title)` registry for all 19 Settings sections from `map.js`.
pub const SETTINGS_ROUTES: &[(&str, &str)] = &[
    ("general", "General"),
    ("appearance", "Appearance"),
    ("tabs-settings", "Tabs & sidebar"),
    ("profile-settings", "Profiles & spaces"),
    ("engines", "Search engines"),
    ("privacy", "Privacy & security"),
    ("permissions", "Site permissions"),
    ("storage-settings", "Cookies & storage"),
    ("autofill-settings", "Passwords & autofill"),
    ("download-settings", "Downloads"),
    ("languages", "Languages & translation"),
    ("access", "Accessibility"),
    ("performance-settings", "Performance & memory"),
    ("proxy", "Network & proxy"),
    ("extension-settings", "Extension access"),
    ("providers", "Optional AI"),
    ("axp", "AXP & agents"),
    ("sync", "Sync"),
    ("developer", "Developer settings"),
    ("transfer", "Import, export & reset"),
];

/// Interactive control rendered inside a settings section row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SettingControl {
    /// Boolean on/off switch control (`36×21px` track).
    Toggle {
        /// Preference key matched by [`apply_settings_change`].
        key: &'static str,
        /// Human-readable row label.
        label: &'static str,
        /// Current toggle state.
        checked: bool,
    },
    /// Multi-option selector rendered as inline pills.
    Select {
        /// Preference key matched by [`apply_settings_change`].
        key: &'static str,
        /// Human-readable row label.
        label: &'static str,
        /// Ordered selectable option labels.
        options: &'static [&'static str],
        /// Index of the active option within `options`.
        selected: usize,
    },
    /// Bounded percentage slider rendered as a horizontal track and thumb.
    Range {
        /// Preference key matched by [`apply_settings_change`].
        key: &'static str,
        /// Human-readable row label.
        label: &'static str,
        /// Current percentage value clamped to `0..=100`.
        value_pct: u8,
    },
    /// Navigation row that drills down to another internal route or dialog.
    DrillDown {
        /// Human-readable row label.
        label: &'static str,
        /// Target route identifier from the prototype route map.
        target_route: &'static str,
    },
}

/// Resolved specification for a single settings page section.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SettingsSectionSpec {
    /// Stable settings route identifier from [`SETTINGS_ROUTES`].
    pub id: &'static str,
    /// Display title shown in the left navigation and page header.
    pub title: &'static str,
    /// Ordered interactive controls belonging to this section.
    pub items: Vec<SettingControl>,
}

const fn toggle(label: &'static str, checked: bool) -> SettingControl {
    SettingControl::Toggle {
        key: label,
        label,
        checked,
    }
}

const fn select(
    label: &'static str,
    options: &'static [&'static str],
    selected: usize,
) -> SettingControl {
    SettingControl::Select {
        key: label,
        label,
        options,
        selected,
    }
}

const fn range(label: &'static str, value_pct: u8) -> SettingControl {
    SettingControl::Range {
        key: label,
        label,
        value_pct,
    }
}

const fn drill(label: &'static str, target_route: &'static str) -> SettingControl {
    SettingControl::DrillDown {
        label,
        target_route,
    }
}

/// Build the [`SettingsSectionSpec`] for `route_id`, bound to live [`ShellState`] fields.
///
/// Returns `None` when `route_id` is not one of the 19 entries in [`SETTINGS_ROUTES`].
#[must_use]
pub fn settings_section_spec(route_id: &str, state: &ShellState) -> Option<SettingsSectionSpec> {
    let items = section_items(route_id, state)?;
    let (id, title) = SETTINGS_ROUTES
        .iter()
        .copied()
        .find(|(r, _)| *r == route_id)?;
    Some(SettingsSectionSpec { id, title, items })
}

fn section_items(route_id: &str, state: &ShellState) -> Option<Vec<SettingControl>> {
    section_items_core(route_id, state)
        .or_else(|| section_items_privacy(route_id, state))
        .or_else(|| section_items_system(route_id, state))
}

fn section_items_core(route_id: &str, state: &ShellState) -> Option<Vec<SettingControl>> {
    let items = match route_id {
        "general" => vec![
            select(
                "Open on startup",
                &["New tab", "Continue session", "Home page"],
                open_on_startup_index(state),
            ),
            drill("Default browser", "default"),
            toggle(
                "Confirm before closing",
                state.extra_settings.confirm_before_closing,
            ),
            drill("Keyboard shortcuts", "shortcuts"),
            drill("Version & updates", "about"),
        ],
        "appearance" => vec![
            select("Theme", &["Dark", "Light", "System"], theme_index(state)),
            select("Accent", &["Mint", "Blue", "Peach"], accent_index(state)),
            select(
                "Toolbar density",
                &["Standard", "Compact", "Comfortable"],
                toolbar_density_index(state),
            ),
            toggle("Show bookmarks bar", state.extra_settings.bookmarks_bar),
            drill("Customize new tab", "wallpaper"),
        ],
        "tabs-settings" => vec![
            select(
                "Tab layout",
                &["Vertical", "Horizontal"],
                layout_index(state),
            ),
            select(
                "When closing the last tab",
                &["Show home page", "Close window"],
                last_tab_close_index(state),
            ),
            select("Space switcher", &["Dropdown", "Icon strip"], 0),
            select(
                "Auto-archive",
                &["Off", "12 hours", "24 hours", "7 days"],
                0,
            ),
            toggle("Show tab previews", state.extra_settings.show_tab_previews),
            toggle(
                "Restore pinned tabs",
                state.extra_settings.restore_pinned_tabs,
            ),
            drill("Tab groups", "groups"),
        ],
        "profile-settings" => vec![
            drill("Manage profiles", "profiles"),
            drill("Spaces in this profile", "spaces"),
            drill("Links from other apps", "routes"),
            toggle("Ask on startup", false),
        ],
        "engines" => vec![
            select(
                "Default engine",
                &["DuckDuckGo", "Google", "Brave Search"],
                engine_index(state),
            ),
            toggle("Online suggestions", state.settings.search_suggestions),
            toggle("Include bookmarks", true),
            toggle("Include history", true),
            drill("Add engine", "add-engine"),
        ],
        _ => return None,
    };
    Some(items)
}

fn section_items_privacy(route_id: &str, state: &ShellState) -> Option<Vec<SettingControl>> {
    let items = match route_id {
        "privacy" => vec![
            select(
                "Tracker protection",
                &["Strict", "Balanced", "Off"],
                shield_index(state),
            ),
            toggle(
                "Block ads",
                state.settings.content_blocking.shield_mode != ShieldMode::Off,
            ),
            toggle("HTTPS only", true),
            drill("Site permissions", "permissions"),
            drill("Cookies and storage", "storage-settings"),
            drill("Clear browsing data", "clear"),
        ],
        "permissions" => vec![
            select("Camera", &["Ask", "Block"], 0),
            select("Microphone", &["Ask", "Block"], 0),
            select("Location", &["Ask", "Block"], 0),
            select("Notifications", &["Block", "Ask"], 0),
            drill("Manage site permissions", "site-edit"),
        ],
        "storage-settings" => vec![
            select("Third-party cookies", &["Partition", "Block", "Allow"], 0),
            toggle("Clear on exit", false),
            drill("Manage site data & storage", "site-edit"),
            drill("Remove site data", "clear"),
        ],
        "autofill-settings" => vec![
            toggle("Offer to save passwords", false),
            toggle("Require device unlock", true),
            drill("Saved logins", "passwords"),
            drill("Addresses", "addresses"),
        ],
        _ => return None,
    };
    Some(items)
}

fn section_items_system(route_id: &str, state: &ShellState) -> Option<Vec<SettingControl>> {
    let items = match route_id {
        "download-settings" => vec![
            drill("Destination", "path"),
            toggle("Ask where to save", state.settings.ask_download_location),
            toggle("Open PDF after saving", false),
            drill("Recent files", "downloads"),
        ],
        "languages" => vec![
            select("Interface", &["English", "Bahasa Melayu", "日本語"], 0),
            select("Translate to", &["English", "Bahasa Melayu", "日本語"], 0),
            toggle("Offer translation", true),
            drill("Preferred languages", "language-order"),
        ],
        "access" => vec![
            select(
                "Page zoom",
                &["100%", "125%", "150%", "200%"],
                zoom_index(state),
            ),
            range("Text size", 50),
            toggle("High contrast", false),
            toggle("Reduce motion", false),
            toggle("Always show focus", true),
        ],
        "performance-settings" => vec![
            select(
                "Sleep unused tabs",
                &["After 30 min", "After 1 hour", "Never"],
                0,
            ),
            toggle("Protect playing media", true),
            select("Energy saver", &["On battery", "Always", "Never"], 0),
            drill("Process usage", "tasks"),
        ],
        "proxy" => vec![
            select("Connection", &["System", "Direct", "Manual"], 0),
            drill("Manual proxy", "proxy-edit"),
            select("Secure DNS", &["Automatic", "Strict", "Off"], 0),
            drill("Exceptions", "exceptions"),
        ],
        "extension-settings" => vec![
            drill("Installed extensions", "extensions"),
            select(
                "Extension site access",
                &["On click", "Selected sites", "All sites"],
                0,
            ),
            toggle("Allow in private windows", false),
            drill("Native packages", "install"),
        ],
        "providers" => vec![
            select(
                "Provider mode",
                &["Disabled", "Local", "Own API key", "Hybrid"],
                0,
            ),
            drill("Local endpoint", "endpoint"),
            drill("Provider credentials", "byok"),
            toggle("Cloud fallback", false),
            toggle("Ask before sharing a tab", true),
        ],
        "axp" => vec![
            toggle("Allow new connections", false),
            toggle("Require action approval", true),
            drill("Connections", "connections"),
            drill("Session history", "sessions-axp"),
            drill("Audit log", "audit"),
        ],
        "sync" => vec![
            toggle("Sync enabled", state.sync_ui.enabled),
            select(
                "Sync backend",
                &["Local folder", "WebDAV", "Self-hosted HTTP", "LAN pairing"],
                sync_backend_index(state.sync_ui.backend),
            ),
        ],
        "developer" => vec![
            drill("Open DevTools", "network"),
            select("Default dock", &["Bottom", "Right", "Detached"], 0),
            toggle("Preserve network log", false),
            toggle("Remote debugging", false),
            drill("Panel preferences", "dev-settings"),
        ],
        "transfer" => vec![
            drill("Import from another browser", "import"),
            drill("Export bookmarks", "export"),
            drill("Backup profile", "backup"),
            drill("Reset this profile", "reset"),
        ],
        _ => return None,
    };
    Some(items)
}

fn open_on_startup_index(state: &ShellState) -> usize {
    match state.extra_settings.open_on_startup.as_str() {
        "continue_session" => 1,
        "home_page" => 2,
        _ => 0,
    }
}

fn toolbar_density_index(state: &ShellState) -> usize {
    match state.extra_settings.toolbar_density.as_str() {
        "compact" => 1,
        "comfortable" => 2,
        _ => 0,
    }
}

fn theme_index(state: &ShellState) -> usize {
    match state.settings.theme {
        ThemePreference::Dark => 0,
        ThemePreference::Light => 1,
        ThemePreference::System => 2,
    }
}

fn accent_index(state: &ShellState) -> usize {
    match state.settings.accent_rgb {
        ACCENT_MINT => 0,
        ACCENT_BLUE => 1,
        ACCENT_PEACH => 2,
        _ => 0,
    }
}

fn layout_index(state: &ShellState) -> usize {
    match state.settings.layout {
        LayoutPreference::TabsOnTop => 1,
        LayoutPreference::TabsOnSide | LayoutPreference::UnifiedSidebar => 0,
    }
}

fn last_tab_close_index(state: &ShellState) -> usize {
    match state.settings.last_tab_close_behavior {
        LastTabCloseBehavior::ShowHomePage => 0,
        LastTabCloseBehavior::CloseWindow => 1,
    }
}

fn engine_index(state: &ShellState) -> usize {
    match state.settings.search_engine {
        SearchEngine::Google => 1,
        SearchEngine::Brave => 2,
        _ => 0,
    }
}

fn shield_index(state: &ShellState) -> usize {
    match state.settings.content_blocking.shield_mode {
        ShieldMode::Strict => 0,
        ShieldMode::Standard => 1,
        ShieldMode::Off => 2,
    }
}

fn zoom_index(state: &ShellState) -> usize {
    match state.settings.default_zoom_percent {
        0..=112 => 0,
        113..=137 => 1,
        138..=174 => 2,
        _ => 3,
    }
}

fn parse_bool(value: &str) -> Option<bool> {
    if value.eq_ignore_ascii_case("true")
        || value.eq_ignore_ascii_case("yes")
        || value.eq_ignore_ascii_case("on")
        || value == "1"
    {
        Some(true)
    } else if value.eq_ignore_ascii_case("false")
        || value.eq_ignore_ascii_case("no")
        || value.eq_ignore_ascii_case("off")
        || value == "0"
    {
        Some(false)
    } else {
        None
    }
}

fn parse_zoom_percent(value: &str) -> Option<u16> {
    let trimmed = value.trim().trim_end_matches('%');
    let pct: u16 = trimmed.parse().ok()?;
    matches!(pct, 100 | 125 | 150 | 200).then_some(pct)
}

pub(super) fn parse_theme(value: &str) -> Option<ThemePreference> {
    match value.to_ascii_lowercase().as_str() {
        "dark" => Some(ThemePreference::Dark),
        "light" => Some(ThemePreference::Light),
        "system" => Some(ThemePreference::System),
        _ => None,
    }
}

pub(super) fn parse_accent(value: &str) -> Option<[u8; 3]> {
    match value.to_ascii_lowercase().as_str() {
        "mint" => Some(ACCENT_MINT),
        "blue" => Some(ACCENT_BLUE),
        "peach" => Some(ACCENT_PEACH),
        _ => None,
    }
}

pub(super) fn parse_layout(value: &str) -> Option<LayoutPreference> {
    match value.to_ascii_lowercase().as_str() {
        "vertical" => Some(LayoutPreference::TabsOnSide),
        "horizontal" => Some(LayoutPreference::TabsOnTop),
        _ => None,
    }
}

pub(super) fn parse_engine(value: &str) -> Option<SearchEngine> {
    match value.to_ascii_lowercase().as_str() {
        "duckduckgo" => Some(SearchEngine::DuckDuckGo),
        "google" => Some(SearchEngine::Google),
        "brave search" | "brave" => Some(SearchEngine::Brave),
        _ => None,
    }
}

fn parse_shield(value: &str) -> Option<ShieldMode> {
    match value.to_ascii_lowercase().as_str() {
        "strict" => Some(ShieldMode::Strict),
        "balanced" | "standard" => Some(ShieldMode::Standard),
        "off" => Some(ShieldMode::Off),
        _ => None,
    }
}

fn parse_autoplay(value: &str) -> Option<AutoplayPolicy> {
    match value.to_ascii_lowercase().as_str() {
        "allow" | "allow all" | "allow-all" => Some(AutoplayPolicy::AllowAll),
        "block audio" | "block-audio" | "block audible" | "block-audible" => {
            Some(AutoplayPolicy::BlockAudible)
        }
        "block all" | "block-all" | "block" => Some(AutoplayPolicy::BlockAll),
        _ => None,
    }
}

fn parse_sync_backend(value: &str) -> Option<SyncBackendOption> {
    match value.to_ascii_lowercase().as_str() {
        "local folder" | "localdir" | "local" => Some(SyncBackendOption::LocalDir),
        "webdav" => Some(SyncBackendOption::WebDav),
        "self-hosted http" | "http" => Some(SyncBackendOption::Http),
        "lan pairing" | "lan" => Some(SyncBackendOption::LanPairing),
        _ => None,
    }
}

const fn sync_backend_index(backend: SyncBackendOption) -> usize {
    match backend {
        SyncBackendOption::LocalDir => 0,
        SyncBackendOption::WebDav => 1,
        SyncBackendOption::Http => 2,
        SyncBackendOption::LanPairing => 3,
    }
}

fn parse_last_tab_close(value: &str) -> Option<LastTabCloseBehavior> {
    match value.to_ascii_lowercase().as_str() {
        "show home page" | "show_home_page" => Some(LastTabCloseBehavior::ShowHomePage),
        "close window" | "close_window" => Some(LastTabCloseBehavior::CloseWindow),
        _ => None,
    }
}

/// Map a settings UI `(key, option)` pair into canonical `(wire_key, wire_value)` for `SettingsUpdate`.
#[must_use]
pub(super) fn setting_wire_key_value(key: &str, option: &str) -> (String, String) {
    match key {
        "When closing the last tab" => {
            let v = if option.eq_ignore_ascii_case("close window") {
                "close_window"
            } else {
                "show_home_page"
            };
            ("last_tab_close_behavior".to_owned(), v.to_owned())
        }
        "Tracker protection" => {
            let v = match option.to_ascii_lowercase().as_str() {
                "strict" => "Strict",
                "off" => "Off",
                _ => "Standard",
            };
            ("shield_mode".to_owned(), v.to_owned())
        }
        "Page zoom" => (
            "default_zoom_percent".to_owned(),
            option.trim().trim_end_matches('%').to_owned(),
        ),
        "Open on startup" => (
            "open_on_startup".to_owned(),
            option.to_ascii_lowercase().replace(' ', "_"),
        ),
        "Toolbar density" => ("toolbar_density".to_owned(), option.to_ascii_lowercase()),
        "Show bookmarks bar" => ("bookmarks_bar".to_owned(), option.to_owned()),
        "Confirm before closing" => ("confirm_before_closing".to_owned(), option.to_owned()),
        "Show tab previews" => ("show_tab_previews".to_owned(), option.to_owned()),
        "Restore pinned tabs" => ("restore_pinned_tabs".to_owned(), option.to_owned()),
        _ => (
            key.to_ascii_lowercase().replace([' ', '&', '-'], "_"),
            option.to_ascii_lowercase().replace(' ', "_"),
        ),
    }
}

/// Resolve the [`super::actions::InternalHitTarget`] for a Settings `Select` control option.
#[must_use]
pub(super) fn hit_for_select(key: &str, option: &str) -> super::actions::InternalHitTarget {
    use super::actions::InternalHitTarget;
    let fallback = || {
        let (k, v) = setting_wire_key_value(key, option);
        InternalHitTarget::UpdateSetting { key: k, value: v }
    };
    match key {
        "Theme" => parse_theme(option)
            .map(InternalHitTarget::SelectTheme)
            .unwrap_or_else(fallback),
        "Tab layout" => parse_layout(option)
            .map(InternalHitTarget::SelectLayout)
            .unwrap_or_else(fallback),
        "Accent" => parse_accent(option)
            .map(InternalHitTarget::SelectAccent)
            .unwrap_or_else(fallback),
        "Default engine" => parse_engine(option)
            .map(InternalHitTarget::SelectSearchEngine)
            .unwrap_or_else(fallback),
        _ => fallback(),
    }
}

/// Resolve the [`super::actions::InternalHitTarget`] for a Settings `Toggle` control.
#[must_use]
pub(super) fn hit_for_toggle(key: &str, checked: bool) -> super::actions::InternalHitTarget {
    use super::actions::InternalHitTarget;
    match key {
        "Block ads" => InternalHitTarget::ToggleShield,
        "Online suggestions" => InternalHitTarget::ToggleSearchSuggestions,
        "Ask where to save" => InternalHitTarget::ToggleAskDownloadLocation,
        _ => {
            let next = if checked { "false" } else { "true" };
            let (k, v) = setting_wire_key_value(key, next);
            InternalHitTarget::UpdateSetting { key: k, value: v }
        }
    }
}

/// Apply a live preference mutation from the unified settings UI to [`ShellState`].
///
/// Returns `true` when `key` and `value` matched a known setting update.
pub fn apply_settings_change(state: &mut ShellState, key: &str, value: &str) -> bool {
    match key {
        "Theme" => parse_theme(value)
            .map(|pref| {
                state.settings.theme = pref;
                state.sync_from_settings();
            })
            .is_some(),
        "Accent" => parse_accent(value)
            .map(|rgb| {
                state.settings.accent_rgb = rgb;
                state.sync_from_settings();
            })
            .is_some(),
        "Tab layout" => parse_layout(value)
            .map(|layout| {
                state.settings.layout = layout;
                state.sync_from_settings();
            })
            .is_some(),
        "When closing the last tab" | "last_tab_close_behavior" => parse_last_tab_close(value)
            .map(|behavior| state.settings.last_tab_close_behavior = behavior)
            .is_some(),
        "Default engine" => parse_engine(value)
            .map(|engine| state.settings.search_engine = engine)
            .is_some(),
        "Online suggestions" => parse_bool(value)
            .map(|on| state.settings.search_suggestions = on)
            .is_some(),
        "Tracker protection" => parse_shield(value)
            .map(|mode| state.settings.content_blocking.shield_mode = mode)
            .is_some(),
        "Block ads" => parse_bool(value)
            .map(|on| {
                state.settings.content_blocking.shield_mode = if !on {
                    ShieldMode::Off
                } else if state.settings.content_blocking.shield_mode == ShieldMode::Off {
                    ShieldMode::Standard
                } else {
                    state.settings.content_blocking.shield_mode
                };
            })
            .is_some(),
        "Ask where to save" => parse_bool(value)
            .map(|on| state.settings.ask_download_location = on)
            .is_some(),
        "Page zoom" => parse_zoom_percent(value)
            .map(|pct| state.settings.default_zoom_percent = pct)
            .is_some(),
        "Show home button" => parse_bool(value)
            .map(|on| state.settings.show_home_button = on)
            .is_some(),
        "Home URL" => {
            let trimmed = value.trim();
            if trimmed.is_empty() {
                return false;
            }
            state.settings.home_url = trimmed.to_owned();
            true
        }
        "Check for updates" => parse_bool(value)
            .map(|on| state.settings.check_for_updates = on)
            .is_some(),
        "Max concurrent downloads" => value
            .trim()
            .parse::<u8>()
            .ok()
            .map(|n| state.settings.max_concurrent_downloads = n.clamp(1, 8))
            .is_some(),
        "Autoplay policy" => parse_autoplay(value)
            .map(|policy| state.settings.autoplay_policy = policy)
            .is_some(),
        "Download directory" => {
            let trimmed = value.trim();
            state.settings.download_dir = (!trimmed.is_empty()).then(|| trimmed.to_owned());
            true
        }
        "Crash report endpoint" => {
            let trimmed = value.trim();
            state.settings.crash_report_endpoint =
                (!trimmed.is_empty()).then(|| trimmed.to_owned());
            true
        }
        "Onboarding completed" => parse_bool(value)
            .map(|on| state.settings.onboarding_completed = on)
            .is_some(),
        "Sync enabled" => parse_bool(value)
            .map(|on| {
                state.sync_ui.enabled = on;
                state.sync_ui.status_text = if on {
                    "Sync enabled (pending host)".to_owned()
                } else {
                    "Disabled (local only)".to_owned()
                };
            })
            .is_some(),
        "Sync backend" => parse_sync_backend(value)
            .map(|backend| state.sync_ui.backend = backend)
            .is_some(),
        _ => apply_extra_settings_change(state, key, value),
    }
}

fn apply_extra_settings_change(state: &mut ShellState, key: &str, value: &str) -> bool {
    match key {
        "Open on startup" | "open_on_startup" => {
            let norm = value.trim().to_ascii_lowercase().replace(' ', "_");
            matches!(norm.as_str(), "new_tab" | "continue_session" | "home_page")
                .then(|| state.extra_settings.open_on_startup = norm)
                .is_some()
        }
        "Confirm before closing" | "confirm_before_closing" => parse_bool(value)
            .map(|on| state.extra_settings.confirm_before_closing = on)
            .is_some(),
        "Toolbar density" | "toolbar_density" => {
            let norm = value.trim().to_ascii_lowercase();
            matches!(norm.as_str(), "standard" | "compact" | "comfortable")
                .then(|| state.extra_settings.toolbar_density = norm)
                .is_some()
        }
        "Show bookmarks bar" | "bookmarks_bar" => parse_bool(value)
            .map(|on| state.extra_settings.bookmarks_bar = on)
            .is_some(),
        "Show tab previews" | "show_tab_previews" => parse_bool(value)
            .map(|on| state.extra_settings.show_tab_previews = on)
            .is_some(),
        "Restore pinned tabs" | "restore_pinned_tabs" => parse_bool(value)
            .map(|on| state.extra_settings.restore_pinned_tabs = on)
            .is_some(),
        _ => false,
    }
}
