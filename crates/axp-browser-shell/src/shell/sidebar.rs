//! Sidebar chrome vector and label painting routines.

use axp_browser_ui::{TOOLBAR_HEIGHT_PX, sidebar_foot_rect, sidebar_space_switcher_rect};

use crate::interaction::UiInteractionState;
use crate::model::{ShellState, SidebarMode};
use crate::shell::control_hit::ShellControlHit;
use crate::shell::font_vector::{
    UiFont, draw_text_styled, measure_text_styled, vertical_center_text_y,
};
use crate::shell::icons::{UiIcon, draw_icon};
use crate::shell::layout::{PixelRect, ShellHitTarget, ShellLayout};
use crate::shell::paint::ShellPalette;
use crate::shell::vector::{VectorPainter, scale_f64, scale_rect, scale_u32};
use crate::tokens::{ICON_STROKE_PX, RADIUS_CONTROL_PX};

const FOOT_ITEMS: [(UiIcon, ShellControlHit); 4] = [
    (UiIcon::LayoutGrid, ShellControlHit::SidebarOverview),
    (UiIcon::Bookmark, ShellControlHit::SidebarBookmarks),
    (UiIcon::Download, ShellControlHit::SidebarDownloads),
    (UiIcon::Settings, ShellControlHit::SidebarSettings),
];

fn centered_text_top_y(rect: PixelRect, font_px_logical: f32, font: UiFont, s: f32) -> u32 {
    vertical_center_text_y(
        scale_u32(rect.y, s),
        scale_u32(rect.height, s),
        font_px_logical * s,
        font,
    )
}

#[allow(clippy::too_many_arguments)]
fn paint_top_new_tab_button(
    painter: &mut VectorPainter,
    rect: PixelRect,
    palette: &ShellPalette,
    accent: [u8; 4],
    interaction: &UiInteractionState,
    stroke_w: f64,
    s: f32,
) {
    if !rect.is_non_empty() {
        return;
    }
    let pr = scale_rect(rect, s);
    let target = ShellHitTarget::NewTabButton;
    let ctrl_r = scale_f64(f64::from(RADIUS_CONTROL_PX), s);
    if interaction.is_pressed(&target) {
        painter.fill_rounded_rect(pr, ctrl_r, palette.press_bg);
    } else if interaction.is_hovered(&target) {
        painter.fill_rounded_rect(pr, ctrl_r, palette.hover_bg);
    }
    if interaction.is_focused(&target) {
        painter.stroke_rounded_rect(pr, ctrl_r, scale_f64(2.0, s), accent);
    }
    let cx = f64::from(pr.x) + f64::from(pr.width) * 0.5;
    let cy = f64::from(pr.y) + f64::from(pr.height) * 0.5;
    let color = if interaction.is_hovered(&target) || interaction.is_pressed(&target) {
        palette.text
    } else {
        palette.text_muted
    };
    draw_icon(
        painter,
        UiIcon::NewTab,
        cx,
        cy,
        scale_f64(16.0, s),
        stroke_w,
        color,
    );
}

