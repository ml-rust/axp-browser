//! Shared browser settings schema and atomic symlink-safe persistence.

use std::fs;
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::atomic_fs::{check_path_not_symlink, unique_temp_path, write_and_sync_temp};
use crate::error::ProtoError;
use crate::privacy::ShieldMode;

/// Internal page URL for the first-run onboarding welcome screen.
pub const WELCOME_URL: &str = "browsr://welcome";

/// Internal page URL for browser preferences and settings.
pub const SETTINGS_URL: &str = "browsr://settings";

/// Internal page URL for the bookmark manager.
pub const BOOKMARKS_URL: &str = "browsr://bookmarks";

/// Internal page URL for browsing history.
pub const HISTORY_URL: &str = "browsr://history";

/// Internal page URL for downloads management.
pub const DOWNLOADS_URL: &str = "browsr://downloads";

/// Internal page URL for saved login metadata.
pub const PASSWORDS_URL: &str = "browsr://passwords";

/// Internal page URL for installed extension management.
pub const EXTENSIONS_URL: &str = "browsr://extensions";

/// Internal page URL for local crash reports.
pub const CRASHES_URL: &str = "browsr://crashes";

/// Internal page URL for reporting broken websites.
pub const REPORT_SITE_URL: &str = "browsr://report";

/// Minimum allowed default page zoom percentage.
const MIN_ZOOM_PERCENT: u16 = 80;

/// Minimum allowed concurrent download count.
const MIN_CONCURRENT_DOWNLOADS: u8 = 1;

/// Maximum allowed concurrent download count.
const MAX_CONCURRENT_DOWNLOADS: u8 = 8;

/// Default maximum concurrent download count.
const DEFAULT_CONCURRENT_DOWNLOADS: u8 = 4;

/// Default policy for media autoplay across sites.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum AutoplayPolicy {
    /// Block audible autoplay unless allowed for the site (default).
    #[default]
    BlockAudible,
    /// Block all autoplay including muted media.
    BlockAll,
    /// Allow all media autoplay.
    AllowAll,
}

/// Action taken when the user closes the last open tab in a window.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LastTabCloseBehavior {
    /// Open or navigate to the browser home page (`browsr://home`).
    #[default]
    ShowHomePage,
    /// Close the browser window.
    CloseWindow,
}

/// Maximum allowed default page zoom percentage.
const MAX_ZOOM_PERCENT: u16 = 150;

/// Default accent swatch RGB value (Browsr Teal).
const DEFAULT_ACCENT_RGB: [u8; 3] = [0x08, 0x69, 0x5f];

/// Settings filename stored inside the browser data directory.
const SETTINGS_FILE_NAME: &str = "settings.json";

/// Temporary filename prefix used for atomic settings writes.
const SETTINGS_TEMP_PREFIX: &str = ".settings.json.tmp.";

/// Built-in accent color presets shown in onboarding and appearance settings.
pub const ACCENT_SWATCHES: &[[u8; 3]] = &[
    [0x08, 0x69, 0x5f],
    [0x36, 0x56, 0xc6],
    [0x99, 0x42, 0x25],
    [0x6c, 0x53, 0x76],
    [0x2f, 0x6f, 0x4e],
    [0x9c, 0x6b, 0x1e],
    [0x46, 0x58, 0x69],
    [0xa1, 0x3b, 0x5c],
];

/// Configured default search engine for address-bar queries.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum SearchEngine {
    /// No default search engine configured (default).
    #[default]
    None,
    /// DuckDuckGo search.
    DuckDuckGo,
    /// Kagi search.
    Kagi,
    /// Brave Search.
    Brave,
    /// Startpage search.
    Startpage,
    /// Qwant search.
    Qwant,
    /// Google search.
    Google,
    /// Bing search.
    Bing,
    /// Ecosia search.
    Ecosia,
}

