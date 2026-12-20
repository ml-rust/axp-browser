//! Overlay, profile switcher popover, and DevTools dock painters for browser chrome.

use crate::chrome::{ChromeLayout, PixelRect};
use crate::chrome_font::{GLYPH_H, draw_text_rgba};
use crate::chrome_paint::{ChromePalette, blend_rect, fill_rect, stroke_rect_border};
use crate::devtools::{DevToolsState, DevToolsTab};
use crate::model::{ProfileMeta, ShellState};
use crate::tokens::MAX_VISIBLE_PROFILE_ROWS;

const PROFILE_SEARCH_H: u32 = 34;
const PROFILE_FOOTER_H: u32 = 26;

pub(crate) fn draw_profile_switcher_popover(
    buf: &mut [u8],
    cw: u32,
    ch: u32,
    state: &ShellState,
    layout: &ChromeLayout,
    palette: &ChromePalette,
    accent: [u8; 4],
) {
    let Some(popover) = layout.profile_switcher_popover else {
        return;
    };
    fill_rect(buf, cw, ch, popover, palette.omnibox_bg);
    stroke_rect_border(buf, cw, ch, popover, palette.divider);

    draw_profile_search_box(buf, cw, ch, state, popover, palette);

    let filtered = state.filtered_profiles();
    let total = filtered.len();
    for (profile_id, rect) in &layout.profile_switcher_rows {
        let Some(meta) = filtered.iter().find(|m| m.id == *profile_id) else {
            continue;
        };
        let is_active = state.active_profile_id == meta.id;
        draw_profile_switcher_row(buf, cw, ch, *rect, meta, is_active, palette, accent);
    }

    if total > MAX_VISIBLE_PROFILE_ROWS && !layout.profile_switcher_rows.is_empty() {
        let max_offset = total.saturating_sub(MAX_VISIBLE_PROFILE_ROWS);
        let start = state.profile_switcher.scroll_offset.min(max_offset);
        let end = start.saturating_add(layout.profile_switcher_rows.len());
        let footer = PixelRect {
            x: popover.x.saturating_add(4),
            y: popover
                .y
                .saturating_add(popover.height)
                .saturating_sub(PROFILE_FOOTER_H),
            width: popover.width.saturating_sub(8),
            height: PROFILE_FOOTER_H.min(popover.height),
        };
        let label = format!("showing {}-{} of {}", start + 1, end, total);
        let fy = footer
            .y
            .saturating_add(footer.height.saturating_sub(GLYPH_H) / 2);
        draw_text_rgba(
            buf,
            cw,
            ch,
            footer.x.saturating_add(8),
            fy,
            footer.width.saturating_sub(16),
            1,
            palette.text_muted,
            &label,
        );
    }
}

fn draw_profile_search_box(
    buf: &mut [u8],
    cw: u32,
    ch: u32,
    state: &ShellState,
    popover: PixelRect,
    palette: &ChromePalette,
) {
    let search = PixelRect {
        x: popover.x.saturating_add(4),
        y: popover.y.saturating_add(4),
        width: popover.width.saturating_sub(8),
        height: PROFILE_SEARCH_H.saturating_sub(6).min(popover.height),
    };
    fill_rect(buf, cw, ch, search, palette.input_bg);
    stroke_rect_border(buf, cw, ch, search, palette.input_border);
    let search_text = if state.profile_switcher.query.is_empty() {
        "SEARCH PROFILES..."
    } else {
        state.profile_switcher.query.as_str()
    };
    let search_color = if state.profile_switcher.query.is_empty() {
        palette.text_muted
    } else {
        palette.text
    };
    let sy = search
        .y
        .saturating_add(search.height.saturating_sub(GLYPH_H) / 2);
    draw_text_rgba(
        buf,
        cw,
        ch,
        search.x.saturating_add(8),
        sy,
        search.width.saturating_sub(16),
        1,
        search_color,
        search_text,
    );
}

#[allow(clippy::too_many_arguments)]
fn draw_profile_switcher_row(
    buf: &mut [u8],
    cw: u32,
    ch: u32,
    rect: PixelRect,
    meta: &ProfileMeta,
    is_active: bool,
    palette: &ChromePalette,
    accent: [u8; 4],
) {
    if is_active {
        fill_rect(buf, cw, ch, rect, palette.hover_bg);
        let stripe = PixelRect {
            x: rect.x,
            y: rect.y,
            width: 3.min(rect.width),
            height: rect.height,
        };
        fill_rect(buf, cw, ch, stripe, accent);
    }
    let row_accent = [
        meta.accent_rgb[0],
        meta.accent_rgb[1],
        meta.accent_rgb[2],
        255,
    ];
    let row_tint = [meta.tint_rgb[0], meta.tint_rgb[1], meta.tint_rgb[2], 255];
    let bsize = 22u32.min(rect.height.saturating_sub(8));
    let badge = PixelRect {
        x: rect.x.saturating_add(10),
        y: rect.y.saturating_add(rect.height.saturating_sub(bsize) / 2),
        width: bsize,
        height: bsize,
    };
    fill_rect(buf, cw, ch, badge, row_tint);
    stroke_rect_border(buf, cw, ch, badge, row_accent);
    let by = badge
        .y
        .saturating_add(badge.height.saturating_sub(GLYPH_H) / 2);
    draw_text_rgba(
        buf,
        cw,
        ch,
        badge.x.saturating_add(3),
        by,
        badge.width.saturating_sub(4),
        1,
        [20, 44, 50, 255],
        &meta.initials,
    );
    let ty = rect
        .y
        .saturating_add(rect.height.saturating_sub(GLYPH_H) / 2);
    let nx = badge.x.saturating_add(badge.width).saturating_add(8);
    draw_text_rgba(
        buf,
        cw,
        ch,
        nx,
        ty,
        rect.x
            .saturating_add(rect.width)
            .saturating_sub(nx)
            .saturating_sub(8),
        1,
        palette.text,
        &meta.display_name,
    );
}

