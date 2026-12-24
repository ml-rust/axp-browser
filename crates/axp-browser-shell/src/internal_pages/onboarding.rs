//! Eight-step first-launch onboarding flow matching the Browsr prototype.

use axp_browser_proto::{ShieldMode, ThemePreference};

use crate::chrome::PixelRect;
use crate::chrome_font_vector::ChromeFont;
use crate::chrome_icons::draw_browsr_logo;
use crate::chrome_paint::ChromePalette;
use crate::chrome_vector::VectorPainter;
use crate::model::{ShellState, ThemeMode};
use crate::tokens::RADIUS_CONTROL_PX;

use super::actions::InternalHitTarget;
use super::settings_pages::{StyledLabel, emit_text, emit_text_centered};
use super::widgets::PageScene;

const CARD_MAX_W_PX: u32 = 480;
const CARD_PAD_V_PX: u32 = 32;
const CARD_PAD_H_PX: u32 = 36;
const BRAND_LOGO_SIZE: f64 = 28.0;
const BRAND_ROW_H_PX: u32 = 32;
const BRAND_TO_DOTS_GAP_PX: u32 = 18;
const DOT_COUNT: usize = 8;
const DOT_GAP_PX: u32 = 5;
const DOT_H_PX: u32 = 3;
const DOTS_TO_TITLE_GAP_PX: u32 = 24;
const TITLE_H_PX: u32 = 42;
const TITLE_TO_BODY_GAP_PX: u32 = 12;
const BODY_H_PX: u32 = 20;
const DETAIL_TOP_GAP_PX: u32 = 12;
const DETAIL_H_PX: u32 = 18;
const FOOTER_TOP_GAP_PX: u32 = 28;
const CTA_H_PX: u32 = 40;
const CTA_MIN_W_PX: u32 = 148;
const SKIP_W_PX: u32 = 84;
const FOOTER_BTN_GAP_PX: u32 = 10;
const CTA_RADIUS_PX: f64 = RADIUS_CONTROL_PX as f64;
const FROST_ALPHA: u8 = 237; // 93% opacity matching prototype `color-mix(..., 93%, transparent)`.
const CARD_RADIUS_PX: f64 = 24.0;
const SKIP_LABEL: &str = "Skip";

/// Ordered route identifiers for the 8-step first-launch onboarding sequence.
pub const ONBOARDING_ROUTES: &[&str] = &[
    "welcome",
    "on-import",
    "on-profile",
    "on-appearance",
    "on-default",
    "on-privacy",
    "on-discover",
    "on-complete",
];

/// Static copy and transition metadata for a single onboarding step.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OnboardingStepSpec {
    /// Route identifier matching an entry in [`ONBOARDING_ROUTES`].
    pub id: &'static str,
    /// Zero-based position in the 8-step sequence.
    pub index: usize,
    /// Primary heading displayed inside the onboarding card.
    pub title: &'static str,
    /// Supporting body copy displayed below the heading.
    pub body: &'static str,
    /// Label for the centered primary action button.
    pub cta_label: &'static str,
    /// Route identifier navigated to when advancing past this step.
    pub next_route: &'static str,
}

const ONBOARDING_SPECS: &[OnboardingStepSpec] = &[
    OnboardingStepSpec {
        id: "welcome",
        index: 0,
        title: "Make it yours.",
        body: "Start with a local profile. No account required.",
        cta_label: "Get started",
        next_route: "on-import",
    },
    OnboardingStepSpec {
        id: "on-import",
        index: 1,
        title: "Bring your favourites.",
        body: "Move bookmarks and nested folders at your own pace.",
        cta_label: "Continue",
        next_route: "on-profile",
    },
    OnboardingStepSpec {
        id: "on-profile",
        index: 2,
        title: "A place of your own.",
        body: "Your profile keeps its history and logins on this device.",
        cta_label: "Continue",
        next_route: "on-appearance",
    },
    OnboardingStepSpec {
        id: "on-appearance",
        index: 3,
        title: "Choose your look.",
        body: "Follow your device or set a theme for this profile.",
        cta_label: "Continue",
        next_route: "on-default",
    },
    OnboardingStepSpec {
        id: "on-default",
        index: 4,
        title: "Open links here?",
        body: "You can change the default at any time.",
        cta_label: "Continue",
        next_route: "on-privacy",
    },
    OnboardingStepSpec {
        id: "on-privacy",
        index: 5,
        title: "Private from the start.",
        body: "Start with tracker blocking and isolated site data.",
        cta_label: "Continue",
        next_route: "on-discover",
    },
    OnboardingStepSpec {
        id: "on-discover",
        index: 6,
        title: "Explore at your pace.",
        body: "Split pages, organize spaces or connect your own AI later. AI starts off.",
        cta_label: "Continue",
        next_route: "on-complete",
    },
    OnboardingStepSpec {
        id: "on-complete",
        index: 7,
        title: "Ready to explore.",
        body: "Your first space is ready. Open a new tab to get started.",
        cta_label: "Start browsing",
        next_route: "home",
    },
];

