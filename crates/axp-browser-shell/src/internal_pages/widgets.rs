//! Shared vector widgets, theme palette helpers, and hit-map conversion for `browsr://` pages.

use crate::interaction::{InternalHitKind, InternalPageHit, UiInteractionState};
use crate::model::ThemeMode;
use crate::shell::font_bitmap::GLYPH_H;
use crate::shell::layout::PixelRect;
use crate::shell::paint::ShellPalette;
use crate::shell::vector::VectorPainter;
use crate::tokens::tokens_for_theme;

use super::actions::InternalHitTarget;

const CARD_RADIUS: f64 = 12.0;

pub(super) struct HitBox {
    pub(super) rect: PixelRect,
    pub(super) target: InternalHitTarget,
}

pub(super) struct LabelOp {
    pub(super) x: u32,
    pub(super) y: u32,
    pub(super) max_w: u32,
    pub(super) scale: u32,
    pub(super) color: [u8; 4],
    pub(super) text: String,
}

pub(super) struct PageScene {
    pub(super) hits: Vec<HitBox>,
    pub(super) labels: Vec<LabelOp>,
}

impl PageScene {
    pub(super) fn new() -> Self {
        Self {
            hits: Vec::new(),
            labels: Vec::new(),
        }
    }

    pub(super) fn hit(&mut self, rect: PixelRect, target: InternalHitTarget) {
        if rect.width > 0 && rect.height > 0 {
            self.hits.push(HitBox { rect, target });
        }
    }

    pub(super) fn text(
        &mut self,
        x: u32,
        y: u32,
        max_w: u32,
        scale: u32,
        color: [u8; 4],
        text: impl Into<String>,
    ) {
        if max_w > 0 {
            self.labels.push(LabelOp {
                x,
                y,
                max_w,
                scale,
                color,
                text: text.into(),
            });
        }
    }

    pub(super) fn text_centered(
        &mut self,
        rect: PixelRect,
        scale: u32,
        color: [u8; 4],
        text: impl Into<String>,
    ) {
        let s = text.into();
        let sc = scale.max(1);
        let tw = crate::shell::font_vector::measure_text_width(&s, sc as f32).ceil() as u32;
        let x = rect.x.saturating_add(rect.width.saturating_sub(tw) / 2);
        let text_h = GLYPH_H.saturating_mul(sc);
        let y = rect
            .y
            .saturating_add(rect.height.saturating_sub(text_h) / 2);
        let max_w = rect.x.saturating_add(rect.width).saturating_sub(x);
        self.text(x, y, max_w, sc, color, s);
    }

    /// Convert collected hit boxes into [`InternalPageHit`] entries for `FrameHitMap` caching.
    pub(super) fn to_internal_page_hits(&self) -> Vec<InternalPageHit> {
        self.hits
            .iter()
            .map(|hb| InternalPageHit {
                id: internal_hit_id(&hb.target),
                rect: hb.rect,
                kind: internal_hit_kind(&hb.target),
                target: hb.target.clone(),
            })
            .collect()
    }
}

