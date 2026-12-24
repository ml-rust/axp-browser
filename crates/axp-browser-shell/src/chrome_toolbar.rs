//! HiDPI-aware omnibox and top-toolbar vector painting helpers.

use crate::chrome::{ChromeHitTarget, ChromeLayout, PixelRect};
use crate::chrome_font::{GLYPH_H, draw_text_rgba_scaled};
use crate::chrome_icons::{ChromeIcon, draw_icon};
use crate::chrome_overlays::paint_icon_button_vector;
use crate::chrome_paint::ChromePalette;
use crate::chrome_vector::{VectorPainter, lerp_rgba, scale_f64, scale_rect, scale_u32};
use crate::interaction::UiInteractionState;
use crate::model::{ShellState, SidebarMode, ThemeMode};
use crate::tokens::OMNIBOX_RADIUS_PX;

const NAV_GROUP_W: u32 = 84;
const ICON_SIZE_SM: f64 = 13.0;
const ICON_SIZE_MD: f64 = 15.0;

#[allow(clippy::too_many_arguments)]
pub(crate) fn paint_omnibox_vector(
    painter: &mut VectorPainter,
    state: &ShellState,
    layout: &ChromeLayout,
    palette: &ChromePalette,
    accent: [u8; 4],
    interaction: &UiInteractionState,
    s: f32,
) -> PixelRect {
    let bar = layout.omnibox;
    if bar.width == 0 || bar.height == 0 {
        return PixelRect::ZERO;
    }
    if state.sidebar_mode == SidebarMode::TopTabStrip {
        painter.fill_rounded_rect(
            scale_rect(
                PixelRect {
                    x: bar.x,
                    y: bar.y,
                    width: bar.width,
                    height: 3.min(bar.height),
                },
                s,
            ),
            0.0,
            accent,
        );
    }

    let pad_x = 12u32.min(bar.width / 4);
    let pad_y = 11u32.min(bar.height / 4);
    let show_nav = bar.width >= 420;
    let nav_offset = if show_nav { NAV_GROUP_W } else { 0 };
    if show_nav {
        let nav_cy = scale_f64(f64::from(bar.y) + f64::from(bar.height) * 0.5, s);
        let nav_icons = [ChromeIcon::Back, ChromeIcon::Forward, ChromeIcon::Reload];
        for (idx, icon) in nav_icons.into_iter().enumerate() {
            let cx = scale_f64(f64::from(bar.x.saturating_add(20 + (idx as u32) * 26)), s);
            draw_icon(
                painter,
                icon,
                cx,
                nav_cy,
                scale_f64(ICON_SIZE_MD, s),
                scale_f64(1.6, s),
                palette.text_muted,
            );
        }
    }

    let right_anchor = if let Some(home_btn) = layout.home_button {
        home_btn.x
    } else if layout.theme_button.width > 0 {
        layout.theme_button.x
    } else if layout.settings_button.width > 0 {
        layout.settings_button.x
    } else {
        layout.layout_toggle_button.x
    };
    let right_limit = right_anchor
        .saturating_sub(10)
        .max(bar.x.saturating_add(pad_x).saturating_add(nav_offset));
    let box_x = bar.x.saturating_add(pad_x).saturating_add(nav_offset);
    let box_rect = PixelRect {
        x: box_x,
        y: bar.y.saturating_add(pad_y),
        width: right_limit.saturating_sub(box_x),
        height: bar.height.saturating_sub(pad_y.saturating_mul(2)),
    };
    let box_phys = scale_rect(box_rect, s);
    let focus_t = interaction.omnibox_focus_t.clamp(0.0, 1.0);
    let border = lerp_rgba(palette.input_border, accent, focus_t);
    let stroke_w = scale_f64(1.0 + 0.75 * f64::from(focus_t), s);
    let r = scale_f64(f64::from(OMNIBOX_RADIUS_PX), s);
    painter.fill_rounded_rect(box_phys, r, palette.input_bg);
    painter.stroke_rounded_rect(box_phys, r, stroke_w, border);

    let tls_ok = state.active_tab().is_some_and(|t| t.tls_secure);
    let shield_color = if tls_ok {
        palette.tls_ok
    } else {
        palette.tls_warn
    };
    if box_rect.width >= 32 {
        draw_icon(
            painter,
            ChromeIcon::Shield,
            scale_f64(f64::from(box_rect.x.saturating_add(16)), s),
            scale_f64(f64::from(box_rect.y) + f64::from(box_rect.height) * 0.5, s),
            scale_f64(ICON_SIZE_SM, s),
            scale_f64(1.6, s),
            shield_color,
        );
    }

    paint_toolbar_right_buttons(painter, state, layout, palette, accent, interaction, s);
    box_rect
}

