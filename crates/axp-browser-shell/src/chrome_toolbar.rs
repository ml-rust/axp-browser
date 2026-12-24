//! HiDPI-aware omnibox and top-toolbar vector painting helpers.

use axp_browser_ui::split_handle_rect;

use crate::chrome::{ChromeHitTarget, ChromeLayout, PixelRect};
use crate::chrome_font::{GLYPH_H, draw_text_rgba_scaled};
use crate::chrome_icons::{ChromeIcon, draw_icon};
use crate::chrome_paint::ChromePalette;
use crate::chrome_vector::{VectorPainter, lerp_rgba, scale_f64, scale_rect, scale_u32};
use crate::interaction::UiInteractionState;
use crate::model::ShellState;
use crate::tokens::{ICON_STROKE_PX, RADIUS_CONTROL_PX};

const NAV_GROUP_W: u32 = 108;
const RIGHT_GROUP_W: u32 = 112;
const ICON_SIZE_SM: f64 = 16.0;
const ICON_SIZE_MD: f64 = 18.0;
const SPLIT_PILL_W: u32 = 3;
const SPLIT_PILL_H: u32 = 40;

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
    let stroke_w = scale_f64(f64::from(ICON_STROKE_PX), s);
    let pad_x = 12u32.min(bar.width / 4);
    let pad_y = 10u32.min(bar.height / 4);
    let show_nav = bar.width >= 420;
    let nav_offset = if show_nav { NAV_GROUP_W } else { 0 };
    if show_nav {
        let nav_cy = scale_f64(f64::from(bar.y) + f64::from(bar.height) * 0.5, s);
        let nav_icons = [
            ChromeIcon::ChevronLeft,
            ChromeIcon::ChevronRight,
            ChromeIcon::Reload,
        ];
        for (idx, icon) in nav_icons.into_iter().enumerate() {
            let cx = scale_f64(f64::from(bar.x.saturating_add(24 + (idx as u32) * 34)), s);
            draw_icon(
                painter,
                icon,
                cx,
                nav_cy,
                scale_f64(ICON_SIZE_MD, s),
                stroke_w,
                palette.text_muted,
            );
        }
    }

    let show_top_profile = layout.sidebar.is_none() && layout.profile_button.is_non_empty();
    let right_anchor = if show_top_profile {
        layout.profile_button.x.saturating_sub(8)
    } else {
        bar.x.saturating_add(bar.width).saturating_sub(pad_x)
    };
    let right_reserved = if bar.width >= 320 { RIGHT_GROUP_W } else { 0 };
    let box_x = bar.x.saturating_add(pad_x).saturating_add(nav_offset);
    let right_limit = right_anchor.saturating_sub(right_reserved).max(box_x);
    let box_rect = PixelRect {
        x: box_x,
        y: bar.y.saturating_add(pad_y),
        width: right_limit.saturating_sub(box_x),
        height: bar.height.saturating_sub(pad_y.saturating_mul(2)),
    };
    paint_address_pill_vector(painter, state, box_rect, palette, accent, interaction, s);
    if bar.width >= 320 {
        paint_toolbar_right_group(painter, bar, right_anchor, palette, s);
    }
    if show_top_profile {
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
    box_rect
}