/// Look up the static specification for an onboarding route identifier.
#[must_use]
pub fn onboarding_step(id: &str) -> Option<OnboardingStepSpec> {
    ONBOARDING_SPECS.iter().copied().find(|spec| spec.id == id)
}

/// Mutable user selections captured across the 8-step onboarding flow.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OnboardingState {
    /// Zero-based index of the active step (`0..ONBOARDING_ROUTES.len()`).
    pub step_index: usize,
    /// Selected browser or preset to import bookmarks from.
    pub import_from: String,
    /// Display name for the initial local profile.
    pub profile_name: String,
    /// Selected theme option (`"System"`, `"Dark"`, or `"Light"`).
    pub theme_choice: String,
    /// Whether the user requested setting Browsr as the default browser.
    pub request_default: bool,
    /// Whether tracker blocking starts enabled.
    pub block_trackers: bool,
    /// Whether third-party cookies are isolated by default.
    pub separate_cookies: bool,
    /// Whether to display keyboard shortcut tips after onboarding.
    pub show_shortcut_tips: bool,
}

impl Default for OnboardingState {
    fn default() -> Self {
        Self {
            step_index: 0,
            import_from: "Start fresh".to_string(),
            profile_name: "Personal".to_string(),
            theme_choice: "System".to_string(),
            request_default: false,
            block_trackers: true,
            separate_cookies: true,
            show_shortcut_tips: false,
        }
    }
}

impl OnboardingState {
    /// Advance to the next onboarding step, returning the destination route id.
    ///
    /// When already on the final step (`"on-complete"`), keeps `step_index` clamped
    /// at the last index and returns `"home"`.
    pub fn advance(&mut self) -> &'static str {
        let last_idx = ONBOARDING_ROUTES.len().saturating_sub(1);
        if self.step_index >= last_idx {
            self.step_index = last_idx;
            return "home";
        }
        self.step_index = self.step_index.saturating_add(1);
        ONBOARDING_ROUTES
            .get(self.step_index)
            .copied()
            .unwrap_or("home")
    }

    /// Return to the previous onboarding step, clamping at `"welcome"`.
    pub fn back(&mut self) -> &'static str {
        self.step_index = self.step_index.saturating_sub(1);
        ONBOARDING_ROUTES
            .get(self.step_index)
            .copied()
            .unwrap_or("welcome")
    }

    /// Apply captured onboarding choices to `state` and navigate `route_nav` to `"home"`.
    pub fn commit_to_shell(&self, state: &mut ShellState) {
        let (pref, mode) = match self.theme_choice.as_str() {
            "Light" => (ThemePreference::Light, ThemeMode::Light),
            "Dark" => (ThemePreference::Dark, ThemeMode::Dark),
            _ => (ThemePreference::System, ThemeMode::System),
        };
        state.settings.theme = pref;
        state.theme_mode = mode;
        state.settings.content_blocking.shield_mode = if self.block_trackers {
            ShieldMode::Standard
        } else {
            ShieldMode::Off
        };
        state.settings.onboarding_completed = true;
        state.route_nav.navigate("home", true);
    }
}