#[allow(clippy::too_many_arguments)]
fn paint_toolbar_right_buttons(
    painter: &mut VectorPainter,
    state: &ShellState,
    layout: &ChromeLayout,
    palette: &ChromePalette,
    accent: [u8; 4],
    interaction: &UiInteractionState,
    s: f32,
) {
    let theme_icon = match state.theme_mode {
        ThemeMode::Light => ChromeIcon::Moon,
        ThemeMode::Dark | ThemeMode::System => ChromeIcon::Sun,
    };
    if let Some(home_btn) = layout.home_button {
        paint_icon_button_vector(
            painter,
            home_btn,
            ChromeHitTarget::Home,
            ChromeIcon::Home,
            palette,
            interaction,
            s,
        );
    }
    for (rect, target, icon) in [
        (
            layout.theme_button,
            ChromeHitTarget::ThemeToggle,
            theme_icon,
        ),
        (
            layout.settings_button,
            ChromeHitTarget::SettingsButton,
            ChromeIcon::Settings,
        ),
    ] {
        paint_icon_button_vector(painter, rect, target, icon, palette, interaction, s);
    }
    paint_layout_toggle_vector(
        painter,
        state,
        layout.layout_toggle_button,
        palette,
        interaction,
        s,
    );
    paint_profile_button_vector(
        painter,
        state,
        layout.profile_button,
        palette,
        accent,
        interaction,
        s,
    );
}

fn paint_layout_toggle_vector(
    painter: &mut VectorPainter,
    state: &ShellState,
    rect: PixelRect,
    palette: &ChromePalette,
    interaction: &UiInteractionState,
    s: f32,
) {
    if rect.width == 0 || rect.height == 0 {
        return;
    }
    let target = ChromeHitTarget::LayoutToggle;
    let bg = if interaction.is_pressed(&target) {
        palette.press_bg
    } else if interaction.is_hovered(&target) || state.sidebar_mode == SidebarMode::TopTabStrip {
        palette.hover_bg
    } else {
        palette.input_bg
    };
    let pr = scale_rect(rect, s);
    let r = scale_f64(10.0, s);
    painter.fill_rounded_rect(pr, r, bg);
    painter.stroke_rounded_rect(pr, r, scale_f64(1.0, s), palette.divider);
    let icon = if state.sidebar_mode == SidebarMode::TopTabStrip {
        ChromeIcon::SplitPane
    } else {
        ChromeIcon::SidebarToggle
    };
    draw_icon(
        painter,
        icon,
        scale_f64(f64::from(rect.x.saturating_add(14)), s),
        f64::from(pr.y) + f64::from(pr.height) * 0.5,
        scale_f64(ICON_SIZE_SM, s),
        scale_f64(1.5, s),
        palette.text_muted,
    );
}