/// Derive a stable string identifier for an [`InternalHitTarget`].
#[must_use]
pub(super) fn internal_hit_id(target: &InternalHitTarget) -> String {
    match target {
        InternalHitTarget::SelectSearchEngine(e) => format!("engine:{e:?}"),
        InternalHitTarget::ToggleSearchSuggestions => "toggle:search_suggestions".to_owned(),
        InternalHitTarget::SelectLayout(l) => format!("layout:{l:?}"),
        InternalHitTarget::SelectAccent([r, g, b]) => format!("accent:{r:02x}{g:02x}{b:02x}"),
        InternalHitTarget::ToggleShield => "toggle:shield".to_owned(),
        InternalHitTarget::ToggleCheckForUpdates => "toggle:updates".to_owned(),
        InternalHitTarget::StartBrowsing => "action:start_browsing".to_owned(),
        InternalHitTarget::OnboardingSkip => "action:onboarding_skip".to_owned(),
        InternalHitTarget::OnboardingNext => "action:onboarding_next".to_owned(),
        InternalHitTarget::SelectSettingsCategory(c) => format!("cat:{c:?}"),
        InternalHitTarget::SelectTheme(t) => format!("theme:{t:?}"),
        InternalHitTarget::ZoomOut => "zoom:out".to_owned(),
        InternalHitTarget::ZoomIn => "zoom:in".to_owned(),
        InternalHitTarget::ToggleFilterList(l) => format!("filter:{l:?}"),
        InternalHitTarget::FocusCustomRuleInput => "input:custom_rule".to_owned(),
        InternalHitTarget::FocusFilterInput => "input:filter".to_owned(),
        InternalHitTarget::AddCustomRule => "action:add_rule".to_owned(),
        InternalHitTarget::RemoveCustomRule(i) => format!("action:rm_rule:{i}"),
        InternalHitTarget::ToggleExtensionEnabled(i) => format!("ext:toggle:{i}"),
        InternalHitTarget::ToggleSyncEnabled => "sync:toggle".to_owned(),
        InternalHitTarget::SelectSyncBackend(b) => format!("sync:backend:{b:?}"),
        InternalHitTarget::SyncNow => "sync:now".to_owned(),
        InternalHitTarget::ChangeDownloadDir => "dl:dir".to_owned(),
        InternalHitTarget::ToggleAskDownloadLocation => "toggle:ask_dl".to_owned(),
        InternalHitTarget::RevokeSitePermission(i) => format!("perm:revoke:{i}"),
        InternalHitTarget::ClearSitePermissions => "perm:clear".to_owned(),
        InternalHitTarget::DeleteCrashReport(i) => format!("crash:del:{i}"),
        InternalHitTarget::ClearCrashReports => "crash:clear".to_owned(),
        InternalHitTarget::SelectReportCategory(c) => format!("report:{c:?}"),
        InternalHitTarget::PauseDownload(id) => format!("dl:pause:{id}"),
        InternalHitTarget::ResumeDownload(id) => format!("dl:resume:{id}"),
        InternalHitTarget::CancelDownload(id) => format!("dl:cancel:{id}"),
        InternalHitTarget::RetryDownload(id) => format!("dl:retry:{id}"),
        InternalHitTarget::ClearFinishedDownloads => "dl:clear".to_owned(),
        InternalHitTarget::OpenDownloadFolder(id) => format!("dl:open:{id}"),
        InternalHitTarget::FocusOmnibox | InternalHitTarget::FocusHomeSearch => {
            "input:home_search".to_owned()
        }
        InternalHitTarget::NavigateUrl { url, .. } => format!("nav:{url}"),
        InternalHitTarget::GoBack => "action:go_back".to_owned(),
        InternalHitTarget::AgentPause => "agent:pause".to_owned(),
        InternalHitTarget::AgentResume => "agent:resume".to_owned(),
        InternalHitTarget::AgentTakeover => "agent:takeover".to_owned(),
        InternalHitTarget::AgentDisconnect => "agent:disconnect".to_owned(),
        InternalHitTarget::OpenDialog(id) => format!("dialog:{id}"),
        InternalHitTarget::UpdateSetting { key, value } => format!("setting:{key}={value}"),
        InternalHitTarget::RemoveBookmark(i) => format!("bm:rm:{i}"),
        InternalHitTarget::RemoveExtension(i) => format!("ext:rm:{i}"),
        InternalHitTarget::OpenDevTools => "devtools:open".to_owned(),
        InternalHitTarget::SwitchProfile(i) => format!("profile:switch:{i}"),
        InternalHitTarget::SwitchWorkspace(i) => format!("space:switch:{i}"),
        InternalHitTarget::CloseTab(id) => format!("tab:close:{id}"),
    }
}

/// Classify an [`InternalHitTarget`] into its [`InternalHitKind`] for cursor and focus styling.
#[must_use]
pub(super) const fn internal_hit_kind(target: &InternalHitTarget) -> InternalHitKind {
    match target {
        InternalHitTarget::FocusCustomRuleInput
        | InternalHitTarget::FocusFilterInput
        | InternalHitTarget::FocusOmnibox
        | InternalHitTarget::FocusHomeSearch => InternalHitKind::TextInput,
        InternalHitTarget::ToggleSearchSuggestions
        | InternalHitTarget::ToggleShield
        | InternalHitTarget::ToggleCheckForUpdates
        | InternalHitTarget::ToggleFilterList(_)
        | InternalHitTarget::ToggleExtensionEnabled(_)
        | InternalHitTarget::ToggleSyncEnabled
        | InternalHitTarget::ToggleAskDownloadLocation => InternalHitKind::Toggle,
        InternalHitTarget::NavigateUrl { .. }
        | InternalHitTarget::SelectSettingsCategory(_)
        | InternalHitTarget::OpenDialog(_) => InternalHitKind::Link,
        InternalHitTarget::SelectAccent(_)
        | InternalHitTarget::SelectSyncBackend(_)
        | InternalHitTarget::SelectReportCategory(_) => InternalHitKind::Card,
        _ => InternalHitKind::Button,
    }
}