struct CardLayout {
    card: PixelRect,
    inner_x: u32,
    inner_w: u32,
    brand_y: u32,
    dots_y: u32,
    title_y: u32,
    body_y: u32,
    detail_y: u32,
    skip: PixelRect,
    cta: PixelRect,
}

fn is_dark_palette(palette: &ChromePalette) -> bool {
    let luma = 0.2126 * f32::from(palette.bg[0])
        + 0.7152 * f32::from(palette.bg[1])
        + 0.0722 * f32::from(palette.bg[2]);
    luma < 128.0
}

fn compute_card_layout(rect: PixelRect, cta_label: &str, has_detail: bool) -> CardLayout {
    let margin = 16u32;
    let max_avail = rect.width.saturating_sub(margin.saturating_mul(2));
    let card_w = CARD_MAX_W_PX.min(max_avail);
    let pad_h = CARD_PAD_H_PX.min(card_w / 6);
    let detail_extra = if has_detail {
        DETAIL_TOP_GAP_PX.saturating_add(DETAIL_H_PX)
    } else {
        0
    };
    let content_h = CARD_PAD_V_PX
        .saturating_add(BRAND_ROW_H_PX)
        .saturating_add(BRAND_TO_DOTS_GAP_PX)
        .saturating_add(DOT_H_PX)
        .saturating_add(DOTS_TO_TITLE_GAP_PX)
        .saturating_add(TITLE_H_PX)
        .saturating_add(TITLE_TO_BODY_GAP_PX)
        .saturating_add(BODY_H_PX)
        .saturating_add(detail_extra)
        .saturating_add(FOOTER_TOP_GAP_PX)
        .saturating_add(CTA_H_PX)
        .saturating_add(CARD_PAD_V_PX);
    let card_h = content_h.min(
        rect.height
            .saturating_sub(margin.saturating_mul(2))
            .max(220),
    );
    let card_x = rect.x.saturating_add(rect.width.saturating_sub(card_w) / 2);
    let card_y = rect
        .y
        .saturating_add(rect.height.saturating_sub(card_h) / 2);
    let card = PixelRect {
        x: card_x,
        y: card_y,
        width: card_w,
        height: card_h,
    };
    let inner_x = card_x.saturating_add(pad_h);
    let inner_w = card_w.saturating_sub(pad_h.saturating_mul(2));
    let brand_y = card_y.saturating_add(CARD_PAD_V_PX);
    let dots_y = brand_y
        .saturating_add(BRAND_ROW_H_PX)
        .saturating_add(BRAND_TO_DOTS_GAP_PX);
    let title_y = dots_y
        .saturating_add(DOT_H_PX)
        .saturating_add(DOTS_TO_TITLE_GAP_PX);
    let body_y = title_y
        .saturating_add(TITLE_H_PX)
        .saturating_add(TITLE_TO_BODY_GAP_PX);
    let detail_y = body_y
        .saturating_add(BODY_H_PX)
        .saturating_add(DETAIL_TOP_GAP_PX);
    let cta_y = body_y
        .saturating_add(BODY_H_PX)
        .saturating_add(detail_extra)
        .saturating_add(FOOTER_TOP_GAP_PX);
    let text_w = crate::chrome_font_vector::measure_text_width(cta_label, 1.0).ceil() as u32;
    let cta_w = CTA_MIN_W_PX
        .max(text_w.saturating_add(36))
        .min(inner_w.max(1));
    let cta_x = inner_x.saturating_add(inner_w).saturating_sub(cta_w);
    let skip_w = SKIP_W_PX.min(inner_w.saturating_sub(cta_w.saturating_add(FOOTER_BTN_GAP_PX)));
    let skip_x = cta_x
        .saturating_sub(FOOTER_BTN_GAP_PX)
        .saturating_sub(skip_w);
    let cta = PixelRect {
        x: cta_x,
        y: cta_y,
        width: cta_w,
        height: CTA_H_PX,
    };
    let skip = PixelRect {
        x: skip_x,
        y: cta_y,
        width: skip_w,
        height: CTA_H_PX,
    };
    CardLayout {
        card,
        inner_x,
        inner_w,
        brand_y,
        dots_y,
        title_y,
        body_y,
        detail_y,
        skip,
        cta,
    }
}

