//! Sidebar chrome vector and label painting routines.

use axp_browser_ui::{TOOLBAR_HEIGHT_PX, sidebar_foot_rect, sidebar_space_switcher_rect};

use crate::chrome::{ChromeHitTarget, ChromeLayout, PixelRect};
use crate::chrome_font::{GLYPH_H, draw_text_rgba_scaled};
use crate::chrome_icons::{ChromeIcon, draw_icon};
use crate::chrome_paint::ChromePalette;
use crate::chrome_vector::{VectorPainter, scale_f64, scale_rect, scale_u32};
use crate::interaction::UiInteractionState;
use crate::model::{ShellState, SidebarMode};
use crate::tokens::{ICON_STROKE_PX, RADIUS_CONTROL_PX};

const FOOT_ICONS: [ChromeIcon; 4] = [
    ChromeIcon::LayoutGrid,
    ChromeIcon::BookOpen,
    ChromeIcon::Download,
    ChromeIcon::Settings,
];

#[allow(clippy::too_many_arguments)]
pub(crate) fn paint_sidebar_chrome_vector(
    painter: &mut VectorPainter,
    state: &ShellState,
    layout: &ChromeLayout,
    palette: &ChromePalette,
    accent: [u8; 4],
    interaction: &UiInteractionState,
    s: f32,
) {
    let stroke_w = scale_f64(f64::from(ICON_STROKE_PX), s);
    let Some(sb) = layout.sidebar else {
        if layout.new_tab_button.is_non_empty() {
            let pr = scale_rect(layout.new_tab_button, s);
            let (cx, cy) = (
                f64::from(pr.x) + f64::from(pr.width) * 0.5,
                f64::from(pr.y) + f64::from(pr.height) * 0.5,
            );
            draw_icon(
                painter,
                ChromeIcon::NewTab,
                cx,
                cy,
                scale_f64(16.0, s),
                stroke_w,
                palette.text_muted,
            );
        }
        return;
    };
    let expanded = state.sidebar_mode == SidebarMode::VerticalExpanded;
    let ctrl_r = scale_f64(f64::from(RADIUS_CONTROL_PX), s);
    if sb.height >= TOOLBAR_HEIGHT_PX {
        let cx = scale_f64(
            if expanded {
                f64::from(sb.x + sb.width.saturating_sub(24))
            } else {
                f64::from(sb.x) + f64::from(sb.width) * 0.5
            },
            s,
        );
        let cy = scale_f64(f64::from(sb.y) + f64::from(TOOLBAR_HEIGHT_PX) * 0.5, s);
        draw_icon(
            painter,
            ChromeIcon::SidebarToggle,
            cx,
            cy,
            scale_f64(18.0, s),
            stroke_w,
            palette.text_muted,
        );
    }
    paint_sidebar_space_switcher(
        painter,
        sb,
        layout.window_w,
        expanded,
        palette,
        accent,
        ctrl_r,
        stroke_w,
        s,
    );
    if let Some(pill) = sidebar_new_tab_pill_rect(sb, layout, expanded) {
        let pr = scale_rect(pill, s);
        painter.fill_rounded_rect(pr, ctrl_r, palette.raised);
        let cy = f64::from(pr.y) + f64::from(pr.height) * 0.5;
        let cx = if expanded && pill.width >= 80 {
            scale_f64(f64::from(pill.x + 18), s)
        } else {
            f64::from(pr.x) + f64::from(pr.width) * 0.5
        };
        draw_icon(
            painter,
            ChromeIcon::NewTab,
            cx,
            cy,
            scale_f64(16.0, s),
            stroke_w,
            palette.text,
        );
    }
    paint_sidebar_foot_vector(painter, sb, expanded, layout.window_w, palette, s);
    paint_sidebar_profile_vector(
        painter,
        state,
        layout.profile_button,
        expanded,
        palette,
        accent,
        interaction,
        s,
    );
}

