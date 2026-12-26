//! HiDPI-aware omnibox and top-toolbar vector painting helpers.

use axp_browser_ui::split_handle_rect;

use crate::interaction::UiInteractionState;
use crate::model::ShellState;
use crate::shell::control_hit::ShellControlHit;
use crate::shell::font_vector::{
    UiFont, draw_text_styled, measure_text_styled, vertical_center_text_y,
};
use crate::shell::icons::{UiIcon, draw_icon};
use crate::shell::layout::{PixelRect, ShellHitTarget, ShellLayout};
use crate::shell::paint::ShellPalette;
use crate::shell::vector::{VectorPainter, lerp_rgba, scale_f64, scale_rect, scale_u32};
use crate::tokens::{ICON_STROKE_PX, OMNIBOX_RADIUS_PX, RADIUS_CONTROL_PX};

fn dimmed_color(color: [u8; 4]) -> [u8; 4] {
    [
        color[0],
        color[1],
        color[2],
        (u16::from(color[3]) * 42 / 100) as u8,
    ]
}

#[allow(clippy::too_many_arguments)]
fn paint_control_button_bg(
    painter: &mut VectorPainter,
    rect: PixelRect,
    ctrl: ShellControlHit,
    active: bool,
    enabled: bool,
    palette: &ShellPalette,
    accent: [u8; 4],
    interaction: &UiInteractionState,
    s: f32,
) {
    let pr = scale_rect(rect, s);
    let r = scale_f64(f64::from(RADIUS_CONTROL_PX), s);
    if enabled {
        if interaction.is_control_pressed(ctrl) {
            painter.fill_rounded_rect(pr, r, palette.press_bg);
        } else if interaction.is_control_hovered(ctrl) {
            painter.fill_rounded_rect(pr, r, palette.hover_bg);
        } else if active {
            painter.fill_rounded_rect(pr, r, palette.tint);
        }
        if interaction.is_control_focused(ctrl) {
            painter.stroke_rounded_rect(pr, r, scale_f64(2.0, s), accent);
        }
    } else if active {
        painter.fill_rounded_rect(pr, r, palette.tint);
    }
}

fn centered_text_top_y(rect: PixelRect, font_px_logical: f32, font: UiFont, s: f32) -> u32 {
    vertical_center_text_y(
        scale_u32(rect.y, s),
        scale_u32(rect.height, s),
        font_px_logical * s,
        font,
    )
}

const NAV_GROUP_W: u32 = 108;
const RIGHT_GROUP_W: u32 = 112;
const ICON_SIZE_SM: f64 = 16.0;
const ICON_SIZE_MD: f64 = 18.0;
const SPLIT_PILL_W: u32 = 3;
const SPLIT_PILL_H: u32 = 40;