fn step_detail_summary(step_id: &str, ob: &OnboardingState) -> Option<String> {
    match step_id {
        "on-import" => Some(format!("Import from: {}", ob.import_from)),
        "on-profile" => Some(format!("Profile name: {}", ob.profile_name)),
        "on-appearance" => Some(format!("Theme: {}", ob.theme_choice)),
        "on-default" => Some(if ob.request_default {
            "Request default browser: On".to_string()
        } else {
            "Request default browser: Off".to_string()
        }),
        "on-privacy" => Some(format!(
            "Trackers: {}  ·  Separate cookies: {}",
            if ob.block_trackers { "On" } else { "Off" },
            if ob.separate_cookies { "On" } else { "Off" }
        )),
        "on-discover" => Some(if ob.show_shortcut_tips {
            "Shortcut tips: On".to_string()
        } else {
            "Shortcut tips: Off".to_string()
        }),
        _ => None,
    }
}

fn frosted_panel_color(palette: &ChromePalette) -> [u8; 4] {
    [
        palette.omnibox_bg[0],
        palette.omnibox_bg[1],
        palette.omnibox_bg[2],
        FROST_ALPHA,
    ]
}

fn dot_segment_rects(layout: &CardLayout) -> Vec<PixelRect> {
    let total_gap = DOT_GAP_PX.saturating_mul((DOT_COUNT.saturating_sub(1)) as u32);
    let seg_w = layout.inner_w.saturating_sub(total_gap) / (DOT_COUNT as u32);
    let mut rects = Vec::with_capacity(DOT_COUNT);
    for i in 0..DOT_COUNT {
        let x = layout
            .inner_x
            .saturating_add((i as u32).saturating_mul(seg_w.saturating_add(DOT_GAP_PX)));
        rects.push(PixelRect {
            x,
            y: layout.dots_y,
            width: seg_w,
            height: DOT_H_PX,
        });
    }
    rects
}

/// Paint the centered frosted onboarding card, 8-segment progress dots, and CTA button.
pub(super) fn paint_onboarding_card(
    painter: &mut VectorPainter,
    route_id: &str,
    ob: &OnboardingState,
    rect: PixelRect,
    palette: &ChromePalette,
    accent: [u8; 4],
) {
    let fallback_id = ONBOARDING_ROUTES
        .get(ob.step_index)
        .copied()
        .unwrap_or("welcome");
    let spec = onboarding_step(route_id)
        .or_else(|| onboarding_step(fallback_id))
        .unwrap_or(ONBOARDING_SPECS[0]);
    let has_detail = step_detail_summary(spec.id, ob).is_some();
    let layout = compute_card_layout(rect, spec.cta_label, has_detail);

    let (grad_start, grad_end) = if is_dark_palette(palette) {
        ([0x0c, 0x22, 0x29, 0xff], [0x13, 0x38, 0x36, 0xff])
    } else {
        ([0xdf, 0xf2, 0xee, 0xff], [0xed, 0xf3, 0xf5, 0xff])
    };
    painter.fill_linear_gradient_rect(rect, 0.0, grad_start, grad_end);
    painter.draw_shadow_stack(layout.card, CARD_RADIUS_PX, 1.0);
    painter.fill_rounded_rect(layout.card, CARD_RADIUS_PX, frosted_panel_color(palette));
    painter.stroke_rounded_rect(layout.card, CARD_RADIUS_PX, 1.0, palette.divider);

    let logo_cx = f64::from(layout.inner_x) + BRAND_LOGO_SIZE * 0.5;
    let logo_cy = f64::from(layout.brand_y) + f64::from(BRAND_ROW_H_PX) * 0.5;
    draw_browsr_logo(painter, logo_cx, logo_cy, BRAND_LOGO_SIZE);

    for (idx, dot) in dot_segment_rects(&layout).into_iter().enumerate() {
        let color = if idx <= spec.index {
            accent
        } else {
            palette.divider
        };
        painter.fill_rounded_rect(dot, f64::from(DOT_H_PX), color);
    }

    if layout.skip.width > 0 {
        painter.stroke_rounded_rect(layout.skip, CTA_RADIUS_PX, 1.0, palette.divider);
    }
    painter.fill_rounded_rect(layout.cta, CTA_RADIUS_PX, accent);
}