#[allow(clippy::too_many_arguments)]
fn paint_sidebar_toggle_button(
    painter: &mut VectorPainter,
    sb: PixelRect,
    expanded: bool,
    palette: &ShellPalette,
    accent: [u8; 4],
    interaction: &UiInteractionState,
    ctrl_r: f64,
    stroke_w: f64,
    s: f32,
) {
    if sb.height < TOOLBAR_HEIGHT_PX {
        return;
    }
    let header_cy_log = sb.y.saturating_add(TOOLBAR_HEIGHT_PX / 2);
    let cx_log = if expanded {
        sb.x.saturating_add(sb.width.saturating_sub(24))
    } else {
        sb.x.saturating_add(sb.width / 2)
    };
    let btn_rect = PixelRect {
        x: cx_log.saturating_sub(16),
        y: header_cy_log.saturating_sub(16),
        width: 32,
        height: 32,
    };
    let btn_pr = scale_rect(btn_rect, s);
    let ctrl = ShellControlHit::SidebarToggle;
    if interaction.is_control_pressed(ctrl) {
        painter.fill_rounded_rect(btn_pr, ctrl_r, palette.press_bg);
    } else if interaction.is_control_hovered(ctrl) {
        painter.fill_rounded_rect(btn_pr, ctrl_r, palette.hover_bg);
    }
    if interaction.is_control_focused(ctrl) {
        painter.stroke_rounded_rect(btn_pr, ctrl_r, scale_f64(2.0, s), accent);
    }
    let icon_color = if interaction.is_control_hovered(ctrl) || interaction.is_control_pressed(ctrl)
    {
        palette.text
    } else {
        palette.text_muted
    };
    draw_icon(
        painter,
        UiIcon::SidebarToggle,
        scale_f64(f64::from(cx_log), s),
        scale_f64(f64::from(header_cy_log), s),
        scale_f64(18.0, s),
        stroke_w,
        icon_color,
    );
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn paint_sidebar_chrome_vector(
    painter: &mut VectorPainter,
    state: &ShellState,
    layout: &ShellLayout,
    palette: &ShellPalette,
    accent: [u8; 4],
    interaction: &UiInteractionState,
    s: f32,
) {
    let stroke_w = f64::from(ICON_STROKE_PX);
    let Some(sb) = layout.sidebar else {
        paint_top_new_tab_button(
            painter,
            layout.new_tab_button,
            palette,
            accent,
            interaction,
            stroke_w,
            s,
        );
        return;
    };
    let expanded = state.sidebar_mode == SidebarMode::VerticalExpanded;
    let ctrl_r = scale_f64(f64::from(RADIUS_CONTROL_PX), s);
    paint_sidebar_toggle_button(
        painter,
        sb,
        expanded,
        palette,
        accent,
        interaction,
        ctrl_r,
        stroke_w,
        s,
    );
    paint_sidebar_space_switcher(
        painter,
        sb,
        layout.window_w,
        expanded,
        palette,
        accent,
        interaction,
        ctrl_r,
        stroke_w,
        s,
    );
    if expanded && layout.new_tab_button.is_non_empty() {
        let pill = layout.new_tab_button;
        let pr = scale_rect(pill, s);
        let target = ShellHitTarget::NewTabButton;
        let fill = if interaction.is_pressed(&target) {
            palette.press_bg
        } else if interaction.is_hovered(&target) {
            palette.hover_bg
        } else {
            palette.raised
        };
        painter.fill_rounded_rect(pr, ctrl_r, fill);
        if interaction.is_focused(&target) {
            painter.stroke_rounded_rect(pr, ctrl_r, scale_f64(2.0, s), accent);
        }
        let cy = f64::from(pr.y) + f64::from(pr.height) * 0.5;
        let cx = if pill.width >= 80 {
            scale_f64(f64::from(pill.x + 18), s)
        } else {
            f64::from(pr.x) + f64::from(pr.width) * 0.5
        };
        draw_icon(
            painter,
            UiIcon::NewTab,
            cx,
            cy,
            scale_f64(16.0, s),
            stroke_w,
            palette.text,
        );
    }
    paint_sidebar_foot_vector(
        painter,
        sb,
        expanded,
        layout.window_w,
        palette,
        accent,
        interaction,
        s,
    );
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
    palette: &ShellPalette,
    accent: [u8; 4],
    interaction: &UiInteractionState,
    ctrl_r: f64,
    stroke_w: f64,
    s: f32,
) {
    let Some(sw) = sidebar_space_switcher_rect(sb, window_w) else {
        return;
    };
    let pr = scale_rect(sw, s);
    let ctrl = ShellControlHit::SpaceSwitcher;
    let fill = if interaction.is_control_pressed(ctrl) {
        palette.press_bg
    } else if interaction.is_control_hovered(ctrl) {
        palette.hover_bg
    } else {
        palette.tint
    };
    painter.fill_rounded_rect(pr, ctrl_r, fill);
    if interaction.is_control_focused(ctrl) {
        painter.stroke_rounded_rect(pr, ctrl_r, scale_f64(2.0, s), accent);
    }
    let cy = f64::from(pr.y) + f64::from(pr.height) * 0.5;
    if expanded && sw.width >= 96 {
        draw_icon(
            painter,
            UiIcon::Mountain,
            scale_f64(f64::from(sw.x + 20), s),
            cy,
            scale_f64(18.0, s),
            stroke_w,
            accent,
        );
        draw_icon(
            painter,
            UiIcon::ChevronsUpDown,
            scale_f64(f64::from(sw.x + sw.width.saturating_sub(18)), s),
            cy,
            scale_f64(14.0, s),
            stroke_w,
            accent,
        );
    } else {
        draw_icon(
            painter,
            UiIcon::Mountain,
            f64::from(pr.x) + f64::from(pr.width) * 0.5,
            cy,
            scale_f64(18.0, s),
            stroke_w,
            accent,
        );
    }
}

#[allow(clippy::too_many_arguments)]
fn paint_sidebar_foot_vector(
    painter: &mut VectorPainter,
    sb: PixelRect,
    expanded: bool,
    window_w: u32,
    palette: &ShellPalette,
    accent: [u8; 4],
    interaction: &UiInteractionState,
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
        palette.border_hairline,
    );
    let stroke_w = f64::from(ICON_STROKE_PX);
    let ctrl_r = scale_f64(f64::from(RADIUS_CONTROL_PX), s);
    let count = FOOT_ITEMS.len() as u32;
    for (idx, (icon, ctrl)) in FOOT_ITEMS.into_iter().enumerate() {
        let slot_rect = if expanded {
            let sw = (foot.width / count).max(1);
            PixelRect {
                x: foot.x.saturating_add(sw * (idx as u32)).saturating_add(2),
                y: foot.y.saturating_add(3),
                width: sw.saturating_sub(4),
                height: foot.height.saturating_sub(6),
            }
        } else {
            let y0 = foot.y.saturating_add(6);
            let sh = (foot.height.saturating_sub(8) / count).max(1);
            PixelRect {
                x: foot.x.saturating_add(4),
                y: y0.saturating_add(sh * (idx as u32)).saturating_add(2),
                width: foot.width.saturating_sub(8),
                height: sh.saturating_sub(4),
            }
        };
        let slot_pr = scale_rect(slot_rect, s);
        if interaction.is_control_pressed(ctrl) {
            painter.fill_rounded_rect(slot_pr, ctrl_r, palette.press_bg);
        } else if interaction.is_control_hovered(ctrl) {
            painter.fill_rounded_rect(slot_pr, ctrl_r, palette.hover_bg);
        }
        if interaction.is_control_focused(ctrl) {
            painter.stroke_rounded_rect(slot_pr, ctrl_r, scale_f64(2.0, s), accent);
        }
        let cx = f64::from(slot_pr.x) + f64::from(slot_pr.width) * 0.5;
        let cy = f64::from(slot_pr.y) + f64::from(slot_pr.height) * 0.5;
        let color = if interaction.is_control_hovered(ctrl) || interaction.is_control_pressed(ctrl)
        {
            palette.text
        } else {
            palette.text_muted
        };
        draw_icon(painter, icon, cx, cy, scale_f64(17.0, s), stroke_w, color);
    }
}