impl SearchEngine {
    /// All selectable search engine options in display order.
    pub const ALL: &'static [Self] = &[
        Self::None,
        Self::DuckDuckGo,
        Self::Kagi,
        Self::Brave,
        Self::Startpage,
        Self::Qwant,
        Self::Google,
        Self::Bing,
        Self::Ecosia,
    ];

    /// Return the human-readable display label for this search engine.
    #[must_use]
    pub const fn label(&self) -> &'static str {
        match self {
            Self::None => "None",
            Self::DuckDuckGo => "DuckDuckGo",
            Self::Kagi => "Kagi",
            Self::Brave => "Brave",
            Self::Startpage => "Startpage",
            Self::Qwant => "Qwant",
            Self::Google => "Google",
            Self::Bing => "Bing",
            Self::Ecosia => "Ecosia",
        }
    }

    /// Build a search URL for `query`, or return `None` when disabled.
    #[must_use]
    pub fn search_url(&self, query: &str) -> Option<String> {
        let base = match self {
            Self::None => return None,
            Self::DuckDuckGo => "https://duckduckgo.com/?q=",
            Self::Kagi => "https://kagi.com/search?q=",
            Self::Brave => "https://search.brave.com/search?q=",
            Self::Startpage => "https://www.startpage.com/do/search?q=",
            Self::Qwant => "https://www.qwant.com/?q=",
            Self::Google => "https://www.google.com/search?q=",
            Self::Bing => "https://www.bing.com/search?q=",
            Self::Ecosia => "https://www.ecosia.org/search?q=",
        };
        let encoded = percent_encode_query(query.trim());
        Some(format!("{base}{encoded}"))
    }
}

/// Preferred browser tab and sidebar layout.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum LayoutPreference {
    /// Horizontal tab strip across the top of the window.
    TabsOnTop,
    /// Vertical tab strip along the side of the window (default).
    #[default]
    TabsOnSide,
    /// Combined sidebar housing navigation controls and tabs.
    UnifiedSidebar,
}

impl LayoutPreference {
    /// All selectable layout preferences in display order.
    pub const ALL: &'static [Self] = &[Self::TabsOnTop, Self::TabsOnSide, Self::UnifiedSidebar];

    /// Return the human-readable display label for this layout.
    #[must_use]
    pub const fn label(&self) -> &'static str {
        match self {
            Self::TabsOnTop => "Tabs on Top",
            Self::TabsOnSide => "Tabs on Side",
            Self::UnifiedSidebar => "Unified Sidebar",
        }
    }
}

/// Preferred UI color theme mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum ThemePreference {
    /// Follow the operating system color scheme (default).
    #[default]
    System,
    /// Force the light theme.
    Light,
    /// Force the dark theme.
    Dark,
}

impl ThemePreference {
    /// All selectable theme preferences in display order.
    pub const ALL: &'static [Self] = &[Self::System, Self::Light, Self::Dark];

    /// Return the human-readable display label for this theme mode.
    #[must_use]
    pub const fn label(&self) -> &'static str {
        match self {
            Self::System => "System",
            Self::Light => "Light",
            Self::Dark => "Dark",
        }
    }
}

/// Built-in content-blocking filter lists available offline and online.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum FilterListKind {
    /// General advertising network blocking list.
    EasyList,
    /// Cross-site tracker and analytics blocking list.
    EasyPrivacy,
    /// Cookie consent banner and GDPR notice blocking list.
    EasyListCookie,
    /// Annoyances, push prompts, and floating chat widget blocking list.
    FanboyAnnoyance,
}