/// Paint hover, pressed, and 2px keyboard-focus visuals over matching internal-page controls.
pub(super) fn paint_internal_interaction_overlays(
    painter: &mut VectorPainter,
    hits: &[InternalPageHit],
    interaction: &UiInteractionState,
    palette: &ShellPalette,
    accent: [u8; 4],
) {
    let hover_tint = [
        palette.hover_bg[0],
        palette.hover_bg[1],
        palette.hover_bg[2],
        96,
    ];
    let press_tint = [
        palette.press_bg[0],
        palette.press_bg[1],
        palette.press_bg[2],
        140,
    ];
    for hit in hits {
        let hovered = interaction.is_internal_hovered(&hit.id);
        let pressed = interaction.is_internal_pressed(&hit.id);
        let focused = interaction.is_internal_focused(&hit.id);
        if !hovered && !pressed && !focused {
            continue;
        }
        let is_home_pill = hit.id == "input:home_search";
        let radius = if is_home_pill {
            f64::from(hit.rect.height) * 0.5
        } else {
            match hit.kind {
                InternalHitKind::Toggle => f64::from(hit.rect.height) * 0.5,
                InternalHitKind::TextInput => 10.0,
                InternalHitKind::Card => CARD_RADIUS,
                InternalHitKind::Button | InternalHitKind::Link => 8.0,
            }
        };
        if is_home_pill {
            if hovered && !pressed && !focused {
                painter.fill_rounded_rect(hit.rect, radius, hover_tint);
            }
            continue;
        }
        if pressed {
            painter.fill_rounded_rect(hit.rect, radius, press_tint);
            painter.stroke_rounded_rect(hit.rect, radius, 1.5, accent);
        } else if hovered {
            painter.fill_rounded_rect(hit.rect, radius, hover_tint);
            painter.stroke_rounded_rect(hit.rect, radius, 1.0, palette.divider);
        }
        if focused {
            let ring = PixelRect {
                x: hit.rect.x.saturating_sub(2),
                y: hit.rect.y.saturating_sub(2),
                width: hit.rect.width.saturating_add(4),
                height: hit.rect.height.saturating_add(4),
            };
            painter.stroke_rounded_rect(ring, radius + 2.0, 2.0, accent);
        }
    }
}

pub(super) fn paint_option_card(
    painter: Option<&mut VectorPainter>,
    rect: PixelRect,
    selected: bool,
    palette: &ShellPalette,
    accent: [u8; 4],
) {
    let Some(p) = painter else {
        return;
    };
    let bg = if selected {
        palette.tint
    } else {
        palette.panel
    };
    let border = if selected { accent } else { palette.divider };
    let sw = if selected { 1.5 } else { 1.0 };
    p.fill_rounded_rect(rect, CARD_RADIUS.min(f64::from(rect.height) * 0.35), bg);
    p.stroke_rounded_rect(
        rect,
        CARD_RADIUS.min(f64::from(rect.height) * 0.35),
        sw,
        border,
    );
}

/// Build an active [`ShellPalette`] from [`tokens_for_theme`] for `theme`.
#[must_use]
pub(super) fn theme_palette(theme: ThemeMode) -> ShellPalette {
    let t = tokens_for_theme(theme);
    let (tls_warn, banner_bg, banner_text, press_bg) = match theme {
        ThemeMode::Light => (
            [188, 120, 24, 255],
            [236, 178, 56, 255],
            [30, 24, 12, 255],
            [0xcd, 0xda, 0xdd, 0xff],
        ),
        ThemeMode::Dark | ThemeMode::System => (
            [232, 164, 52, 255],
            [204, 134, 24, 255],
            [24, 18, 8, 255],
            [0x1f, 0x28, 0x30, 0xff],
        ),
    };
    ShellPalette {
        bg: t.shell,
        panel: t.panel,
        sidebar_bg: t.shell,
        sidebar_top: t.panel,
        omnibox_bg: t.shell,
        input_bg: t.canvas,
        input_border: t.separator,
        border_hairline: t.border_hairline,
        raised: t.raised,
        tint: t.tint,
        on_accent: t.on_accent,
        info: t.info,
        tab_active_bg: t.panel,
        hover_bg: t.hover,
        press_bg,
        divider: t.separator,
        text: t.ink,
        text_muted: t.secondary,
        tls_ok: t.focus_ring,
        tls_warn,
        banner_bg,
        banner_text,
        content_bg: t.canvas,
        overlay_bg: [t.panel[0], t.panel[1], t.panel[2], 244],
        overlay_border: t.separator,
    }
}
