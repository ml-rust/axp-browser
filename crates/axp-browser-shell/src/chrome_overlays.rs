//! Overlay and DevTools dock painters for browser chrome.

use crate::chrome::{ChromeLayout, PixelRect};
use crate::chrome_font::{GLYPH_H, draw_text_rgba_scaled};
use crate::chrome_icons::{ChromeIcon, draw_icon};
use crate::chrome_paint::ChromePalette;
use crate::chrome_vector::{
    VectorPainter, clamp_scale_factor, fill_rect, scale_f64, scale_rect, scale_u32,
};
use crate::devtools::{DevToolsState, DevToolsTab};
use crate::interaction::UiInteractionState;
use crate::model::ShellState;
use crate::tokens::{
    BANNER_RADIUS_PX, ICON_STROKE_PX, POPOVER_RADIUS_PX, RADIUS_CONTROL_PX, RADIUS_PANEL_PX,
};

pub(crate) const SEARCH_INPUT_RADIUS: f64 = 10.0;

/// Shared rendering context for chrome overlay and popover painters.
pub(crate) struct OverlayPaintCtx<'a> {
    pub(crate) state: &'a ShellState,
    pub(crate) layout: &'a ChromeLayout,
    pub(crate) palette: &'a ChromePalette,
    pub(crate) accent: [u8; 4],
    pub(crate) interaction: &'a UiInteractionState,
    pub(crate) scale: f32,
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
        crate::chrome_find_bar::draw_find_bar_and_highlights(
            buf, cw, ch, state, c, palette, accent, s,
        );
    }
    if let Some(dock) = layout.devtools_dock {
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
    if state.command_palette.open {
        draw_command_palette(buf, cw, ch, c, state, palette, accent, s);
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
    palette: &ChromePalette,
    accent: [u8; 4],
    s: f32,
) {
    let entries = state.command_palette.matching_entries(state);
    let visible_count = entries.len().min(6);
    let (header_h, row_h, footer_h) = (44u32, 37u32, 26u32);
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
    painter.fill_rounded_rect(card, panel_r, palette.overlay_bg);
    painter.stroke_rounded_rect(card, panel_r, 1.25, accent);
    draw_icon(
        &mut painter,
        ChromeIcon::Search,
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
    for idx in 0..visible_count {
        let ry = divider_y
            .saturating_add(4)
            .saturating_add((idx as u32) * row_h);
        if ry.saturating_add(row_h) > card.y.saturating_add(card.height).saturating_sub(footer_h) {
            break;
        }
        if idx == selected_idx {
            painter.fill_rounded_rect(
                PixelRect {
                    x: card.x.saturating_add(8),
                    y: ry,
                    width: card.width.saturating_sub(16),
                    height: row_h.saturating_sub(2),
                },
                row_r,
                palette.tint,
            );
        }
    }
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
    palette: &ChromePalette,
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
        draw_text_rgba_scaled(
            buf,
            cw,
            ch,
            scale_u32(card.x.saturating_add(18), s),
            scale_u32(text_y, s),
            scale_u32(card.width.saturating_sub(160), s),
            s,
            row_color,
            &entry.label,
        );
        if !entry.detail.is_empty() && card.width >= 260 {
            draw_text_rgba_scaled(
                buf,
                cw,
                ch,
                scale_u32(card.x.saturating_add(card.width).saturating_sub(136), s),
                scale_u32(text_y, s),
                scale_u32(118, s),
                s,
                palette.text_muted,
                &entry.detail,
            );
        }
    }
    let fy = bottom_limit.saturating_add(footer_h.saturating_sub(GLYPH_H) / 2);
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

#[allow(clippy::too_many_arguments)]
fn draw_devtools_dock(
    buf: &mut [u8],
    cw: u32,
    ch: u32,
    dock: PixelRect,
    tab_rects: &[(DevToolsTab, PixelRect)],
    devtools: &DevToolsState,
    palette: &ChromePalette,
    accent: [u8; 4],
    s: f32,
) {
    if dock.width == 0 || dock.height == 0 {
        return;
    }
    fill_rect(buf, cw, ch, scale_rect(dock, s), palette.omnibox_bg);
    fill_rect(
        buf,
        cw,
        ch,
        scale_rect(
            PixelRect {
                x: dock.x,
                y: dock.y,
                width: dock.width,
                height: 1,
            },
            s,
        ),
        palette.divider,
    );
    let tab_bar_h = 30u32.min(dock.height);
    fill_rect(
        buf,
        cw,
        ch,
        scale_rect(
            PixelRect {
                x: dock.x,
                y: dock.y.saturating_add(tab_bar_h.saturating_sub(1)),
                width: dock.width,
                height: 1,
            },
            s,
        ),
        palette.divider,
    );

    let ty = dock.y.saturating_add(tab_bar_h.saturating_sub(GLYPH_H) / 2);
    for (tab, rect) in tab_rects {
        let is_active = *tab == devtools.active_tab;
        let color = if is_active {
            palette.text
        } else {
            palette.text_muted
        };
        draw_text_rgba_scaled(
            buf,
            cw,
            ch,
            scale_u32(rect.x.saturating_add(6), s),
            scale_u32(ty, s),
            scale_u32(rect.width.saturating_sub(8), s),
            s,
            color,
            tab.label(),
        );
        if is_active {
            fill_rect(
                buf,
                cw,
                ch,
                scale_rect(
                    PixelRect {
                        x: rect.x,
                        y: dock.y.saturating_add(tab_bar_h.saturating_sub(3)),
                        width: rect.width,
                        height: 3.min(tab_bar_h),
                    },
                    s,
                ),
                accent,
            );
        }
    }
    draw_devtools_rows(buf, cw, ch, dock, tab_bar_h, devtools, palette, s);
}

#[allow(clippy::too_many_arguments)]
fn draw_devtools_rows(
    buf: &mut [u8],
    cw: u32,
    ch: u32,
    dock: PixelRect,
    tab_bar_h: u32,
    devtools: &DevToolsState,
    palette: &ChromePalette,
    s: f32,
) {
    let body_y = dock.y.saturating_add(tab_bar_h).saturating_add(4);
    let footer_h = 22u32;
    let footer_y = dock.y.saturating_add(dock.height).saturating_sub(footer_h);
    if footer_y <= body_y {
        return;
    }
    let body_h = footer_y.saturating_sub(body_y);
    let row_h = 18u32;
    let max_visible = usize::try_from((body_h / row_h).max(1)).unwrap_or(1);
    let rows = devtools.visible_rows_for_active_tab();
    let total = rows.len();
    let start = devtools.scroll_offset.min(total.saturating_sub(1));
    let text_x = dock.x.saturating_add(10);
    let text_w = dock.width.saturating_sub(20);

    let mut shown = 0usize;
    for (idx, line) in rows.iter().skip(start).take(max_visible).enumerate() {
        let ry = body_y.saturating_add((idx as u32).saturating_mul(row_h));
        if ry.saturating_add(GLYPH_H) > footer_y {
            break;
        }
        draw_text_rgba_scaled(
            buf,
            cw,
            ch,
            scale_u32(text_x, s),
            scale_u32(ry, s),
            scale_u32(text_w, s),
            s,
            palette.text,
            line,
        );
        shown = shown.saturating_add(1);
    }

    let footer_label = if total == 0 {
        "showing 0-0 of 0".to_owned()
    } else {
        let first = start.saturating_add(1);
        let last = start.saturating_add(shown).min(total);
        format!("showing {first}-{last} of {total}")
    };
    let fy = footer_y.saturating_add(footer_h.saturating_sub(GLYPH_H) / 2);
    draw_text_rgba_scaled(
        buf,
        cw,
        ch,
        scale_u32(text_x, s),
        scale_u32(fy, s),
        scale_u32(text_w, s),
        s,
        palette.text_muted,
        &footer_label,
    );
}

#[allow(clippy::too_many_arguments)]
fn draw_rounded_overlay_card(
    buf: &mut [u8],
    cw: u32,
    ch: u32,
    card: PixelRect,
    radius: f64,
    icon: Option<ChromeIcon>,
    title: &str,
    palette: &ChromePalette,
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

pub(crate) fn paint_takeover_pill_vector(
    painter: &mut VectorPainter,
    banner: PixelRect,
    palette: &ChromePalette,
    s: f32,
) {
    if banner.width < 120 || banner.height < 16 {
        return;
    }
    let pill = scale_rect(takeover_pill_rect(banner), s);
    painter.fill_rounded_rect(
        pill,
        scale_f64(f64::from(BANNER_RADIUS_PX), s),
        palette.banner_pill_bg,
    );
}

pub(crate) fn draw_takeover_labels(
    buf: &mut [u8],
    cw: u32,
    ch: u32,
    banner: PixelRect,
    palette: &ChromePalette,
    s: f32,
) {
    let text_y = banner
        .y
        .saturating_add(banner.height.saturating_sub(GLYPH_H) / 2);
    let max_w = if banner.width >= 120 {
        banner.width.saturating_sub(116)
    } else {
        banner.width.saturating_sub(24)
    };
    draw_text_rgba_scaled(
        buf,
        cw,
        ch,
        scale_u32(banner.x.saturating_add(12), s),
        scale_u32(text_y, s),
        scale_u32(max_w, s),
        s,
        palette.banner_text,
        "AGENT ACTIVE",
    );
    if banner.width >= 120 && banner.height >= 16 {
        let pill = takeover_pill_rect(banner);
        let py = pill
            .y
            .saturating_add(pill.height.saturating_sub(GLYPH_H) / 2);
        draw_text_rgba_scaled(
            buf,
            cw,
            ch,
            scale_u32(pill.x.saturating_add(12), s),
            scale_u32(py, s),
            scale_u32(pill.width.saturating_sub(20), s),
            s,
            palette.text,
            "Take over",
        );
    }
}

fn takeover_pill_rect(banner: PixelRect) -> PixelRect {
    let pill_w = 88u32.min(banner.width.saturating_sub(16));
    let pill_h = banner.height.saturating_sub(6).max(12);
    PixelRect {
        x: banner
            .x
            .saturating_add(banner.width)
            .saturating_sub(pill_w.saturating_add(10)),
        y: banner
            .y
            .saturating_add(banner.height.saturating_sub(pill_h) / 2),
        width: pill_w,
        height: pill_h,
    }
}