#[allow(clippy::too_many_arguments)]
fn paint_sidebar_space_switcher(
    painter: &mut VectorPainter,
    sb: PixelRect,
    window_w: u32,
    expanded: bool,
    palette: &ChromePalette,
    accent: [u8; 4],
    ctrl_r: f64,
    stroke_w: f64,
    s: f32,
) {
    let Some(sw) = sidebar_space_switcher_rect(sb, window_w) else {
        return;
    };
    let pr = scale_rect(sw, s);
    painter.fill_rounded_rect(pr, ctrl_r, palette.tint);
    let cy = f64::from(pr.y) + f64::from(pr.height) * 0.5;
    if expanded && sw.width >= 96 {
        draw_icon(
            painter,
            ChromeIcon::Mountain,
            scale_f64(f64::from(sw.x + 20), s),
            cy,
            scale_f64(18.0, s),
            stroke_w,
            accent,
        );
        draw_icon(
            painter,
            ChromeIcon::ChevronsUpDown,
            scale_f64(f64::from(sw.x + sw.width.saturating_sub(18)), s),
            cy,
            scale_f64(14.0, s),
            stroke_w,
            accent,
        );
    } else {
        draw_icon(
            painter,
            ChromeIcon::Mountain,
            f64::from(pr.x) + f64::from(pr.width) * 0.5,
            cy,
            scale_f64(18.0, s),
            stroke_w,
            accent,
        );
    }
}

fn sidebar_new_tab_pill_rect(
    sb: PixelRect,
    layout: &ChromeLayout,
    expanded: bool,
) -> Option<PixelRect> {
    if !expanded {
        return None;
    }
    let foot_top = sidebar_foot_rect(sb, expanded, layout.window_w)
        .map_or(sb.y.saturating_add(sb.height), |r| r.y);
    let start_y = layout
        .tab_rects
        .last()
        .map_or(sb.y.saturating_add(TOOLBAR_HEIGHT_PX + 51), |(_, r)| {
            r.y.saturating_add(r.height + 10)
        });
    if start_y.saturating_add(38) > foot_top {
        return None;
    }
    let pad_x = 13u32.min(sb.width / 4);
    let w = sb.width.saturating_sub(pad_x * 2);
    (w > 0).then_some(PixelRect {
        x: sb.x.saturating_add(pad_x),
        y: start_y,
        width: w,
        height: 36,
    })
}

fn paint_sidebar_foot_vector(
    painter: &mut VectorPainter,
    sb: PixelRect,
    expanded: bool,
    window_w: u32,
    palette: &ChromePalette,
    s: f32,
) {
    let Some(foot) = sidebar_foot_rect(sb, expanded, window_w) else {
        return;
    };
    painter.fill_rounded_rect(
        scale_rect(
            PixelRect {
                x: foot.x,
                y: foot.y,
                width: foot.width,
                height: 1,
            },
            s,
        ),
        0.0,
        palette.divider,
    );
    let stroke_w = scale_f64(f64::from(ICON_STROKE_PX), s);
    let count = f64::from(FOOT_ICONS.len() as u32);
    for (idx, icon) in FOOT_ICONS.into_iter().enumerate() {
        let i = f64::from(idx as u32) + 0.5;
        let (cx, cy) = if expanded {
            (
                scale_f64(f64::from(foot.x) + f64::from(foot.width) / count * i, s),
                scale_f64(f64::from(foot.y) + f64::from(foot.height) * 0.5, s),
            )
        } else {
            (
                scale_f64(f64::from(foot.x) + f64::from(foot.width) * 0.5, s),
                scale_f64(
                    f64::from(foot.y + 6) + f64::from(foot.height.saturating_sub(8)) / count * i,
                    s,
                ),
            )
        };
        draw_icon(
            painter,
            icon,
            cx,
            cy,
            scale_f64(17.0, s),
            stroke_w,
            palette.text_muted,
        );
    }
}