#[allow(clippy::too_many_arguments)]
fn paint_sidebar_profile_vector(
    painter: &mut VectorPainter,
    state: &ShellState,
    rect: PixelRect,
    expanded: bool,
    palette: &ShellPalette,
    accent: [u8; 4],
    interaction: &UiInteractionState,
    s: f32,
) {
    if !rect.is_non_empty() {
        return;
    }
    let target = ShellHitTarget::ProfileButton;
    let (pr, ctrl_r) = (
        scale_rect(rect, s),
        scale_f64(f64::from(RADIUS_CONTROL_PX), s),
    );
    if interaction.is_pressed(&target) {
        painter.fill_rounded_rect(pr, ctrl_r, palette.press_bg);
    } else if state.profile_switcher.open || interaction.is_hovered(&target) {
        painter.fill_rounded_rect(pr, ctrl_r, palette.hover_bg);
    }
    if interaction.is_focused(&target) {
        painter.stroke_rounded_rect(pr, ctrl_r, scale_f64(2.0, s), accent);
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
            UiIcon::ChevronUp,
            scale_f64(f64::from(rect.x + rect.width.saturating_sub(16)), s),
            cy,
            scale_f64(14.0, s),
            f64::from(ICON_STROKE_PX),
            palette.text_muted,
        );
    }
}

struct SidebarLabelCtx<'a> {
    state: &'a ShellState,
    layout: &'a ShellLayout,
    palette: &'a ShellPalette,
    accent: [u8; 4],
    s: f32,
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn draw_sidebar_chrome_labels(
    buf: &mut [u8],
    cw: u32,
    ch: u32,
    state: &ShellState,
    layout: &ShellLayout,
    palette: &ShellPalette,
    accent: [u8; 4],
    s: f32,
) {
    let Some(sb) = layout.sidebar else { return };
    let ctx = SidebarLabelCtx {
        state,
        layout,
        palette,
        accent,
        s,
    };
    let expanded = state.sidebar_mode == SidebarMode::VerticalExpanded;
    if expanded {
        draw_sidebar_header_labels(buf, cw, ch, sb, &ctx);
    }
    draw_sidebar_profile_label(buf, cw, ch, expanded, &ctx);
}

