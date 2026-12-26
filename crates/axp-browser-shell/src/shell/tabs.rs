//! Chrome container and tab strip painting helpers for browser chrome.

use crate::interaction::{UiInteractionState, tab_close_button_rect};
use crate::model::{ShellState, SidebarMode, TabItem};
use crate::shell::font_vector::{UiFont, draw_text_styled};
use crate::shell::icons::{UiIcon, draw_icon};
use crate::shell::layout::{PixelRect, ShellHitTarget, ShellLayout};
use crate::shell::paint::{ShellPalette, centered_text_top_y};
use crate::shell::vector::{VectorPainter, fill_rect, scale_f64, scale_rect, scale_u32};
use crate::tokens::{ICON_STROKE_PX, RADIUS_CONTROL_PX};

pub(crate) fn paint_chrome_containers(
    buf: &mut [u8],
    cw: u32,
    ch: u32,
    layout: &ShellLayout,
    palette: &ShellPalette,
    s: f32,
) {
    if let Some(container_rect) = layout.sidebar.or(layout.top_tab_strip) {
        let cr_phys = scale_rect(container_rect, s);
        if layout.sidebar.is_some() {
            let mut sb_vec = VectorPainter::new(cw, ch);
            sb_vec.fill_linear_gradient_rect(cr_phys, 0.0, palette.sidebar_top, palette.sidebar_bg);
            sb_vec.render_into_rgba(buf, cw, ch);
            let line_w = scale_u32(1, s).max(1);
            let right_line = PixelRect {
                x: cr_phys
                    .x
                    .saturating_add(cr_phys.width.saturating_sub(line_w)),
                y: cr_phys.y,
                width: line_w,
                height: cr_phys.height,
            };
            fill_rect(buf, cw, ch, right_line, palette.divider);
        } else {
            fill_rect(buf, cw, ch, cr_phys, palette.sidebar_bg);
        }
    }
    if layout.omnibox.width > 0 && layout.omnibox.height > 0 {
        let bar_phys = scale_rect(layout.omnibox, s);
        fill_rect(buf, cw, ch, bar_phys, palette.omnibox_bg);
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn paint_tabs_vector(
    painter: &mut VectorPainter,
    state: &ShellState,
    layout: &ShellLayout,
    palette: &ShellPalette,
    accent: [u8; 4],
    interaction: &UiInteractionState,
    s: f32,
) {
    let Some(ws) = state.active_workspace() else {
        return;
    };
    let active_id = ws.active_tab_id;
    let compact = state.sidebar_mode == SidebarMode::VerticalCompact;
    let tab_r = scale_f64(f64::from(RADIUS_CONTROL_PX), s);
    let stroke_w = f64::from(ICON_STROKE_PX);

    for (idx, (tab_id, rect)) in layout.tab_rects.iter().enumerate() {
        let Some(tab) = ws.tabs.iter().find(|t| t.tab_id == *tab_id) else {
            continue;
        };
        let is_active = active_id == Some(*tab_id);
        let target = ShellHitTarget::Tab(*tab_id);
        let pr = scale_rect(*rect, s);

        if interaction.is_pressed(&target) && !is_active {
            painter.fill_rounded_rect(pr, tab_r, palette.press_bg);
        } else if is_active {
            painter.fill_rounded_rect(pr, tab_r, palette.tint);
        } else if interaction.is_hovered(&target) {
            painter.fill_rounded_rect(pr, tab_r, palette.hover_bg);
        } else if layout.top_tab_strip.is_some() {
            painter.fill_rounded_rect(pr, tab_r, palette.tab_active_bg);
        }
        if interaction.is_focused(&target) {
            painter.stroke_rounded_rect(pr, tab_r, scale_f64(2.0, s), accent);
        }

        let cy = f64::from(pr.y) + f64::from(pr.height) * 0.5;
        let icon = if tab.is_pinned {
            UiIcon::Pin
        } else if idx % 2 == 1 {
            UiIcon::FileText
        } else {
            UiIcon::Mountain
        };
        let icon_color = if is_active {
            accent
        } else if tab.agent_active {
            palette.banner_bg
        } else if idx % 2 == 1 {
            palette.tls_warn
        } else {
            palette.info
        };
        let icon_cx = if compact {
            f64::from(pr.x) + f64::from(pr.width) * 0.5
        } else {
            scale_f64(f64::from(rect.x.saturating_add(17)), s)
        };
        draw_icon(
            painter,
            icon,
            icon_cx,
            cy,
            scale_f64(16.0, s),
            stroke_w,
            icon_color,
        );

        if !compact
            && rect.width >= 76
            && (is_active
                || interaction.is_hovered(&target)
                || interaction.is_tab_close_hovered(*tab_id))
        {
            paint_tab_close_button(
                painter,
                *tab_id,
                *rect,
                cy,
                stroke_w,
                palette,
                interaction,
                s,
            );
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn paint_tab_close_button(
    painter: &mut VectorPainter,
    tab_id: u64,
    tab_rect: PixelRect,
    cy: f64,
    stroke_w: f64,
    palette: &ShellPalette,
    interaction: &UiInteractionState,
    s: f32,
) {
    let close_pr = scale_rect(tab_close_button_rect(tab_rect), s);
    let close_r = scale_f64(5.0, s);
    if interaction.is_tab_close_pressed(tab_id) {
        painter.fill_rounded_rect(close_pr, close_r, palette.press_bg);
    } else if interaction.is_tab_close_hovered(tab_id) {
        painter.fill_rounded_rect(close_pr, close_r, palette.hover_bg);
    }
    let close_cx = f64::from(close_pr.x) + f64::from(close_pr.width) * 0.5;
    let close_color =
        if interaction.is_tab_close_hovered(tab_id) || interaction.is_tab_close_pressed(tab_id) {
            palette.text
        } else {
            palette.text_muted
        };
    draw_icon(
        painter,
        UiIcon::Close,
        close_cx,
        cy,
        scale_f64(12.0, s),
        stroke_w,
        close_color,
    );
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn draw_tab_labels(
    buf: &mut [u8],
    cw: u32,
    ch: u32,
    state: &ShellState,
    layout: &ShellLayout,
    palette: &ShellPalette,
    accent: [u8; 4],
    s: f32,
) {
    let Some(ws) = state.active_workspace() else {
        return;
    };
    let active_id = ws.active_tab_id;
    let compact = state.sidebar_mode == SidebarMode::VerticalCompact;
    if compact {
        return;
    }
    for (tab_id, rect) in &layout.tab_rects {
        let Some(tab) = ws.tabs.iter().find(|t| t.tab_id == *tab_id) else {
            continue;
        };
        let is_active = active_id == Some(*tab_id);
        draw_single_tab_label(buf, cw, ch, *rect, tab, is_active, palette, accent, s);
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_single_tab_label(
    buf: &mut [u8],
    cw: u32,
    ch: u32,
    rect: PixelRect,
    tab: &TabItem,
    is_active: bool,
    palette: &ShellPalette,
    accent: [u8; 4],
    s: f32,
) {
    let text_x = rect.x.saturating_add(34);
    let right_pad = if rect.width >= 76 { 24 } else { 8 };
    let max_w = rect
        .x
        .saturating_add(rect.width)
        .saturating_sub(text_x)
        .saturating_sub(right_pad);
    let color = if is_active { accent } else { palette.text };
    let font = UiFont::Regular;
    draw_text_styled(
        buf,
        cw,
        ch,
        scale_u32(text_x, s),
        centered_text_top_y(rect, 13.0, font, s),
        scale_u32(max_w, s),
        13.0 * s,
        font,
        color,
        &tab.title,
    );
}