impl FilterListKind {
    /// All built-in filter lists in display order.
    pub const ALL: &'static [Self] = &[
        Self::EasyList,
        Self::EasyPrivacy,
        Self::EasyListCookie,
        Self::FanboyAnnoyance,
    ];

    /// Return the human-readable display label for this filter list.
    #[must_use]
    pub const fn label(&self) -> &'static str {
        match self {
            Self::EasyList => "EasyList",
            Self::EasyPrivacy => "EasyPrivacy",
            Self::EasyListCookie => "EasyList Cookie",
            Self::FanboyAnnoyance => "Fanboy Annoyance",
        }
    }

    /// Return a short description of what this filter list blocks.
    #[must_use]
    pub const fn description(&self) -> &'static str {
        match self {
            Self::EasyList => "Blocks common advertising networks and display ad slots.",
            Self::EasyPrivacy => "Blocks cross-site trackers, analytics beacons, and telemetry.",
            Self::EasyListCookie => "Blocks cookie consent overlays and notice scripts.",
            Self::FanboyAnnoyance => "Blocks push prompts, newsletter popups, and chat widgets.",
        }
    }

    /// Return built-in baseline Adblock rules so toggling works offline immediately.
    #[must_use]
    pub const fn builtin_rules(&self) -> &'static str {
        match self {
            Self::EasyList => {
                "! Built-in EasyList baseline\n\
                 ||doubleclick.net^$third-party\n\
                 ||googlesyndication.com^$third-party\n\
                 ||googleadservices.com^$third-party\n\
                 ||adnxs.com^$third-party\n\
                 ||taboola.com^$third-party\n\
                 ||outbrain.com^$third-party\n\
                 ||criteo.com^$third-party\n\
                 ||pubmatic.com^$third-party\n\
                 ||rubiconproject.com^$third-party\n\
                 ||casalemedia.com^$third-party\n\
                 ##.adsbygoogle\n"
            }
            Self::EasyPrivacy => {
                "! Built-in EasyPrivacy baseline\n\
                 ||google-analytics.com^$third-party\n\
                 ||googletagmanager.com^$third-party\n\
                 ||analytics.tiktok.com^$third-party\n\
                 ||connect.facebook.net^$third-party\n\
                 ||bat.bing.com^$third-party\n\
                 ||scorecardresearch.com^$third-party\n\
                 ||hotjar.com^$third-party\n\
                 ||mixpanel.com^$third-party\n\
                 ||segment.io^$third-party\n\
                 ||clarity.ms^$third-party\n"
            }
            Self::EasyListCookie => {
                "! Built-in EasyList Cookie baseline\n\
                 ||cookiebot.com^$third-party\n\
                 ||onetrust.com^$third-party\n\
                 ||cookielaw.org^$third-party\n\
                 ||consensu.org^$third-party\n\
                 ||didomi.io^$third-party\n\
                 ||usercentrics.eu^$third-party\n\
                 ##.cookie-banner\n\
                 ###onetrust-consent-sdk\n"
            }
            Self::FanboyAnnoyance => {
                "! Built-in Fanboy Annoyance baseline\n\
                 ||cdn.onesignal.com^$third-party\n\
                 ||pushengage.com^$third-party\n\
                 ||intercom.io^$third-party\n\
                 ||drift.com^$third-party\n\
                 ||zopim.com^$third-party\n\
                 ||sumo.com^$third-party\n\
                 ##.newsletter-popup\n\
                 ##.intercom-lightweight-app\n"
            }
        }
    }
}

/// Content-blocking preferences persisted in [`BrowserSettings`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ContentBlockingSettings {
    /// Global shield aggressiveness level.
    pub shield_mode: ShieldMode,
    /// Enabled built-in filter lists.
    pub enabled_lists: Vec<FilterListKind>,
    /// User-supplied Adblock/uBlock filter rule lines.
    pub custom_rules: Vec<String>,
}

impl Default for ContentBlockingSettings {
    fn default() -> Self {
        Self {
            shield_mode: ShieldMode::Standard,
            enabled_lists: vec![FilterListKind::EasyList, FilterListKind::EasyPrivacy],
            custom_rules: Vec::new(),
        }
    }
}