#[allow(clippy::too_many_arguments)]
fn paint_address_pill_vector(
    painter: &mut VectorPainter,
    state: &ShellState,
    box_rect: PixelRect,
    palette: &ChromePalette,
    accent: [u8; 4],
    interaction: &UiInteractionState,
    s: f32,
) {
    let stroke_w = scale_f64(f64::from(ICON_STROKE_PX), s);
    let box_phys = scale_rect(box_rect, s);
    let focus_t = interaction.omnibox_focus_t.clamp(0.0, 1.0);
    let r = scale_f64(f64::from(RADIUS_CONTROL_PX), s);
    painter.fill_rounded_rect(box_phys, r, palette.raised);
    if focus_t > 0.01 {
        let border = lerp_rgba(palette.input_border, accent, focus_t);
        painter.stroke_rounded_rect(
            box_phys,
            r,
            scale_f64(1.0 + 0.75 * f64::from(focus_t), s),
            border,
        );
    }
    let active_url = state.active_tab().map_or("", |t| t.url.as_str());
    let is_home =
        active_url.is_empty() || active_url == "about:blank" || active_url == "browsr://home";
    let tls_ok = state.active_tab().is_some_and(|t| t.tls_secure);
    let info_icon = if is_home {
        ChromeIcon::Globe
    } else {
        ChromeIcon::Shield
    };
    let info_color = if is_home {
        palette.text_muted
    } else if tls_ok {
        palette.tls_ok
    } else {
        palette.tls_warn
    };
    let box_cy = scale_f64(f64::from(box_rect.y) + f64::from(box_rect.height) * 0.5, s);
    if box_rect.width >= 32 {
        draw_icon(
            painter,
            info_icon,
            scale_f64(f64::from(box_rect.x + 16), s),
            box_cy,
            scale_f64(ICON_SIZE_SM, s),
            stroke_w,
            info_color,
        );
    }
    if box_rect.width >= 64 {
        draw_icon(
            painter,
            ChromeIcon::Star,
            scale_f64(f64::from(box_rect.x + box_rect.width.saturating_sub(16)), s),
            box_cy,
            scale_f64(ICON_SIZE_SM, s),
            stroke_w,
            palette.text_muted,
        );
    }
}

fn paint_toolbar_right_group(
    painter: &mut VectorPainter,
    bar: PixelRect,
    right_anchor: u32,
    palette: &ChromePalette,
    s: f32,
) {
    let cy = scale_f64(f64::from(bar.y) + f64::from(bar.height) * 0.5, s);
    let stroke_w = scale_f64(f64::from(ICON_STROKE_PX), s);
    let icons = [
        ChromeIcon::SplitPane,
        ChromeIcon::Puzzle,
        ChromeIcon::Ellipsis,
    ];
    for (idx, icon) in icons.into_iter().enumerate() {
        let offset = (icons.len() - idx) as u32 * 34 - 16;
        let cx = scale_f64(f64::from(right_anchor.saturating_sub(offset)), s);
        draw_icon(
            painter,
            icon,
            cx,
            cy,
            scale_f64(ICON_SIZE_MD, s),
            stroke_w,
            palette.text_muted,
        );
    }
}

/// Paint the prototype 8px vertical split handle with a centered 3x40px separator pill.
pub(crate) fn paint_split_handle_vector(
    painter: &mut VectorPainter,
    panes: &[(u64, PixelRect)],
    palette: &ChromePalette,
    s: f32,
) -> bool {
    if panes.len() <= 1 {
        return false;
    }
    let Some(handle) = split_handle_rect(panes) else {
        return false;
    };
    painter.fill_rounded_rect(scale_rect(handle, s), 0.0, palette.bg);
    let pill_w = SPLIT_PILL_W.min(handle.width);
    let pill_h = SPLIT_PILL_H.min(handle.height);
    let pill = PixelRect {
        x: handle
            .x
            .saturating_add((handle.width.saturating_sub(pill_w)) / 2),
        y: handle
            .y
            .saturating_add((handle.height.saturating_sub(pill_h)) / 2),
        width: pill_w,
        height: pill_h,
    };
    painter.fill_rounded_rect(scale_rect(pill, s), scale_f64(2.0, s), palette.divider);
    true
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
        palette.raised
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

    if state.active_profile().is_some() {
        let badge = scale_rect(top_profile_badge_rect(rect), s);
        let cx = f64::from(badge.x) + f64::from(badge.width) * 0.5;
        let cy = f64::from(badge.y) + f64::from(badge.height) * 0.5;
        let br = (f64::from(badge.width.min(badge.height)) * 0.5).max(1.0);
        painter.fill_circle(cx, cy, br, accent);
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
        scale_f64(f64::from(ICON_STROKE_PX), s),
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
    if box_rect.width > 56 {
        let text_x = box_rect.x.saturating_add(30);
        let text_y = box_rect
            .y
            .saturating_add(box_rect.height.saturating_sub(GLYPH_H) / 2);
        let max_w = box_rect
            .x
            .saturating_add(box_rect.width)
            .saturating_sub(text_x)
            .saturating_sub(30);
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

    if layout.sidebar.is_none()
        && layout.profile_button.is_non_empty()
        && let Some(profile) = state.active_profile()
    {
        let prof = layout.profile_button;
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
            palette.on_accent,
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
