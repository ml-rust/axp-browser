//! Overlay and DevTools dock painters for browser chrome.

use crate::devtools::{DevToolsState, DevToolsTab};
use crate::interaction::UiInteractionState;
use crate::model::ShellState;
use crate::shell::devtools_console::draw_console_pane;
use crate::shell::devtools_network::draw_network_pane;
use crate::shell::devtools_paint::{
    CanvasCtx, devtools_tab_title, draw_device_emulation_banner, draw_devtools_footer,
    draw_dom_tree_pane, draw_styles_pane, hline, measure_logical, syntax_colors, vline,
};
use crate::shell::devtools_sources_perf::{draw_performance_pane, draw_sources_pane};
use crate::shell::devtools_storage_axp::{draw_axp_pane, draw_storage_pane};
use crate::shell::font_bitmap::{GLYPH_H, draw_text_rgba_scaled};
use crate::shell::font_vector::{UiFont, draw_text_styled};
use crate::shell::icons::{UiIcon, draw_icon};
use crate::shell::layout::{PixelRect, ShellLayout};
use crate::shell::overlays_extra::draw_omnibox_dropdown;
use crate::shell::paint::ShellPalette;
use crate::shell::vector::{VectorPainter, clamp_scale_factor, fill_rect, scale_rect, scale_u32};
use crate::tokens::{ICON_STROKE_PX, POPOVER_RADIUS_PX, RADIUS_CONTROL_PX, RADIUS_PANEL_PX};

pub(crate) const SEARCH_INPUT_RADIUS: f64 = 10.0;

/// Shared rendering context for chrome overlay and popover painters.
pub(crate) struct OverlayPaintCtx<'a> {
    pub(crate) state: &'a ShellState,
    pub(crate) layout: &'a ShellLayout,
    pub(crate) palette: &'a ShellPalette,
    pub(crate) accent: [u8; 4],
    pub(crate) interaction: &'a UiInteractionState,
    pub(crate) scale: f32,
    pub(crate) omnibox_rect: PixelRect,
}

