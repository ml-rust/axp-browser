//! `browsr://settings#sync` section types, UI state, and vector renderer.

use axp_browser_proto::{SETTINGS_URL, SettingsCategory};

use crate::chrome::PixelRect;
use crate::chrome_font::GLYPH_H;
use crate::chrome_paint::ChromePalette;
use crate::chrome_vector::VectorPainter;
use crate::model::ShellState;

use super::actions::InternalHitTarget;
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
            Self::LocalDir => "LocalDir",
            Self::WebDav => "WebDav",
            Self::Http => "Http",
            Self::LanPairing => "LanPairing",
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

/// Build the vector scene for `SettingsCategory::Sync` / `browsr://settings#sync`.
#[allow(clippy::too_many_arguments)]
pub(super) fn build_sync_panel(
    mut painter: Option<&mut VectorPainter>,
    scene: &mut PageScene,
    state: &ShellState,
    x: u32,
    mut y: u32,
    w: u32,
    palette: &ChromePalette,
    accent: [u8; 4],
) {
    let sync = &state.sync_ui;
    y = build_toggle_row(
        painter.as_deref_mut(),
        scene,
        PixelRect {
            x,
            y,
            width: w,
            height: 38,
        },
        "Enable E2E encrypted sync (opt-in)",
        sync.enabled,
        InternalHitTarget::ToggleSyncEnabled,
        palette,
        accent,
    );
    y = y.saturating_add(16);
    y = build_sync_backend_cards(
        painter.as_deref_mut(),
        scene,
        sync.backend,
        x,
        y,
        w,
        palette,
        accent,
    );

    let status_card = PixelRect {
        x,
        y,
        width: w,
        height: 54,
    };
    paint_option_card(painter.as_deref_mut(), status_card, false, palette, accent);
    let summary = if sync.enabled {
        format!(
            "E2E Encrypted ({}) - {}",
            sync.backend.label(),
            sync.status_text
        )
    } else {
        "E2E Encrypted Sync disabled (account-free, opt-in)".to_owned()
    };
    scene.text(
        status_card.x.saturating_add(14),
        status_card.y.saturating_add(13),
        status_card.width.saturating_sub(28),
        1,
        palette.text,
        summary,
    );
    scene.text(
        status_card.x.saturating_add(14),
        status_card.y.saturating_add(31),
        status_card.width.saturating_sub(28),
        1,
        palette.text_muted,
        format!("Manual sync runs: {}", sync.sync_now_count),
    );
    y = status_card.y.saturating_add(status_card.height + 16);

    let btn = PixelRect {
        x,
        y,
        width: 120,
        height: 34,
    };
    if let Some(p) = painter {
        let bg = if sync.enabled {
            accent
        } else {
            palette.hover_bg
        };
        p.fill_rounded_rect(btn, 8.0, bg);
    }
    let btn_fg = if sync.enabled {
        [255, 255, 255, 255]
    } else {
        palette.text_muted
    };
    scene.text(
        btn.x.saturating_add(28),
        btn.y.saturating_add(btn.height.saturating_sub(GLYPH_H) / 2),
        btn.width.saturating_sub(32),
        1,
        btn_fg,
        "Sync Now",
    );
    scene.hit(btn, InternalHitTarget::SyncNow);
}

#[allow(clippy::too_many_arguments)]
fn build_sync_backend_cards(
    mut painter: Option<&mut VectorPainter>,
    scene: &mut PageScene,
    selected: SyncBackendOption,
    x: u32,
    mut y: u32,
    w: u32,
    palette: &ChromePalette,
    accent: [u8; 4],
) -> u32 {
    scene.text(x, y, w, 1, palette.text_muted, "SYNC BACKEND");
    y = y.saturating_add(14);
    let gap = 8u32;
    let card_w = w.saturating_sub(gap) / 2;
    let card_h = 48u32;
    for (idx, &opt) in SyncBackendOption::ALL.iter().enumerate() {
        let col = (idx as u32) % 2;
        let row = (idx as u32) / 2;
        let card = PixelRect {
            x: x.saturating_add(col.saturating_mul(card_w.saturating_add(gap))),
            y: y.saturating_add(row.saturating_mul(card_h.saturating_add(gap))),
            width: card_w,
            height: card_h,
        };
        paint_option_card(
            painter.as_deref_mut(),
            card,
            selected == opt,
            palette,
            accent,
        );
        scene.text(
            card.x.saturating_add(12),
            card.y.saturating_add(11),
            card.width.saturating_sub(24),
            1,
            palette.text,
            opt.label(),
        );
        scene.text(
            card.x.saturating_add(12),
            card.y.saturating_add(27),
            card.width.saturating_sub(24),
            1,
            palette.text_muted,
            opt.description(),
        );
        scene.hit(card, InternalHitTarget::SelectSyncBackend(opt));
    }
    y.saturating_add(card_h.saturating_mul(2).saturating_add(gap + 18))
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
    palette: &ChromePalette,
    accent: [u8; 4],
) {
    let dir_label = state
        .settings
        .download_dir
        .as_deref()
        .filter(|s| !s.is_empty())
        .unwrap_or("Default system Downloads folder");
    let card = PixelRect {
        x,
        y,
        width: w,
        height: 62,
    };
    paint_option_card(painter.as_deref_mut(), card, false, palette, accent);
    let btn_w = 88u32;
    let btn_h = 30u32;
    let btn = PixelRect {
        x: card.x.saturating_add(card.width).saturating_sub(btn_w + 12),
        y: card.y.saturating_add(card.height.saturating_sub(btn_h) / 2),
        width: btn_w,
        height: btn_h,
    };
    if let Some(p) = painter.as_deref_mut() {
        p.fill_rounded_rect(btn, 6.0, accent);
    }
    scene.text(
        card.x.saturating_add(14),
        card.y.saturating_add(12),
        card.width.saturating_sub(btn_w + 34),
        1,
        palette.text_muted,
        "DOWNLOAD LOCATION",
    );
    scene.text(
        card.x.saturating_add(14),
        card.y.saturating_add(32),
        card.width.saturating_sub(btn_w + 34),
        1,
        palette.text,
        dir_label,
    );
    scene.text(
        btn.x.saturating_add(14),
        btn.y.saturating_add(btn.height.saturating_sub(GLYPH_H) / 2),
        btn.width.saturating_sub(20),
        1,
        [255, 255, 255, 255],
        "Change\u{2026}",
    );
    scene.hit(btn, InternalHitTarget::ChangeDownloadDir);

    y = card.y.saturating_add(card.height + 12);
    build_toggle_row(
        painter,
        scene,
        PixelRect {
            x,
            y,
            width: w,
            height: 44,
        },
        "Ask where to save each file before downloading",
        state.settings.ask_download_location,
        InternalHitTarget::ToggleAskDownloadLocation,
        palette,
        accent,
    );
}