impl ContentBlockingSettings {
    /// Join custom Adblock rules into a single newline-delimited string.
    #[must_use]
    pub fn combined_custom_easylist(&self) -> String {
        self.custom_rules.join("\n")
    }
}

/// Top-level navigation categories inside the settings view.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum SettingsCategory {
    /// Theme, layout, accent color, and zoom preferences.
    Appearance,
    /// Default search engine and suggestion toggles.
    Search,
    /// Shield mode, filter lists, and custom rules.
    ContentBlocking,
    /// Privacy, security, and update-check controls.
    PrivacySecurity,
    /// Browser profile management.
    Profiles,
    /// Agent capability and AXP integration settings.
    AgentAxp,
    /// Account-free end-to-end encrypted profile sync settings.
    Sync,
    /// Download directory and concurrency preferences.
    Downloads,
}

impl SettingsCategory {
    /// All settings categories in sidebar display order.
    pub const ALL: &'static [Self] = &[
        Self::Appearance,
        Self::Search,
        Self::ContentBlocking,
        Self::PrivacySecurity,
        Self::Profiles,
        Self::AgentAxp,
        Self::Sync,
        Self::Downloads,
    ];

    /// Return the human-readable display label for this category.
    #[must_use]
    pub const fn label(&self) -> &'static str {
        match self {
            Self::Appearance => "Appearance",
            Self::Search => "Search",
            Self::ContentBlocking => "Content Blocking",
            Self::PrivacySecurity => "Privacy & Security",
            Self::Profiles => "Profiles",
            Self::AgentAxp => "Agent & AXP",
            Self::Sync => "Sync",
            Self::Downloads => "Downloads",
        }
    }
}

/// Persisted user preferences for the browser shell and network filter.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct BrowserSettings {
    /// Whether the user has completed the initial welcome flow.
    pub onboarding_completed: bool,
    /// Default search engine for non-URL address bar input.
    pub search_engine: SearchEngine,
    /// Whether live search suggestions are enabled.
    pub search_suggestions: bool,
    /// Preferred tab and sidebar layout.
    pub layout: LayoutPreference,
    /// Preferred color theme mode.
    pub theme: ThemePreference,
    /// Accent color as `[r, g, b]`.
    pub accent_rgb: [u8; 3],
    /// Default page zoom percentage (effective range `80..=150`).
    pub default_zoom_percent: u16,
    /// Whether to check for browser updates.
    pub check_for_updates: bool,
    /// Whether to show the optional Home button in the top toolbar.
    pub show_home_button: bool,
    /// Destination URL navigated when clicking the Home button.
    pub home_url: String,
    /// Content-blocking and filter-list settings.
    pub content_blocking: ContentBlockingSettings,
    /// Optional custom directory path for saved downloads.
    #[serde(default)]
    pub download_dir: Option<String>,
    /// Whether to prompt for a save location before starting each download.
    #[serde(default)]
    pub ask_download_location: bool,
    /// Maximum number of concurrent downloads (effective range `1..=8`).
    #[serde(default = "default_max_concurrent_downloads")]
    pub max_concurrent_downloads: u8,
    /// Default media autoplay policy.
    #[serde(default)]
    pub autoplay_policy: AutoplayPolicy,
    /// Optional opt-in crash report upload endpoint URL.
    #[serde(default)]
    pub crash_report_endpoint: Option<String>,
    /// Behavior when closing the last open tab in a window.
    #[serde(default)]
    pub last_tab_close_behavior: LastTabCloseBehavior,
}

const fn default_max_concurrent_downloads() -> u8 {
    DEFAULT_CONCURRENT_DOWNLOADS
}