#[allow(clippy::too_many_arguments)]
fn paint_toolbar_nav_group(
    painter: &mut VectorPainter,
    bar: PixelRect,
    has_tab: bool,
    palette: &ShellPalette,
    accent: [u8; 4],
    interaction: &UiInteractionState,
    s: f32,
) {
    let stroke_w = f64::from(ICON_STROKE_PX);
    let nav_cy = scale_f64(f64::from(bar.y) + f64::from(bar.height) * 0.5, s);
    let nav_items = [
        (UiIcon::ChevronLeft, ShellControlHit::Back),
        (UiIcon::ChevronRight, ShellControlHit::Forward),
        (UiIcon::Reload, ShellControlHit::Reload),
    ];
    for (idx, (icon, ctrl)) in nav_items.into_iter().enumerate() {
        let cx_logical = bar.x.saturating_add(24 + (idx as u32) * 34);
        let btn_rect = PixelRect {
            x: cx_logical.saturating_sub(16),
            y: bar.y.saturating_add(bar.height.saturating_sub(32) / 2),
            width: 32,
            height: 32,
        };
        paint_control_button_bg(
            painter,
            btn_rect,
            ctrl,
            false,
            has_tab,
            palette,
            accent,
            interaction,
            s,
        );
        let icon_color = if !has_tab {
            dimmed_color(palette.text_muted)
        } else if interaction.is_control_hovered(ctrl) || interaction.is_control_pressed(ctrl) {
            palette.text
        } else {
            palette.text_muted
        };
        draw_icon(
            painter,
            icon,
            scale_f64(f64::from(cx_logical), s),
            nav_cy,
            scale_f64(ICON_SIZE_MD, s),
            stroke_w,
            icon_color,
        );
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn paint_omnibox_vector(
    painter: &mut VectorPainter,
    state: &ShellState,
    layout: &ShellLayout,
    palette: &ShellPalette,
    accent: [u8; 4],
    interaction: &UiInteractionState,
    s: f32,
) -> PixelRect {
    let bar = layout.omnibox;
    if bar.width == 0 || bar.height == 0 {
        return PixelRect::ZERO;
    }
    let pad_x = 12u32.min(bar.width / 4);
    let pad_y = 10u32.min(bar.height / 4);
    let show_nav = bar.width >= 420;
    let nav_offset = if show_nav { NAV_GROUP_W } else { 0 };
    let has_tab = state.active_tab().is_some();
    if show_nav {
        paint_toolbar_nav_group(painter, bar, has_tab, palette, accent, interaction, s);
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
        let split_active = layout.panes.len() > 1;
        paint_toolbar_right_group(
            painter,
            bar,
            right_anchor,
            palette,
            accent,
            split_active,
            has_tab,
            interaction,
            s,
        );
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
    palette: &ShellPalette,
    accent: [u8; 4],
    interaction: &UiInteractionState,
    s: f32,
) {
    let box_phys = scale_rect(box_rect, s);
    let focus_t = interaction.omnibox_focus_t.clamp(0.0, 1.0);
    let r = scale_f64(f64::from(OMNIBOX_RADIUS_PX), s);
    let omnibox_hovered = interaction.is_hovered(&ShellHitTarget::Omnibox);
    let pill_bg = if omnibox_hovered && !state.omnibox.focused {
        lerp_rgba(palette.raised, palette.hover_bg, 0.55)
    } else {
        palette.raised
    };
    painter.fill_rounded_rect(box_phys, r, pill_bg);
    if state.omnibox.focused || interaction.is_focused(&ShellHitTarget::Omnibox) {
        let alpha = if focus_t > 0.01 { focus_t } else { 1.0 };
        let border = lerp_rgba(palette.raised, accent, alpha);
        painter.stroke_rounded_rect(box_phys, r, scale_f64(2.0, s), border);
    } else if omnibox_hovered {
        painter.stroke_rounded_rect(box_phys, r, scale_f64(1.0, s), palette.divider);
    }
    paint_address_pill_icons(painter, state, box_rect, palette, accent, interaction, s);
}

#[allow(clippy::too_many_arguments)]
fn paint_address_pill_icons(
    painter: &mut VectorPainter,
    state: &ShellState,
    box_rect: PixelRect,
    palette: &ShellPalette,
    accent: [u8; 4],
    interaction: &UiInteractionState,
    s: f32,
) {
    let stroke_w = f64::from(ICON_STROKE_PX);
    let active_url = state.active_tab().map_or("", |t| t.url.as_str());
    let is_home =
        active_url.is_empty() || active_url == "about:blank" || active_url == "browsr://home";
    let tls_ok = state.active_tab().is_some_and(|t| t.tls_secure);
    let info_icon = if is_home {
        UiIcon::Globe
    } else {
        UiIcon::Shield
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
        let id_rect = PixelRect {
            x: box_rect.x.saturating_add(2),
            y: box_rect.y.saturating_add(2),
            width: 28,
            height: box_rect.height.saturating_sub(4),
        };
        paint_control_button_bg(
            painter,
            id_rect,
            ShellControlHit::SiteIdentity,
            false,
            true,
            palette,
            accent,
            interaction,
            s,
        );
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
        let star_rect = PixelRect {
            x: box_rect.x.saturating_add(box_rect.width).saturating_sub(30),
            y: box_rect.y.saturating_add(2),
            width: 28,
            height: box_rect.height.saturating_sub(4),
        };
        paint_control_button_bg(
            painter,
            star_rect,
            ShellControlHit::BookmarkStar,
            false,
            true,
            palette,
            accent,
            interaction,
            s,
        );
        let star_color = if interaction.is_control_hovered(ShellControlHit::BookmarkStar)
            || interaction.is_control_pressed(ShellControlHit::BookmarkStar)
        {
            accent
        } else {
            palette.text_muted
        };
        draw_icon(
            painter,
            UiIcon::Star,
            scale_f64(f64::from(box_rect.x + box_rect.width.saturating_sub(16)), s),
            box_cy,
            scale_f64(ICON_SIZE_SM, s),
            stroke_w,
            star_color,
        );
    }
}

#[allow(clippy::too_many_arguments)]
fn paint_toolbar_right_group(
    painter: &mut VectorPainter,
    bar: PixelRect,
    right_anchor: u32,
    palette: &ShellPalette,
    accent: [u8; 4],
    split_active: bool,
    has_tab: bool,
    interaction: &UiInteractionState,
    s: f32,
) {
    let cy = scale_f64(f64::from(bar.y) + f64::from(bar.height) * 0.5, s);
    let stroke_w = f64::from(ICON_STROKE_PX);
    let items = [
        (UiIcon::SplitPane, ShellControlHit::SplitPaneToggle, has_tab),
        (UiIcon::Puzzle, ShellControlHit::Extensions, true),
        (UiIcon::Ellipsis, ShellControlHit::AppMenu, true),
    ];
    for (idx, (icon, ctrl, enabled)) in items.into_iter().enumerate() {
        let offset = (items.len() - idx) as u32 * 34 - 16;
        let cx_logical = right_anchor.saturating_sub(offset);
        let cx = scale_f64(f64::from(cx_logical), s);
        let is_active_split = icon == UiIcon::SplitPane && split_active;
        let pill = PixelRect {
            x: cx_logical.saturating_sub(16),
            y: bar.y.saturating_add(bar.height.saturating_sub(32) / 2),
            width: 32,
            height: 32,
        };
        paint_control_button_bg(
            painter,
            pill,
            ctrl,
            is_active_split,
            enabled,
            palette,
            accent,
            interaction,
            s,
        );
        let color = if !enabled {
            dimmed_color(palette.text_muted)
        } else if is_active_split {
            accent
        } else if interaction.is_control_hovered(ctrl) || interaction.is_control_pressed(ctrl) {
            palette.text
        } else {
            palette.text_muted
        };
        draw_icon(
            painter,
            icon,
            cx,
            cy,
            scale_f64(ICON_SIZE_MD, s),
            stroke_w,
            color,
        );
    }
}

/// Paint the prototype 8px vertical split handle with a centered 3x40px separator pill.
pub(crate) fn paint_split_handle_vector(
    painter: &mut VectorPainter,
    panes: &[(u64, PixelRect)],
    palette: &ShellPalette,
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
    palette: &ShellPalette,
    accent: [u8; 4],
    interaction: &UiInteractionState,
    s: f32,
) {
    if rect.width == 0 || rect.height == 0 {
        return;
    }
    let target = ShellHitTarget::ProfileButton;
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
    let border_w = if interaction.is_focused(&target) {
        2.0
    } else {
        1.0
    };
    let border_col = if interaction.is_focused(&target) {
        accent
    } else {
        border
    };
    painter.stroke_rounded_rect(pr, r, scale_f64(border_w, s), border_col);

    if state.active_profile().is_some() {
        let badge = scale_rect(top_profile_badge_rect(rect), s);
        let cx = f64::from(badge.x) + f64::from(badge.width) * 0.5;
        let cy = f64::from(badge.y) + f64::from(badge.height) * 0.5;
        let br = (f64::from(badge.width.min(badge.height)) * 0.5).max(1.0);
        painter.fill_circle(cx, cy, br, accent);
    }

    draw_icon(
        painter,
        UiIcon::ChevronDown,
        scale_f64(
            f64::from(rect.x.saturating_add(rect.width).saturating_sub(14)),
            s,
        ),
        f64::from(pr.y) + f64::from(pr.height) * 0.5,
        scale_f64(12.0, s),
        f64::from(ICON_STROKE_PX),
        palette.text_muted,
    );
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn draw_omnibox_labels(
    buf: &mut [u8],
    cw: u32,
    ch: u32,
    state: &ShellState,
    layout: &ShellLayout,
    box_rect: PixelRect,
    palette: &ShellPalette,
    s: f32,
) {
    if box_rect.width > 72 {
        let text_x = box_rect.x.saturating_add(34);
        let max_w = box_rect
            .x
            .saturating_add(box_rect.width)
            .saturating_sub(text_x)
            .saturating_sub(38);
        draw_text_styled(
            buf,
            cw,
            ch,
            scale_u32(text_x, s),
            centered_text_top_y(box_rect, 13.0, UiFont::Regular, s),
            scale_u32(max_w, s),
            13.0 * s,
            UiFont::Regular,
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
        let init_px = 11.5 * s;
        let init_w = measure_text_styled(init_px, UiFont::SemiBold, &profile.meta.initials) as f32;
        let badge_cx = (badge.x as f32 + badge.width as f32 * 0.5) * s;
        let bx = (badge_cx - init_w * 0.5).round().max(0.0) as u32;
        draw_text_styled(
            buf,
            cw,
            ch,
            bx,
            centered_text_top_y(badge, 11.5, UiFont::SemiBold, s),
            scale_u32(badge.width, s),
            init_px,
            UiFont::SemiBold,
            palette.on_accent,
            &profile.meta.initials,
        );
        let name_x = badge.x.saturating_add(badge.width).saturating_add(8);
        let max_w = prof
            .x
            .saturating_add(prof.width)
            .saturating_sub(name_x)
            .saturating_sub(22);
        draw_text_styled(
            buf,
            cw,
            ch,
            scale_u32(name_x, s),
            centered_text_top_y(prof, 13.0, UiFont::SemiBold, s),
            scale_u32(max_w, s),
            13.0 * s,
            UiFont::SemiBold,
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
