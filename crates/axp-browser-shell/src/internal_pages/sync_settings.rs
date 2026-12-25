//! `browsr://settings#sync` section types, UI state, and vector renderer.

use axp_browser_proto::{SETTINGS_URL, SettingsCategory};

pub(super) use super::sync_settings_paint::build_sync_panel;

/// Deep-link URL targeting the encrypted sync settings panel.
pub const SYNC_SETTINGS_URL: &str = "browsr://settings#sync";

/// Settings navigation section identifier including deep-linked `#sync`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SettingsSection {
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
    /// Account-free end-to-end encrypted sync (`browsr://settings#sync`).
    Sync,
    /// Download destination and save-prompt preferences.
    Downloads,
}

impl SettingsSection {
    /// All settings sections in display order.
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

    /// Resolve a `browsr://settings` URL (including `#sync` fragment) to a section.
    #[must_use]
    pub fn from_url(url: &str) -> Option<Self> {
        if url == SYNC_SETTINGS_URL {
            Some(Self::Sync)
        } else if url == SETTINGS_URL {
            Some(Self::Appearance)
        } else {
            None
        }
    }

    /// Map this section to its corresponding [`SettingsCategory`].
    #[must_use]
    pub const fn to_category(self) -> SettingsCategory {
        match self {
            Self::Appearance => SettingsCategory::Appearance,
            Self::Search => SettingsCategory::Search,
            Self::ContentBlocking => SettingsCategory::ContentBlocking,
            Self::PrivacySecurity => SettingsCategory::PrivacySecurity,
            Self::Profiles => SettingsCategory::Profiles,
            Self::AgentAxp => SettingsCategory::AgentAxp,
            Self::Sync => SettingsCategory::Sync,
            Self::Downloads => SettingsCategory::Downloads,
        }
    }

    /// Human-readable section title.
    #[must_use]
    pub const fn label(self) -> &'static str {
        self.to_category().label()
    }
}

/// Sync backend options displayed in `browsr://settings#sync`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum SyncBackendOption {
    /// Local filesystem directory backend (`0o700`).
    #[default]
    LocalDir,
    /// WebDAV remote backend over HTTPS.
    WebDav,
    /// Self-hosted HTTP delta server backend.
    Http,
    /// Authenticated LAN pairing exchange.
    LanPairing,
}

impl SyncBackendOption {
    /// All selectable sync backends in display order.
    pub const ALL: &'static [Self] = &[Self::LocalDir, Self::WebDav, Self::Http, Self::LanPairing];

    /// Short display label for the backend card.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::LocalDir => "Local folder",
            Self::WebDav => "WebDAV",
            Self::Http => "Self-hosted HTTP",
            Self::LanPairing => "LAN pairing",
        }
    }

    /// Brief description of the backend transport.
    #[must_use]
    pub const fn description(self) -> &'static str {
        match self {
            Self::LocalDir => "Encrypted local folder",
            Self::WebDav => "HTTPS WebDAV server",
            Self::Http => "Self-hosted HTTP API",
            Self::LanPairing => "Direct LAN pairing code",
        }
    }
}

/// UI state rendered by the `browsr://settings#sync` panel.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SyncSettingsUiState {
    /// Explicit opt-in flag for end-to-end encrypted sync (`false` by default).
    pub enabled: bool,
    /// Selected sync backend option.
    pub backend: SyncBackendOption,
    /// Human-readable sync status line.
    pub status_text: String,
    /// Number of manual "Sync Now" triggers recorded in this session.
    pub sync_now_count: u64,
}

impl Default for SyncSettingsUiState {
    fn default() -> Self {
        Self {
            enabled: false,
            backend: SyncBackendOption::LocalDir,
            status_text: "Disabled (local only)".to_owned(),
            sync_now_count: 0,
        }
    }
}