#[allow(clippy::too_many_arguments)]
fn paint_sidebar_profile_vector(
    painter: &mut VectorPainter,
    state: &ShellState,
    rect: PixelRect,
    expanded: bool,
    palette: &ChromePalette,
    accent: [u8; 4],
    interaction: &UiInteractionState,
    s: f32,
) {
    if !rect.is_non_empty() {
        return;
    }
    let target = ChromeHitTarget::ProfileButton;
    let (pr, ctrl_r) = (
        scale_rect(rect, s),
        scale_f64(f64::from(RADIUS_CONTROL_PX), s),
    );
    if state.profile_switcher.open || interaction.is_hovered(&target) {
        painter.fill_rounded_rect(pr, ctrl_r, palette.hover_bg);
    } else if interaction.is_pressed(&target) {
        painter.fill_rounded_rect(pr, ctrl_r, palette.press_bg);
    }
    let avatar_d = 27u32.min(rect.height.saturating_sub(6)).max(16);
    let cy = f64::from(pr.y) + f64::from(pr.height) * 0.5;
    let cx = if expanded && rect.width >= 80 {
        scale_f64(f64::from(rect.x + 8) + f64::from(avatar_d) * 0.5, s)
    } else {
        f64::from(pr.x) + f64::from(pr.width) * 0.5
    };
    painter.fill_circle(cx, cy, scale_f64(f64::from(avatar_d) * 0.5, s), accent);
    if expanded && rect.width >= 80 {
        draw_icon(
            painter,
            ChromeIcon::ChevronUp,
            scale_f64(f64::from(rect.x + rect.width.saturating_sub(16)), s),
            cy,
            scale_f64(14.0, s),
            scale_f64(f64::from(ICON_STROKE_PX), s),
            palette.text_muted,
        );
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn draw_sidebar_chrome_labels(
    buf: &mut [u8],
    cw: u32,
    ch: u32,
    state: &ShellState,
    layout: &ChromeLayout,
    palette: &ChromePalette,
    accent: [u8; 4],
    s: f32,
) {
    let Some(sb) = layout.sidebar else { return };
    let expanded = state.sidebar_mode == SidebarMode::VerticalExpanded;
    if expanded
        && let Some(sw) = sidebar_space_switcher_rect(sb, layout.window_w)
        && sw.width >= 96
    {
        let name = state
            .active_workspace()
            .map_or("Space", |ws| ws.name.as_str());
        let (tx, ty) = (
            sw.x.saturating_add(36),
            sw.y.saturating_add(sw.height.saturating_sub(GLYPH_H) / 2),
        );
        draw_text_rgba_scaled(
            buf,
            cw,
            ch,
            scale_u32(tx, s),
            scale_u32(ty, s),
            scale_u32(sw.x.saturating_add(sw.width).saturating_sub(tx + 28), s),
            s,
            accent,
            name,
        );
    }
    if let Some(pill) = sidebar_new_tab_pill_rect(sb, layout, expanded)
        && pill.width >= 80
    {
        let ty = pill
            .y
            .saturating_add(pill.height.saturating_sub(GLYPH_H) / 2);
        draw_text_rgba_scaled(
            buf,
            cw,
            ch,
            scale_u32(pill.x + 34, s),
            scale_u32(ty, s),
            scale_u32(pill.width.saturating_sub(42), s),
            s,
            palette.text,
            "New tab",
        );
    }
    let prof = layout.profile_button;
    if prof.is_non_empty()
        && let Some(profile) = state.active_profile()
    {
        let avatar_d = 27u32.min(prof.height.saturating_sub(6)).max(16);
        let initial = profile
            .meta
            .initials
            .chars()
            .next()
            .map_or_else(|| "P".to_owned(), |c| c.to_ascii_uppercase().to_string());
        let ax = if expanded && prof.width >= 80 {
            prof.x + 8 + avatar_d.saturating_sub(6) / 2
        } else {
            prof.x + prof.width.saturating_sub(6) / 2
        };
        let ay = prof
            .y
            .saturating_add(prof.height.saturating_sub(GLYPH_H) / 2);
        draw_text_rgba_scaled(
            buf,
            cw,
            ch,
            scale_u32(ax, s),
            scale_u32(ay, s),
            scale_u32(avatar_d, s),
            s,
            palette.on_accent,
            &initial,
        );
        if expanded && prof.width >= 80 {
            let nx = prof.x.saturating_add(avatar_d + 16);
            draw_text_rgba_scaled(
                buf,
                cw,
                ch,
                scale_u32(nx, s),
                scale_u32(ay, s),
                scale_u32(prof.x.saturating_add(prof.width).saturating_sub(nx + 26), s),
                s,
                palette.text,
                &profile.meta.display_name,
            );
        }
    }
}
