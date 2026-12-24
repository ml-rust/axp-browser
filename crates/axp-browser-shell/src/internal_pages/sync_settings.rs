//! `browsr://settings#sync` section types, UI state, and vector renderer.

use axp_browser_proto::{SETTINGS_URL, SettingsCategory};

use crate::model::ShellState;
use crate::shell::paint::ShellPalette;
use crate::shell::vector::VectorPainter;

use super::actions::InternalHitTarget;
pub(super) use super::sync_settings_paint::build_sync_panel;
use super::sync_settings_paint::rect;
use super::widgets::{PageScene, build_toggle_row, paint_option_card};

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

/// Build the vector scene for `SettingsCategory::Downloads`.
#[allow(clippy::too_many_arguments)]
pub(super) fn build_downloads_panel(
    mut painter: Option<&mut VectorPainter>,
    scene: &mut PageScene,
    state: &ShellState,
    x: u32,
    mut y: u32,
    w: u32,
    palette: &ShellPalette,
    accent: [u8; 4],
) {
    let dir_label = state
        .settings
        .download_dir
        .as_deref()
        .filter(|s| !s.is_empty())
        .unwrap_or("Default system Downloads folder");
    let card = rect(x, y, w, 62);
    paint_option_card(painter.as_deref_mut(), card, false, palette, accent);
    let btn_w = 88u32;
    let btn_h = 30u32;
    let btn = rect(
        card.x + card.width.saturating_sub(btn_w + 12),
        card.y + (card.height - btn_h) / 2,
        btn_w,
        btn_h,
    );
    if let Some(p) = painter.as_deref_mut() {
        p.fill_rounded_rect(btn, 6.0, accent);
    }
    scene.text(
        card.x + 14,
        card.y + 12,
        card.width.saturating_sub(btn_w + 34),
        1,
        palette.text_muted,
        "DOWNLOAD LOCATION",
    );
    scene.text(
        card.x + 14,
        card.y + 32,
        card.width.saturating_sub(btn_w + 34),
        1,
        palette.text,
        dir_label,
    );
    scene.text_centered(btn, 1, palette.on_accent, "Change\u{2026}");
    scene.hit(btn, InternalHitTarget::ChangeDownloadDir);

    y = card.y.saturating_add(card.height + 12);
    build_toggle_row(
        painter,
        scene,
        rect(x, y, w, 44),
        "Ask where to save each file before downloading",
        state.settings.ask_download_location,
        InternalHitTarget::ToggleAskDownloadLocation,
        palette,
        accent,
    );
}