fn draw_sidebar_header_labels(
    buf: &mut [u8],
    cw: u32,
    ch: u32,
    sb: PixelRect,
    ctx: &SidebarLabelCtx<'_>,
) {
    let s = ctx.s;
    if let Some(sw) = sidebar_space_switcher_rect(sb, ctx.layout.window_w)
        && sw.width >= 96
    {
        let name = ctx
            .state
            .active_workspace()
            .map_or("Main", |ws| ws.name.as_str());
        let tx = sw.x.saturating_add(36);
        draw_text_styled(
            buf,
            cw,
            ch,
            scale_u32(tx, s),
            centered_text_top_y(sw, 13.5, UiFont::SemiBold, s),
            scale_u32(sw.x.saturating_add(sw.width).saturating_sub(tx + 28), s),
            13.5 * s,
            UiFont::SemiBold,
            ctx.accent,
            name,
        );
    }
    let pill = ctx.layout.new_tab_button;
    if pill.is_non_empty() && pill.width >= 80 {
        draw_text_styled(
            buf,
            cw,
            ch,
            scale_u32(pill.x.saturating_add(36), s),
            centered_text_top_y(pill, 13.0, UiFont::Regular, s),
            scale_u32(pill.width.saturating_sub(44), s),
            13.0 * s,
            UiFont::Regular,
            ctx.palette.text,
            "New tab",
        );
    }
    if pill.is_non_empty()
        && let Some((_, first_tab)) = ctx.layout.tab_rects.first()
    {
        let section_top = pill.y.saturating_add(pill.height);
        let section_h = first_tab.y.saturating_sub(section_top);
        if section_h >= 16 {
            let any_pinned = ctx
                .state
                .active_workspace()
                .is_some_and(|ws| ws.tabs.iter().any(|t| t.is_pinned));
            let label = if any_pinned { "Pinned" } else { "Today" };
            let section_rect = PixelRect {
                x: first_tab.x,
                y: section_top.saturating_add(2),
                width: first_tab.width,
                height: section_h.saturating_sub(2),
            };
            draw_text_styled(
                buf,
                cw,
                ch,
                scale_u32(first_tab.x.saturating_add(10), s),
                centered_text_top_y(section_rect, 11.0, UiFont::Medium, s),
                scale_u32(first_tab.width.saturating_sub(14), s),
                11.0 * s,
                UiFont::Medium,
                ctx.palette.text_muted,
                label,
            );
        }
    }
}

fn draw_sidebar_profile_label(
    buf: &mut [u8],
    cw: u32,
    ch: u32,
    expanded: bool,
    ctx: &SidebarLabelCtx<'_>,
) {
    let prof = ctx.layout.profile_button;
    let Some(profile) = ctx.state.active_profile() else {
        return;
    };
    if !prof.is_non_empty() {
        return;
    }
    let s = ctx.s;
    let avatar_d = 27u32.min(prof.height.saturating_sub(6)).max(16);
    let initial = profile
        .meta
        .initials
        .chars()
        .next()
        .map_or_else(|| "P".to_owned(), |c| c.to_ascii_uppercase().to_string());
    let avatar_px = 12.5 * s;
    let initial_w = measure_text_styled(avatar_px, UiFont::SemiBold, &initial) as f32;
    let avatar_center_x = if expanded && prof.width >= 80 {
        (prof.x as f32 + 8.0 + avatar_d as f32 * 0.5) * s
    } else {
        (prof.x as f32 + prof.width as f32 * 0.5) * s
    };
    let ax = (avatar_center_x - initial_w * 0.5).round().max(0.0) as u32;
    let ay = centered_text_top_y(prof, 12.5, UiFont::SemiBold, s);
    draw_text_styled(
        buf,
        cw,
        ch,
        ax,
        ay,
        scale_u32(avatar_d, s),
        avatar_px,
        UiFont::SemiBold,
        ctx.palette.on_accent,
        &initial,
    );
    if expanded && prof.width >= 80 {
        let nx = prof.x.saturating_add(avatar_d + 16);
        draw_text_styled(
            buf,
            cw,
            ch,
            scale_u32(nx, s),
            centered_text_top_y(prof, 13.0, UiFont::SemiBold, s),
            scale_u32(prof.x.saturating_add(prof.width).saturating_sub(nx + 26), s),
            13.0 * s,
            UiFont::SemiBold,
            ctx.palette.text,
            &profile.meta.display_name,
        );
    }
}