impl Default for BrowserSettings {
    fn default() -> Self {
        Self {
            onboarding_completed: false,
            search_engine: SearchEngine::None,
            search_suggestions: false,
            layout: LayoutPreference::TabsOnSide,
            theme: ThemePreference::System,
            accent_rgb: DEFAULT_ACCENT_RGB,
            default_zoom_percent: 100,
            check_for_updates: true,
            show_home_button: false,
            home_url: WELCOME_URL.to_owned(),
            content_blocking: ContentBlockingSettings::default(),
            download_dir: None,
            ask_download_location: false,
            max_concurrent_downloads: DEFAULT_CONCURRENT_DOWNLOADS,
            autoplay_policy: AutoplayPolicy::default(),
            crash_report_endpoint: None,
            last_tab_close_behavior: LastTabCloseBehavior::default(),
        }
    }
}

impl BrowserSettings {
    /// Return `default_zoom_percent` clamped to the supported `80..=150` range.
    #[must_use]
    pub const fn clamped_zoom(&self) -> u16 {
        if self.default_zoom_percent < MIN_ZOOM_PERCENT {
            MIN_ZOOM_PERCENT
        } else if self.default_zoom_percent > MAX_ZOOM_PERCENT {
            MAX_ZOOM_PERCENT
        } else {
            self.default_zoom_percent
        }
    }

    /// Return `max_concurrent_downloads` clamped to the supported `1..=8` range.
    #[must_use]
    pub const fn clamped_max_concurrent_downloads(&self) -> u8 {
        if self.max_concurrent_downloads < MIN_CONCURRENT_DOWNLOADS {
            MIN_CONCURRENT_DOWNLOADS
        } else if self.max_concurrent_downloads > MAX_CONCURRENT_DOWNLOADS {
            MAX_CONCURRENT_DOWNLOADS
        } else {
            self.max_concurrent_downloads
        }
    }
}

/// Load [`BrowserSettings`] from `<data_dir>/settings.json`.
///
/// Rejects symlinks on both `data_dir` and `settings.json`. Returns
/// [`BrowserSettings::default`] when the directory or file does not exist.
pub fn load_settings(data_dir: &Path) -> Result<BrowserSettings, ProtoError> {
    if !check_dir_not_symlink(data_dir)? {
        return Ok(BrowserSettings::default());
    }
    let settings_path = data_dir.join(SETTINGS_FILE_NAME);
    if !check_path_not_symlink(&settings_path)? {
        return Ok(BrowserSettings::default());
    }
    let bytes = fs::read(&settings_path).map_err(|err| ProtoError::Io(err.to_string()))?;
    serde_json::from_slice(&bytes).map_err(|err| ProtoError::Serialization(err.to_string()))
}

/// Atomically persist [`BrowserSettings`] to `<data_dir>/settings.json`.
///
/// Rejects symlinks on both `data_dir` and `settings.json`, writes to a
/// unique temporary file, calls `sync_all()`, and renames it into place.
pub fn save_settings(data_dir: &Path, settings: &BrowserSettings) -> Result<(), ProtoError> {
    if !check_dir_not_symlink(data_dir)? {
        fs::create_dir_all(data_dir).map_err(|err| ProtoError::Io(err.to_string()))?;
    }
    let settings_path = data_dir.join(SETTINGS_FILE_NAME);
    let _ = check_path_not_symlink(&settings_path)?;

    let payload = serde_json::to_vec_pretty(settings)
        .map_err(|err| ProtoError::Serialization(err.to_string()))?;
    let temp_path = unique_temp_path(data_dir, SETTINGS_TEMP_PREFIX);

    let write_result = write_and_sync_temp(&temp_path, &payload);
    if let Err(err) = write_result {
        let _ = fs::remove_file(&temp_path);
        return Err(err);
    }

    if let Err(err) = fs::rename(&temp_path, &settings_path) {
        let _ = fs::remove_file(&temp_path);
        return Err(ProtoError::Io(err.to_string()));
    }
    Ok(())
}

fn check_dir_not_symlink(data_dir: &Path) -> Result<bool, ProtoError> {
    check_path_not_symlink(data_dir)
}