/// Build the interactive [`PageScene`] and styled Orlo text ops for an onboarding route.
///
/// Renders layout coordinates for a centered `480px` frosted card (`24px` radius),
/// `22px Bold` `browsr` wordmark beside the `28px` logo, 8-segment progress dots above the
/// `34px Bold` heading, `14px Regular` muted body copy, active option summary, and
/// `Skip` + primary CTA buttons.
pub(super) fn build_onboarding_scene_styled(
    route_id: &str,
    ob: &OnboardingState,
    rect: PixelRect,
    palette: &ChromePalette,
    accent: [u8; 4],
) -> (PageScene, Vec<StyledLabel>) {
    let fallback_id = ONBOARDING_ROUTES
        .get(ob.step_index)
        .copied()
        .unwrap_or("welcome");
    let spec = onboarding_step(route_id)
        .or_else(|| onboarding_step(fallback_id))
        .unwrap_or(ONBOARDING_SPECS[0]);
    let detail = step_detail_summary(spec.id, ob);
    let layout = compute_card_layout(rect, spec.cta_label, detail.is_some());
    let mut scene = PageScene::new();
    let mut styled = Vec::new();

    let wordmark_x = layout
        .inner_x
        .saturating_add((BRAND_LOGO_SIZE as u32).saturating_add(10));
    let wordmark_y = layout
        .brand_y
        .saturating_add(BRAND_ROW_H_PX.saturating_sub(24) / 2);
    emit_text(
        &mut scene,
        &mut styled,
        wordmark_x,
        wordmark_y,
        layout.inner_w.saturating_sub(42),
        22.0,
        ChromeFont::Bold,
        accent,
        "browsr",
    );

    emit_text(
        &mut scene,
        &mut styled,
        layout.inner_x,
        layout.title_y,
        layout.inner_w,
        34.0,
        ChromeFont::Bold,
        palette.text,
        spec.title,
    );

    emit_text(
        &mut scene,
        &mut styled,
        layout.inner_x,
        layout.body_y,
        layout.inner_w,
        14.0,
        ChromeFont::Regular,
        palette.text_muted,
        spec.body,
    );

    if let Some(detail) = detail {
        emit_text(
            &mut scene,
            &mut styled,
            layout.inner_x,
            layout.detail_y,
            layout.inner_w,
            13.0,
            ChromeFont::Regular,
            palette.text,
            detail,
        );
    }

    if layout.skip.width > 0 {
        emit_text_centered(
            &mut scene,
            &mut styled,
            layout.skip,
            13.5,
            ChromeFont::Regular,
            palette.text_muted,
            SKIP_LABEL,
        );
        scene.hit(layout.skip, InternalHitTarget::StartBrowsing);
    }
    emit_text_centered(
        &mut scene,
        &mut styled,
        layout.cta,
        14.0,
        ChromeFont::SemiBold,
        palette.on_accent,
        spec.cta_label,
    );
    scene.hit(layout.cta, InternalHitTarget::StartBrowsing);
    (scene, styled)
}