pub(crate) fn draw_overlays(
    buf: &mut [u8],
    cw: u32,
    ch: u32,
    state: &ShellState,
    layout: &ChromeLayout,
    palette: &ChromePalette,
    accent: [u8; 4],
) {
    let c = layout.content;
    if c.width == 0 || c.height == 0 {
        return;
    }
    if state.find_bar.open {
        let w = 260u32.min(c.width);
        let h = 34u32.min(c.height);
        let card = PixelRect {
            x: c.x
                .saturating_add(c.width)
                .saturating_sub(w)
                .saturating_sub(12.min(c.width.saturating_sub(w))),
            y: c.y.saturating_add(8.min(c.height.saturating_sub(h))),
            width: w,
            height: h,
        };
        let label = format!(
            "FIND: {} ({}/{})",
            state.find_bar.query, state.find_bar.active_match, state.find_bar.match_count
        );
        draw_overlay_card(buf, cw, ch, card, &label, palette, palette.overlay_border);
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
        );
    }
    if state.command_palette.open {
        let w = 440u32.min(c.width.saturating_sub(16).max(1));
        let h = 180u32.min(c.height.saturating_sub(16).max(1));
        let card = PixelRect {
            x: c.x.saturating_add((c.width.saturating_sub(w)) / 2),
            y: c.y.saturating_add(24.min(c.height.saturating_sub(h))),
            width: w,
            height: h,
        };
        let label = format!("> {}", state.command_palette.query);
        draw_overlay_card(buf, cw, ch, card, &label, palette, accent);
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
        draw_overlay_card(buf, cw, ch, card, &label, palette, accent);
    }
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
) {
    if dock.width == 0 || dock.height == 0 {
        return;
    }
    fill_rect(buf, cw, ch, dock, palette.omnibox_bg);
    let top_sep = PixelRect {
        x: dock.x,
        y: dock.y,
        width: dock.width,
        height: 1,
    };
    fill_rect(buf, cw, ch, top_sep, palette.divider);

    let tab_bar_h = 30u32.min(dock.height);
    let tab_sep = PixelRect {
        x: dock.x,
        y: dock.y.saturating_add(tab_bar_h.saturating_sub(1)),
        width: dock.width,
        height: 1,
    };
    fill_rect(buf, cw, ch, tab_sep, palette.divider);

    let ty = dock.y.saturating_add(tab_bar_h.saturating_sub(GLYPH_H) / 2);
    for (tab, rect) in tab_rects {
        let is_active = *tab == devtools.active_tab;
        let color = if is_active {
            palette.text
        } else {
            palette.text_muted
        };
        draw_text_rgba(
            buf,
            cw,
            ch,
            rect.x.saturating_add(6),
            ty,
            rect.width.saturating_sub(8),
            1,
            color,
            tab.label(),
        );
        if is_active {
            let underline = PixelRect {
                x: rect.x,
                y: dock.y.saturating_add(tab_bar_h.saturating_sub(3)),
                width: rect.width,
                height: 3.min(tab_bar_h),
            };
            fill_rect(buf, cw, ch, underline, accent);
        }
    }

    draw_devtools_rows(buf, cw, ch, dock, tab_bar_h, devtools, palette);
}

fn draw_devtools_rows(
    buf: &mut [u8],
    cw: u32,
    ch: u32,
    dock: PixelRect,
    tab_bar_h: u32,
    devtools: &DevToolsState,
    palette: &ChromePalette,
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
        draw_text_rgba(buf, cw, ch, text_x, ry, text_w, 1, palette.text, line);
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
    draw_text_rgba(
        buf,
        cw,
        ch,
        text_x,
        fy,
        text_w,
        1,
        palette.text_muted,
        &footer_label,
    );
}

fn draw_overlay_card(
    buf: &mut [u8],
    cw: u32,
    ch: u32,
    card: PixelRect,
    title: &str,
    palette: &ChromePalette,
    border_color: [u8; 4],
) {
    if card.width == 0 || card.height == 0 {
        return;
    }
    blend_rect(buf, cw, ch, card, palette.overlay_bg);
    stroke_rect_border(buf, cw, ch, card, border_color);
    let max_w = card.width.saturating_sub(20);
    draw_text_rgba(
        buf,
        cw,
        ch,
        card.x.saturating_add(10),
        card.y
            .saturating_add(10.min(card.height.saturating_sub(GLYPH_H))),
        max_w,
        1,
        palette.text,
        title,
    );
}