#[allow(clippy::too_many_arguments)]
fn paint_profile_button_vector(
    painter: &mut VectorPainter,
    state: &ShellState,
    rect: PixelRect,
    palette: &ChromePalette,
    accent: [u8; 4],
    interaction: &UiInteractionState,
    s: f32,
) {
    if rect.width == 0 || rect.height == 0 {
        return;
    }
    let target = ChromeHitTarget::ProfileButton;
    let bg = if interaction.is_pressed(&target) {
        palette.press_bg
    } else if state.profile_switcher.open || interaction.is_hovered(&target) {
        palette.hover_bg
    } else {
        palette.input_bg
    };
    let border = if state.profile_switcher.open {
        accent
    } else {
        palette.divider
    };
    let pr = scale_rect(rect, s);
    let r = f64::from(pr.height) * 0.5;
    painter.fill_rounded_rect(pr, r, bg);
    painter.stroke_rounded_rect(pr, r, scale_f64(1.0, s), border);

    if let Some(profile) = state.active_profile() {
        let badge = scale_rect(top_profile_badge_rect(rect), s);
        let cx = f64::from(badge.x) + f64::from(badge.width) * 0.5;
        let cy = f64::from(badge.y) + f64::from(badge.height) * 0.5;
        let br = (f64::from(badge.width.min(badge.height)) * 0.5).max(1.0);
        let tint = [
            profile.meta.tint_rgb[0],
            profile.meta.tint_rgb[1],
            profile.meta.tint_rgb[2],
            255,
        ];
        painter.fill_circle(cx, cy, br, tint);
        painter.stroke_circle(cx, cy, br, scale_f64(1.25, s), accent);
    }

    draw_icon(
        painter,
        ChromeIcon::ChevronDown,
        scale_f64(
            f64::from(rect.x.saturating_add(rect.width).saturating_sub(14)),
            s,
        ),
        f64::from(pr.y) + f64::from(pr.height) * 0.5,
        scale_f64(12.0, s),
        scale_f64(1.6, s),
        palette.text_muted,
    );
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn draw_omnibox_labels(
    buf: &mut [u8],
    cw: u32,
    ch: u32,
    state: &ShellState,
    layout: &ChromeLayout,
    box_rect: PixelRect,
    palette: &ChromePalette,
    s: f32,
) {
    if box_rect.width > 36 {
        let text_x = box_rect.x.saturating_add(30);
        let text_y = box_rect
            .y
            .saturating_add(box_rect.height.saturating_sub(GLYPH_H) / 2);
        let max_w = box_rect
            .x
            .saturating_add(box_rect.width)
            .saturating_sub(text_x)
            .saturating_sub(10);
        draw_text_rgba_scaled(
            buf,
            cw,
            ch,
            scale_u32(text_x, s),
            scale_u32(text_y, s),
            scale_u32(max_w, s),
            s,
            palette.text,
            &state.omnibox.text,
        );
    }

    let toggle = layout.layout_toggle_button;
    if toggle.width > 24 && toggle.height > 0 {
        let label = if state.sidebar_mode == SidebarMode::TopTabStrip {
            "TABS"
        } else {
            "SIDE"
        };
        let ty = toggle
            .y
            .saturating_add(toggle.height.saturating_sub(GLYPH_H) / 2);
        draw_text_rgba_scaled(
            buf,
            cw,
            ch,
            scale_u32(toggle.x.saturating_add(24), s),
            scale_u32(ty, s),
            scale_u32(toggle.width.saturating_sub(28), s),
            s,
            palette.text,
            label,
        );
    }

    let prof = layout.profile_button;
    if prof.width > 0
        && prof.height > 0
        && let Some(profile) = state.active_profile()
    {
        let badge = top_profile_badge_rect(prof);
        let by = badge
            .y
            .saturating_add(badge.height.saturating_sub(GLYPH_H) / 2);
        draw_text_rgba_scaled(
            buf,
            cw,
            ch,
            scale_u32(badge.x.saturating_add(4), s),
            scale_u32(by, s),
            scale_u32(badge.width.saturating_sub(6), s),
            s,
            [20, 44, 50, 255],
            &profile.meta.initials,
        );
        let name_x = badge.x.saturating_add(badge.width).saturating_add(8);
        let ty = prof
            .y
            .saturating_add(prof.height.saturating_sub(GLYPH_H) / 2);
        let max_w = prof
            .x
            .saturating_add(prof.width)
            .saturating_sub(name_x)
            .saturating_sub(22);
        draw_text_rgba_scaled(
            buf,
            cw,
            ch,
            scale_u32(name_x, s),
            scale_u32(ty, s),
            scale_u32(max_w, s),
            s,
            palette.text,
            &profile.meta.display_name,
        );
    }
}

fn top_profile_badge_rect(rect: PixelRect) -> PixelRect {
    let badge_size = 24u32.min(rect.height.saturating_sub(6));
    PixelRect {
        x: rect.x.saturating_add(5),
        y: rect
            .y
            .saturating_add(rect.height.saturating_sub(badge_size) / 2),
        width: badge_size,
        height: badge_size,
    }
}