pub(crate) fn draw_overlays(buf: &mut [u8], cw: u32, ch: u32, ctx: &OverlayPaintCtx<'_>) {
    let state = ctx.state;
    let layout = ctx.layout;
    let palette = ctx.palette;
    let accent = ctx.accent;
    let interaction = ctx.interaction;
    let c = layout.content;
    let s = clamp_scale_factor(ctx.scale);
    if c.width == 0 || c.height == 0 {
        return;
    }
    if state.find_bar.open {
        crate::shell::find_bar::draw_find_bar_and_highlights(
            buf, cw, ch, state, c, palette, accent, s,
        );
    }
    if let Some(dock) = layout.devtools_dock {
        if state.devtools.device_emulation {
            let above = PixelRect {
                x: layout.content.x,
                y: layout.content.y,
                width: layout.content.width,
                height: layout.content.height.saturating_sub(dock.height),
            };
            let syn = syntax_colors(palette, accent);
            draw_device_emulation_banner(
                buf,
                cw,
                ch,
                above,
                &state.devtools,
                palette,
                accent,
                &syn,
                s,
            );
        }
        draw_devtools_dock(
            buf,
            cw,
            ch,
            dock,
            &layout.devtools_tab_rects,
            &state.devtools,
            palette,
            accent,
            s,
        );
    }
    if state.omnibox.focused && !state.command_palette.open {
        draw_omnibox_dropdown(buf, cw, ch, ctx, s);
    }
    if state.command_palette.open {
        draw_command_palette(buf, cw, ch, c, state, palette, accent, interaction, s);
    }
    if let Some(glance) = state.glance.as_ref() {
        let w = 520u32.min(c.width.saturating_sub(24).max(1));
        let h = 260u32.min(c.height.saturating_sub(24).max(1));
        let card = PixelRect {
            x: c.x.saturating_add((c.width.saturating_sub(w)) / 2),
            y: c.y.saturating_add((c.height.saturating_sub(h)) / 2),
            width: w,
            height: h,
        };
        let label = format!("GLANCE: {} - {}", glance.title, glance.url);
        let alpha = if interaction.popover_alpha > 0.0 {
            interaction.popover_alpha
        } else {
            1.0
        };
        draw_rounded_overlay_card(
            buf,
            cw,
            ch,
            card,
            f64::from(POPOVER_RADIUS_PX),
            None,
            &label,
            palette,
            accent,
            true,
            alpha,
            layout.window_w,
            layout.window_h,
            s,
        );
    }
    if state.context_menu.open {
        crate::context_menu::draw_context_menu_scaled(
            buf,
            cw,
            ch,
            &state.context_menu,
            state.theme_mode,
            accent,
            s,
        );
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_command_palette(
    buf: &mut [u8],
    cw: u32,
    ch: u32,
    content: PixelRect,
    state: &ShellState,
    palette: &ShellPalette,
    accent: [u8; 4],
    interaction: &UiInteractionState,
    s: f32,
) {
    let entries = state.command_palette.matching_entries(state);
    let visible_count = entries.len().min(6);
    let (header_h, row_h, footer_h) = (44u32, 37u32, 36u32);
    let desired_h = 16 + header_h + (visible_count as u32) * row_h + footer_h;
    let pct_w = (content.width.saturating_mul(76) / 100).max(1);
    let w = 680u32
        .min(pct_w)
        .min(content.width.saturating_sub(16).max(1));
    let h = desired_h.min(content.height.saturating_sub(16).max(1));
    let card = PixelRect {
        x: content
            .x
            .saturating_add((content.width.saturating_sub(w)) / 2),
        y: content
            .y
            .saturating_add(12.min(content.height.saturating_sub(h))),
        width: w,
        height: h,
    };
    let search = PixelRect {
        x: card.x.saturating_add(8),
        y: card.y.saturating_add(8),
        width: card.width.saturating_sub(16),
        height: header_h.min(card.height.saturating_sub(16)),
    };
    let selected_idx = state
        .command_palette
        .selected_index
        .min(visible_count.saturating_sub(1));
    let panel_r = f64::from(RADIUS_PANEL_PX);
    let row_r = f64::from(RADIUS_CONTROL_PX);

    let mut painter = VectorPainter::new(cw, ch);
    painter.set_scale(s);
    painter.draw_shadow_stack(card, panel_r, 1.0);
    let opaque_bg = [
        palette.overlay_bg[0],
        palette.overlay_bg[1],
        palette.overlay_bg[2],
        255,
    ];
    painter.fill_rounded_rect(card, panel_r, opaque_bg);
    painter.stroke_rounded_rect(card, panel_r, 1.25, accent);
    draw_icon(
        &mut painter,
        UiIcon::Search,
        f64::from(search.x.saturating_add(14)),
        f64::from(search.y) + f64::from(search.height) * 0.5,
        16.0,
        f64::from(ICON_STROKE_PX),
        palette.text_muted,
    );
    let divider_y = search.y.saturating_add(search.height);
    painter.fill_rounded_rect(
        PixelRect {
            x: search.x,
            y: divider_y,
            width: search.width,
            height: 1,
        },
        0.0,
        palette.divider,
    );
    paint_command_palette_rows(
        &mut painter,
        card,
        divider_y,
        visible_count,
        row_h,
        footer_h,
        selected_idx,
        row_r,
        palette,
        accent,
        interaction,
    );
    painter.render_into_rgba(buf, cw, ch);
    draw_command_palette_labels(
        buf,
        cw,
        ch,
        card,
        search,
        divider_y,
        row_h,
        footer_h,
        selected_idx,
        &entries[..visible_count],
        &state.command_palette.query,
        palette,
        accent,
        s,
    );
}

#[allow(clippy::too_many_arguments)]
fn paint_command_palette_rows(
    painter: &mut VectorPainter,
    card: PixelRect,
    divider_y: u32,
    visible_count: usize,
    row_h: u32,
    footer_h: u32,
    selected_idx: usize,
    row_r: f64,
    palette: &ShellPalette,
    accent: [u8; 4],
    interaction: &UiInteractionState,
) {
    for idx in 0..visible_count {
        let ry = divider_y
            .saturating_add(4)
            .saturating_add((idx as u32) * row_h);
        if ry.saturating_add(row_h) > card.y.saturating_add(card.height).saturating_sub(footer_h) {
            break;
        }
        let row_rect = PixelRect {
            x: card.x.saturating_add(8),
            y: ry,
            width: card.width.saturating_sub(16),
            height: row_h.saturating_sub(2),
        };
        if interaction.press_slot.popover_row == Some(idx) {
            painter.fill_rounded_rect(row_rect, row_r, palette.press_bg);
            painter.stroke_rounded_rect(row_rect, row_r, 1.5, accent);
        } else if idx == selected_idx {
            painter.fill_rounded_rect(row_rect, row_r, palette.tint);
            painter.stroke_rounded_rect(row_rect, row_r, 1.5, accent);
        } else if interaction.hover_slot.popover_row == Some(idx) {
            painter.fill_rounded_rect(row_rect, row_r, palette.hover_bg);
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_command_palette_labels(
    buf: &mut [u8],
    cw: u32,
    ch: u32,
    card: PixelRect,
    search: PixelRect,
    divider_y: u32,
    row_h: u32,
    footer_h: u32,
    selected_idx: usize,
    entries: &[crate::palette::PaletteEntry],
    query: &str,
    palette: &ShellPalette,
    accent: [u8; 4],
    s: f32,
) {
    let label = if query.is_empty() {
        "Search commands or tabs..."
    } else {
        query
    };
    let color = if query.is_empty() {
        palette.text_muted
    } else {
        palette.text
    };
    let ty = search
        .y
        .saturating_add(search.height.saturating_sub(GLYPH_H) / 2);
    draw_text_rgba_scaled(
        buf,
        cw,
        ch,
        scale_u32(search.x.saturating_add(30), s),
        scale_u32(ty, s),
        scale_u32(search.width.saturating_sub(40), s),
        s,
        color,
        label,
    );
    let bottom_limit = card.y.saturating_add(card.height).saturating_sub(footer_h);
    for (idx, entry) in entries.iter().enumerate() {
        let ry = divider_y
            .saturating_add(4)
            .saturating_add((idx as u32) * row_h);
        if ry.saturating_add(row_h) > bottom_limit {
            break;
        }
        let text_y = ry.saturating_add(row_h.saturating_sub(GLYPH_H) / 2);
        let row_color = if idx == selected_idx {
            accent
        } else {
            palette.text
        };
        let max_detail_w = (card.width / 2).saturating_sub(24);
        let detail_w = if !entry.detail.is_empty() && card.width >= 260 {
            let raw_w = (entry.detail.chars().count() as u32)
                .saturating_mul(crate::shell::font_bitmap::GLYPH_ADVANCE);
            raw_w.min(max_detail_w)
        } else {
            0
        };
        let label_x = card.x.saturating_add(18);
        let label_max_w = card
            .width
            .saturating_sub(36)
            .saturating_sub(if detail_w > 0 { detail_w + 14 } else { 0 });
        draw_text_rgba_scaled(
            buf,
            cw,
            ch,
            scale_u32(label_x, s),
            scale_u32(text_y, s),
            scale_u32(label_max_w, s),
            s,
            row_color,
            &entry.label,
        );
        if detail_w > 0 {
            let detail_x = card
                .x
                .saturating_add(card.width)
                .saturating_sub(detail_w.saturating_add(18));
            draw_text_rgba_scaled(
                buf,
                cw,
                ch,
                scale_u32(detail_x, s),
                scale_u32(text_y, s),
                scale_u32(detail_w, s),
                s,
                palette.text_muted,
                &entry.detail,
            );
        }
    }
    let fy = bottom_limit.saturating_add(footer_h.saturating_sub(10).saturating_sub(GLYPH_H) / 2);
    draw_text_rgba_scaled(
        buf,
        cw,
        ch,
        scale_u32(card.x.saturating_add(16), s),
        scale_u32(fy, s),
        scale_u32(card.width.saturating_sub(32), s),
        s,
        palette.text_muted,
        "Up/Down Select · Enter Open · Esc Close",
    );
}

const DEVTOOLS_HEADER_H: u32 = 34;
const DEVTOOLS_FOOTER_H: u32 = 24;

fn draw_devtools_header_icons(
    canvas: &mut CanvasCtx<'_>,
    dock: PixelRect,
    tab_bar_h: u32,
    active_tab: DevToolsTab,
    palette: &ShellPalette,
    accent: [u8; 4],
) {
    let header_rect = PixelRect {
        height: tab_bar_h,
        ..dock
    };
    let mut vp = VectorPainter::new(canvas.cw, canvas.ch);
    vp.set_scale(canvas.s);
    vp.fill_rect_alpha(dock, palette.panel);
    vp.fill_rect_alpha(header_rect, palette.bg);
    // Left toolbar icons + right utility icons inside the 34px header bar.
    let cy = f64::from(dock.y) + f64::from(tab_bar_h) * 0.5;
    let stroke = f64::from(ICON_STROKE_PX);
    if dock.width >= 160 {
        let pick_col = if active_tab == DevToolsTab::Dom {
            accent
        } else {
            palette.text_muted
        };
        let lx = f64::from(dock.x.saturating_add(18));
        draw_icon(&mut vp, UiIcon::Crosshair, lx, cy, 14.5, stroke, pick_col);
        let sx = f64::from(dock.x.saturating_add(44));
        draw_icon(
            &mut vp,
            UiIcon::Smartphone,
            sx,
            cy,
            14.5,
            stroke,
            palette.text_muted,
        );
    }
    if dock.width >= 300 {
        let right = dock.x.saturating_add(dock.width);
        for (icon, offset) in [
            (UiIcon::Terminal, 76),
            (UiIcon::Settings, 48),
            (UiIcon::Close, 20),
        ] {
            let rx = f64::from(right.saturating_sub(offset));
            draw_icon(&mut vp, icon, rx, cy, 14.0, stroke, palette.text_muted);
        }
    }
    vp.render_into_rgba(canvas.buf, canvas.cw, canvas.ch);
}

fn draw_devtools_header_tabs(
    canvas: &mut CanvasCtx<'_>,
    header: PixelRect,
    tab_rects: &[(DevToolsTab, PixelRect)],
    active_tab: DevToolsTab,
    palette: &ShellPalette,
    accent: [u8; 4],
) {
    let show_right = header.width >= 300;
    let tabs_right = header
        .x
        .saturating_add(header.width)
        .saturating_sub(if show_right { 96 } else { 8 });
    let start_x = header.x.saturating_add(74);
    let ty = header
        .y
        .saturating_add(header.height.saturating_sub(13) / 2);
    let s = canvas.s;

    let total_w: u32 = tab_rects
        .iter()
        .map(|(tab, _)| measure_logical(12.5, UiFont::Medium, devtools_tab_title(*tab), s) + 18)
        .sum();
    let overflows = start_x.saturating_add(total_w) > tabs_right;
    let pill_reserve = if overflows { 44u32 } else { 0u32 };
    let draw_limit = tabs_right.saturating_sub(pill_reserve);

    let mut tx = start_x;
    let mut drawn = 0usize;
    for (tab, _) in tab_rects {
        let label = devtools_tab_title(*tab);
        let tw = measure_logical(12.5, UiFont::Medium, label, s);
        let slot_w = tw.saturating_add(18);
        if tx.saturating_add(slot_w) > draw_limit {
            break;
        }
        let is_active = *tab == active_tab;
        let color = if is_active {
            accent
        } else {
            palette.text_muted
        };
        draw_text_styled(
            canvas.buf,
            canvas.cw,
            canvas.ch,
            scale_u32(tx.saturating_add(9), s),
            scale_u32(ty, s),
            scale_u32(tw.saturating_add(2), s),
            12.5 * s,
            UiFont::Medium,
            color,
            label,
        );
        if is_active {
            let bar = PixelRect {
                x: tx.saturating_add(4),
                y: header.y.saturating_add(header.height.saturating_sub(2)),
                width: slot_w.saturating_sub(8),
                height: 2,
            };
            fill_rect(canvas.buf, canvas.cw, canvas.ch, scale_rect(bar, s), accent);
        }
        tx = tx.saturating_add(slot_w);
        drawn += 1;
    }

    let hidden = tab_rects.len().saturating_sub(drawn);
    if hidden > 0 {
        draw_devtools_overflow_pill(canvas, header, start_x, tabs_right, hidden, palette, accent);
    }
}

fn draw_devtools_overflow_pill(
    canvas: &mut CanvasCtx<'_>,
    header: PixelRect,
    start_x: u32,
    tabs_right: u32,
    hidden: usize,
    palette: &ShellPalette,
    accent: [u8; 4],
) {
    let s = canvas.s;
    let ov_lbl = format!("+{hidden} »");
    let ov_tw = measure_logical(11.0, UiFont::Medium, &ov_lbl, s);
    let pill_w = ov_tw.saturating_add(12);
    let pill_h = 20u32.min(header.height.saturating_sub(6));
    if tabs_right <= start_x.saturating_add(pill_w) {
        return;
    }
    let pill = PixelRect {
        x: tabs_right.saturating_sub(pill_w),
        y: header
            .y
            .saturating_add(header.height.saturating_sub(pill_h) / 2),
        width: pill_w,
        height: pill_h,
    };
    let mut vp = VectorPainter::new(canvas.cw, canvas.ch);
    vp.set_scale(s);
    vp.fill_rounded_rect(pill, f64::from(pill_h) * 0.5, palette.tint);
    vp.stroke_rounded_rect(pill, f64::from(pill_h) * 0.5, 1.0, palette.border_hairline);
    vp.render_into_rgba(canvas.buf, canvas.cw, canvas.ch);
    let ov_ty = pill.y.saturating_add(pill.height.saturating_sub(11) / 2);
    draw_text_styled(
        canvas.buf,
        canvas.cw,
        canvas.ch,
        scale_u32(pill.x.saturating_add(6), s),
        scale_u32(ov_ty, s),
        scale_u32(ov_tw.saturating_add(2), s),
        11.0 * s,
        UiFont::Medium,
        accent,
        &ov_lbl,
    );
}

#[allow(clippy::too_many_arguments)]
fn draw_devtools_dock(
    buf: &mut [u8],
    cw: u32,
    ch: u32,
    dock: PixelRect,
    tab_rects: &[(DevToolsTab, PixelRect)],
    devtools: &DevToolsState,
    palette: &ShellPalette,
    accent: [u8; 4],
    s: f32,
) {
    if dock.width == 0 || dock.height == 0 {
        return;
    }
    let tab_bar_h = DEVTOOLS_HEADER_H.min(dock.height);
    let header_rect = PixelRect {
        height: tab_bar_h,
        ..dock
    };
    let mut canvas = CanvasCtx { buf, cw, ch, s };
    draw_devtools_header_icons(
        &mut canvas,
        dock,
        tab_bar_h,
        devtools.active_tab,
        palette,
        accent,
    );
    let top_line = PixelRect { height: 1, ..dock };
    hline(canvas.buf, cw, ch, top_line, palette.divider, s);
    if devtools.dock == crate::devtools_suite::DevToolsDock::Right {
        vline(canvas.buf, cw, ch, dock, palette.divider, s);
    }
    let bot_line = PixelRect {
        y: dock.y.saturating_add(tab_bar_h.saturating_sub(1)),
        height: 1,
        ..dock
    };
    hline(canvas.buf, cw, ch, bot_line, palette.divider, s);
    if dock.width >= 160 {
        let sep = PixelRect {
            x: dock.x.saturating_add(62),
            y: dock.y.saturating_add(8),
            width: 1,
            height: tab_bar_h.saturating_sub(16),
        };
        vline(canvas.buf, cw, ch, sep, palette.divider, s);
    }
    draw_devtools_header_tabs(
        &mut canvas,
        header_rect,
        tab_rects,
        devtools.active_tab,
        palette,
        accent,
    );
    draw_devtools_body(buf, cw, ch, dock, tab_bar_h, devtools, palette, accent, s);
}

#[allow(clippy::too_many_arguments)]
fn draw_devtools_body(
    buf: &mut [u8],
    cw: u32,
    ch: u32,
    dock: PixelRect,
    tab_bar_h: u32,
    devtools: &DevToolsState,
    palette: &ShellPalette,
    accent: [u8; 4],
    s: f32,
) {
    let body_y = dock.y.saturating_add(tab_bar_h);
    let footer_h = DEVTOOLS_FOOTER_H.min(dock.height.saturating_sub(tab_bar_h));
    let footer_y = dock.y.saturating_add(dock.height).saturating_sub(footer_h);
    let syn = syntax_colors(palette, accent);

    if footer_y > body_y {
        let body = PixelRect {
            x: dock.x,
            y: body_y,
            width: dock.width,
            height: footer_y.saturating_sub(body_y),
        };
        dispatch_devtools_tab_body(buf, cw, ch, body, devtools, palette, accent, &syn, s);
    }
    if footer_h >= 16 {
        draw_devtools_footer(
            buf, cw, ch, dock, footer_y, footer_h, devtools, palette, accent, &syn, s,
        );
    }
}

#[allow(clippy::too_many_arguments)]
fn dispatch_devtools_tab_body(
    buf: &mut [u8],
    cw: u32,
    ch: u32,
    body: PixelRect,
    devtools: &DevToolsState,
    palette: &ShellPalette,
    accent: [u8; 4],
    syn: &crate::shell::devtools_paint::SyntaxColors,
    s: f32,
) {
    match devtools.active_tab {
        DevToolsTab::Dom if body.width >= 520 => {
            let split_x = body.x.saturating_add((body.width.saturating_mul(62)) / 100);
            let left = PixelRect {
                width: split_x.saturating_sub(body.x),
                ..body
            };
            draw_dom_tree_pane(buf, cw, ch, left, devtools, palette, accent, syn, s);
            vline(
                buf,
                cw,
                ch,
                PixelRect {
                    x: split_x,
                    width: 1,
                    ..body
                },
                palette.divider,
                s,
            );
            let rx = split_x.saturating_add(1);
            let right = PixelRect {
                x: rx,
                width: body.x.saturating_add(body.width).saturating_sub(rx),
                ..body
            };
            draw_styles_pane(buf, cw, ch, right, devtools, palette, accent, syn, s);
        }
        DevToolsTab::Dom => {
            draw_dom_tree_pane(buf, cw, ch, body, devtools, palette, accent, syn, s);
        }
        DevToolsTab::Css => draw_styles_pane(buf, cw, ch, body, devtools, palette, accent, syn, s),
        DevToolsTab::Network => {
            draw_network_pane(buf, cw, ch, body, devtools, palette, accent, syn, s);
        }
        DevToolsTab::Console => {
            draw_console_pane(buf, cw, ch, body, devtools, palette, accent, syn, s);
        }
        DevToolsTab::Sources => {
            draw_sources_pane(buf, cw, ch, body, devtools, palette, accent, syn, s);
        }
        DevToolsTab::Performance => {
            draw_performance_pane(buf, cw, ch, body, devtools, palette, accent, syn, s);
        }
        DevToolsTab::Storage => {
            draw_storage_pane(buf, cw, ch, body, devtools, palette, accent, syn, s);
        }
        DevToolsTab::AxpSemantic => {
            draw_axp_pane(buf, cw, ch, body, devtools, palette, accent, syn, s);
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_rounded_overlay_card(
    buf: &mut [u8],
    cw: u32,
    ch: u32,
    card: PixelRect,
    radius: f64,
    icon: Option<UiIcon>,
    title: &str,
    palette: &ShellPalette,
    border_color: [u8; 4],
    with_veil: bool,
    veil_alpha: f32,
    logical_w: u32,
    logical_h: u32,
    s: f32,
) {
    if card.width == 0 || card.height == 0 {
        return;
    }
    let mut painter = VectorPainter::new(cw, ch);
    painter.set_scale(s);
    if with_veil {
        painter.draw_backdrop_veil(logical_w, logical_h, veil_alpha);
    }
    painter.draw_shadow_stack(card, radius, 0.85);
    painter.fill_rounded_rect(card, radius, palette.overlay_bg);
    painter.stroke_rounded_rect(card, radius, 1.0, border_color);
    let mut text_offset = 12u32;
    if let Some(ic) = icon {
        draw_icon(
            &mut painter,
            ic,
            f64::from(card.x.saturating_add(16)),
            f64::from(card.y) + f64::from(card.height) * 0.5,
            13.0,
            1.5,
            palette.text_muted,
        );
        text_offset = 28;
    }
    painter.render_into_rgba(buf, cw, ch);
    let text_y = card
        .y
        .saturating_add(card.height.saturating_sub(GLYPH_H) / 2);
    draw_text_rgba_scaled(
        buf,
        cw,
        ch,
        scale_u32(card.x.saturating_add(text_offset), s),
        scale_u32(text_y, s),
        scale_u32(card.width.saturating_sub(text_offset.saturating_add(10)), s),
        s,
        palette.text,
        title,
    );
}