fn percent_encode_query(input: &str) -> String {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let mut out = String::with_capacity(input.len());
    for &byte in input.as_bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
            out.push(char::from(byte));
        } else {
            out.push('%');
            out.push(char::from(HEX[usize::from(byte >> 4)]));
            out.push(char::from(HEX[usize::from(byte & 0x0f)]));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};

    static TEST_COUNTER: AtomicU64 = AtomicU64::new(0);

    fn unique_test_dir(name: &str) -> PathBuf {
        let pid = std::process::id();
        let seq = TEST_COUNTER.fetch_add(1, Ordering::Relaxed);
        std::env::temp_dir().join(format!("axp-browser-settings-{name}-{pid}-{seq}"))
    }

    #[test]
    fn defaults_disable_search_engine_and_suggestions() {
        let settings = BrowserSettings::default();
        assert!(!settings.onboarding_completed);
        assert_eq!(settings.search_engine, SearchEngine::None);
        assert!(!settings.search_suggestions);
        assert_eq!(settings.layout, LayoutPreference::TabsOnSide);
        assert_eq!(settings.theme, ThemePreference::System);
        assert_eq!(settings.accent_rgb, [0x08, 0x69, 0x5f]);
        assert_eq!(settings.default_zoom_percent, 100);
        assert!(settings.check_for_updates);
        assert_eq!(settings.content_blocking.shield_mode, ShieldMode::Standard);
        assert_eq!(
            settings.content_blocking.enabled_lists,
            vec![FilterListKind::EasyList, FilterListKind::EasyPrivacy]
        );
        assert!(settings.content_blocking.custom_rules.is_empty());
        assert_eq!(ACCENT_SWATCHES.len(), 8);
        assert_eq!(ACCENT_SWATCHES[0], [0x08, 0x69, 0x5f]);
        assert_eq!(ACCENT_SWATCHES[1], [0x36, 0x56, 0xc6]);
        assert_eq!(ACCENT_SWATCHES[2], [0x99, 0x42, 0x25]);
        assert_eq!(ACCENT_SWATCHES[3], [0x6c, 0x53, 0x76]);
    }

    #[test]
    fn search_engine_urls_encode_query_and_none_returns_none() {
        assert_eq!(SearchEngine::None.search_url("rust browser"), None);
        assert_eq!(
            SearchEngine::DuckDuckGo.search_url("rust & axp"),
            Some("https://duckduckgo.com/?q=rust%20%26%20axp".to_owned())
        );
        assert_eq!(
            SearchEngine::Kagi.search_url("hello"),
            Some("https://kagi.com/search?q=hello".to_owned())
        );
        assert_eq!(SearchEngine::ALL.len(), 9);
    }

    #[test]
    fn zoom_clamping_bounds_to_80_through_150() {
        let low = BrowserSettings {
            default_zoom_percent: 25,
            ..BrowserSettings::default()
        };
        let high = BrowserSettings {
            default_zoom_percent: 300,
            ..BrowserSettings::default()
        };
        let mid = BrowserSettings {
            default_zoom_percent: 125,
            ..BrowserSettings::default()
        };
        assert_eq!(low.clamped_zoom(), 80);
        assert_eq!(high.clamped_zoom(), 150);
        assert_eq!(mid.clamped_zoom(), 125);
    }

    #[test]
    fn json_round_trip_preserves_all_fields() -> Result<(), ProtoError> {
        let settings = BrowserSettings {
            onboarding_completed: true,
            search_engine: SearchEngine::Brave,
            search_suggestions: true,
            layout: LayoutPreference::UnifiedSidebar,
            theme: ThemePreference::Dark,
            accent_rgb: ACCENT_SWATCHES[2],
            default_zoom_percent: 115,
            check_for_updates: false,
            show_home_button: true,
            home_url: "https://example.com".to_owned(),
            content_blocking: ContentBlockingSettings {
                shield_mode: ShieldMode::Strict,
                enabled_lists: vec![
                    FilterListKind::EasyList,
                    FilterListKind::EasyPrivacy,
                    FilterListKind::EasyListCookie,
                ],
                custom_rules: vec![
                    "||ads.example^".to_owned(),
                    "@@||ok.ads.example^".to_owned(),
                ],
            },
            ..BrowserSettings::default()
        };
        let json = serde_json::to_string(&settings)
            .map_err(|err| ProtoError::Serialization(err.to_string()))?;
        let decoded: BrowserSettings = serde_json::from_str(&json)
            .map_err(|err| ProtoError::Serialization(err.to_string()))?;
        assert_eq!(decoded, settings);
        assert_eq!(
            decoded.content_blocking.combined_custom_easylist(),
            "||ads.example^\n@@||ok.ads.example^"
        );
        Ok(())
    }

    #[test]
    fn atomic_save_and_load_round_trip_and_missing_returns_default() -> Result<(), ProtoError> {
        let dir = unique_test_dir("roundtrip");
        let missing = load_settings(&dir)?;
        assert_eq!(missing, BrowserSettings::default());

        let updated = BrowserSettings {
            onboarding_completed: true,
            search_engine: SearchEngine::DuckDuckGo,
            default_zoom_percent: 110,
            ..BrowserSettings::default()
        };
        save_settings(&dir, &updated)?;
        let loaded = load_settings(&dir)?;
        assert_eq!(loaded, updated);

        let _ = fs::remove_dir_all(&dir);
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn symlink_dir_and_symlink_file_are_rejected() -> Result<(), Box<dyn std::error::Error>> {
        use std::os::unix::fs::symlink;

        let base = unique_test_dir("symlink");
        let real_dir = base.join("real");
        let link_dir = base.join("link");
        fs::create_dir_all(&real_dir)?;
        symlink(&real_dir, &link_dir)?;

        assert!(matches!(
            load_settings(&link_dir),
            Err(ProtoError::SymlinkRejected(_))
        ));
        assert!(matches!(
            save_settings(&link_dir, &BrowserSettings::default()),
            Err(ProtoError::SymlinkRejected(_))
        ));

        let real_file = base.join("target.json");
        fs::write(&real_file, "{}")?;
        let settings_file = real_dir.join(SETTINGS_FILE_NAME);
        symlink(&real_file, &settings_file)?;

        assert!(matches!(
            load_settings(&real_dir),
            Err(ProtoError::SymlinkRejected(_))
        ));
        assert!(matches!(
            save_settings(&real_dir, &BrowserSettings::default()),
            Err(ProtoError::SymlinkRejected(_))
        ));

        let _ = fs::remove_dir_all(&base);
        Ok(())
    }

    #[test]
    fn serde_backward_compat_defaults_new_fields() -> Result<(), ProtoError> {
        let legacy_json = r#"{"onboarding_completed":true,"default_zoom_percent":120}"#;
        let decoded: BrowserSettings = serde_json::from_str(legacy_json)
            .map_err(|err| ProtoError::Serialization(err.to_string()))?;
        assert!(decoded.onboarding_completed);
        assert_eq!(decoded.default_zoom_percent, 120);
        assert_eq!(decoded.download_dir, None);
        assert!(!decoded.ask_download_location);
        assert_eq!(decoded.max_concurrent_downloads, 4);
        assert_eq!(decoded.autoplay_policy, AutoplayPolicy::BlockAudible);
        assert_eq!(decoded.crash_report_endpoint, None);
        assert_eq!(decoded.clamped_max_concurrent_downloads(), 4);

        let low = BrowserSettings {
            max_concurrent_downloads: 0,
            ..BrowserSettings::default()
        };
        assert_eq!(low.clamped_max_concurrent_downloads(), 1);
        let high = BrowserSettings {
            max_concurrent_downloads: 99,
            ..BrowserSettings::default()
        };
        assert_eq!(high.clamped_max_concurrent_downloads(), 8);
        Ok(())
    }
}