#[cfg(test)]
pub(super) fn build_onboarding_scene(
    route_id: &str,
    ob: &OnboardingState,
    rect: PixelRect,
    palette: &ChromePalette,
) -> PageScene {
    build_onboarding_scene_styled(route_id, ob, rect, palette, palette.text).0
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::internal_pages::widgets::dummy_palette;

    fn viewport() -> PixelRect {
        PixelRect {
            x: 0,
            y: 0,
            width: 1280,
            height: 800,
        }
    }

    #[test]
    fn all_eight_routes_resolve_in_order() {
        assert_eq!(ONBOARDING_ROUTES.len(), 8);
        for (expected_idx, &route) in ONBOARDING_ROUTES.iter().enumerate() {
            let spec = onboarding_step(route).expect("route should resolve");
            assert_eq!(spec.id, route);
            assert_eq!(spec.index, expected_idx);
            assert!(!spec.title.is_empty());
            assert!(!spec.body.is_empty());
            assert!(!spec.cta_label.is_empty());
            if expected_idx + 1 < ONBOARDING_ROUTES.len() {
                assert_eq!(spec.next_route, ONBOARDING_ROUTES[expected_idx + 1]);
            } else {
                assert_eq!(spec.next_route, "home");
            }
        }
        assert!(onboarding_step("nonexistent-step").is_none());
    }

    #[test]
    fn step_forward_and_back_transitions() {
        let mut ob = OnboardingState::default();
        assert_eq!(ob.step_index, 0);
        assert_eq!(ob.profile_name, "Personal");
        assert_eq!(ob.theme_choice, "System");
        assert!(ob.block_trackers);
        assert!(ob.separate_cookies);
        assert!(!ob.show_shortcut_tips);

        for expected in &ONBOARDING_ROUTES[1..] {
            assert_eq!(ob.advance(), *expected);
        }
        assert_eq!(ob.step_index, 7);
        assert_eq!(ob.advance(), "home");
        assert_eq!(ob.step_index, 7);

        for expected in ONBOARDING_ROUTES[..7].iter().rev() {
            assert_eq!(ob.back(), *expected);
        }
        assert_eq!(ob.step_index, 0);
        assert_eq!(ob.back(), "welcome");
        assert_eq!(ob.step_index, 0);
    }

    #[test]
    fn commit_to_shell_persists_settings_and_navigates_home() {
        let mut state = ShellState::new("default", None);
        state.route_nav.navigate("welcome", true);

        let ob = OnboardingState {
            theme_choice: "Dark".to_string(),
            block_trackers: true,
            ..OnboardingState::default()
        };
        ob.commit_to_shell(&mut state);
        assert_eq!(state.settings.theme, ThemePreference::Dark);
        assert_eq!(state.theme_mode, ThemeMode::Dark);
        assert_eq!(
            state.settings.content_blocking.shield_mode,
            ShieldMode::Standard
        );
        assert!(state.settings.onboarding_completed);
        assert_eq!(state.route_nav.current, "home");

        let ob_light = OnboardingState {
            theme_choice: "Light".to_string(),
            block_trackers: false,
            ..OnboardingState::default()
        };
        ob_light.commit_to_shell(&mut state);
        assert_eq!(state.settings.theme, ThemePreference::Light);
        assert_eq!(state.theme_mode, ThemeMode::Light);
        assert_eq!(state.settings.content_blocking.shield_mode, ShieldMode::Off);
        assert_eq!(state.route_nav.current, "home");
    }

    #[test]
    fn all_eight_steps_build_valid_scenes_and_paint() {
        let palette = dummy_palette();
        let rect = viewport();
        let accent = [0x08, 0x69, 0x5f, 0xff];
        let ob = OnboardingState::default();

        for &route in ONBOARDING_ROUTES {
            let spec = onboarding_step(route).expect("route exists");
            let scene = build_onboarding_scene(route, &ob, rect, &palette);
            let texts: Vec<&str> = scene.labels.iter().map(|l| l.text.as_str()).collect();
            assert!(texts.contains(&spec.title), "missing title for {route}");
            assert!(texts.contains(&spec.body), "missing body for {route}");
            assert!(texts.contains(&spec.cta_label), "missing cta for {route}");
            assert_eq!(scene.hits.len(), 2);
            let cta = scene.hits[1].rect;
            assert!(cta.width >= CTA_MIN_W_PX);
            assert!(cta.x + cta.width <= rect.x + rect.width);
            assert!(cta.y + cta.height <= rect.y + rect.height);

            let mut painter = VectorPainter::new(rect.width, rect.height);
            paint_onboarding_card(&mut painter, route, &ob, rect, &palette, accent);
            let has_detail = step_detail_summary(spec.id, &ob).is_some();
            let layout = compute_card_layout(rect, spec.cta_label, has_detail);
            assert_eq!(layout.card.width, CARD_MAX_W_PX);
            assert_eq!(dot_segment_rects(&layout).len(), DOT_COUNT);
        }
    }
}
