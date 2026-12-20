//! Overlay, profile switcher popover, and DevTools dock painters for browser chrome.

use crate::chrome::{ChromeHitTarget, ChromeLayout, PixelRect};
use crate::chrome_font::{GLYPH_H, draw_text_rgba};
use crate::chrome_icons::{ChromeIcon, draw_browsr_logo, draw_icon};
use crate::chrome_paint::ChromePalette;
use crate::chrome_vector::{VectorPainter, fill_rect};
use crate::devtools::{DevToolsState, DevToolsTab};
use crate::interaction::UiInteractionState;
use crate::model::{ProfileMeta, ShellState, SidebarMode};
use crate::tokens::{
    BANNER_RADIUS_PX, MAX_VISIBLE_PROFILE_ROWS, POPOVER_RADIUS_PX, PROFILE_CARD_RADIUS_PX,
};

const PROFILE_SEARCH_H: u32 = 34;
const PROFILE_FOOTER_H: u32 = 26;
const SEARCH_INPUT_RADIUS: f64 = 10.0;
const FIND_BAR_RADIUS: f64 = 12.0;

/// Shared rendering context for chrome overlay and popover painters.
pub(crate) struct OverlayPaintCtx<'a> {
    pub(crate) state: &'a ShellState,
    pub(crate) layout: &'a ChromeLayout,
    pub(crate) palette: &'a ChromePalette,
    pub(crate) accent: [u8; 4],
    pub(crate) interaction: &'a UiInteractionState,
}

pub(crate) fn draw_profile_switcher_popover(
    buf: &mut [u8],
    cw: u32,
    ch: u32,
    ctx: &OverlayPaintCtx<'_>,
) {
    let state = ctx.state;
    let layout = ctx.layout;
    let palette = ctx.palette;
    let accent = ctx.accent;
    let interaction = ctx.interaction;
    let Some(popover) = layout.profile_switcher_popover else {
        return;
    };
    let filtered = state.filtered_profiles();
    let total = filtered.len();
    let popover_alpha = ctx.interaction.popover_alpha.clamp(0.0, 1.0);

    let mut painter = VectorPainter::new(cw, ch);
    painter.draw_backdrop_veil(cw, ch, popover_alpha);
    painter.draw_shadow_stack(popover, f64::from(POPOVER_RADIUS_PX), popover_alpha);
    painter.fill_rounded_rect(popover, f64::from(POPOVER_RADIUS_PX), palette.omnibox_bg);
    painter.stroke_rounded_rect(popover, f64::from(POPOVER_RADIUS_PX), 1.0, palette.divider);

    let search = profile_search_rect(popover);
    painter.fill_rounded_rect(search, SEARCH_INPUT_RADIUS, palette.input_bg);
    painter.stroke_rounded_rect(search, SEARCH_INPUT_RADIUS, 1.0, palette.input_border);
    draw_icon(
        &mut painter,
        ChromeIcon::Search,
        f64::from(search.x.saturating_add(14)),
        f64::from(search.y) + f64::from(search.height) * 0.5,
        13.0,
        1.5,
        palette.text_muted,
    );

    for (profile_id, rect) in &layout.profile_switcher_rows {
        let Some(meta) = filtered.iter().find(|m| m.id == *profile_id) else {
            continue;
        };
        let is_active = state.active_profile_id == meta.id;
        let is_hovered =
            interaction.is_hovered(&ChromeHitTarget::ProfileSwitcherItem(profile_id.clone()));
        paint_profile_row_vector(
            &mut painter,
            *rect,
            meta,
            is_active,
            is_hovered,
            palette,
            accent,
        );
    }
    painter.render_into_rgba(buf, cw, ch);

    draw_profile_search_text(buf, cw, ch, state, search, palette);
    for (profile_id, rect) in &layout.profile_switcher_rows {
        let Some(meta) = filtered.iter().find(|m| m.id == *profile_id) else {
            continue;
        };
        draw_profile_row_text(buf, cw, ch, *rect, meta, palette);
    }
    draw_profile_footer(buf, cw, ch, state, popover, layout, total, palette);
}

fn profile_search_rect(popover: PixelRect) -> PixelRect {
    PixelRect {
        x: popover.x.saturating_add(8),
        y: popover.y.saturating_add(8),
        width: popover.width.saturating_sub(16),
        height: PROFILE_SEARCH_H.saturating_sub(8).min(popover.height),
    }
}

fn paint_profile_row_vector(
    painter: &mut VectorPainter,
    rect: PixelRect,
    meta: &ProfileMeta,
    is_active: bool,
    is_hovered: bool,
    palette: &ChromePalette,
    accent: [u8; 4],
) {
    let row_r = f64::from(PROFILE_CARD_RADIUS_PX) - 4.0;
    if is_active || is_hovered {
        let inset = PixelRect {
            x: rect.x.saturating_add(4),
            y: rect.y.saturating_add(2),
            width: rect.width.saturating_sub(8),
            height: rect.height.saturating_sub(4),
        };
        painter.fill_rounded_rect(inset, row_r, palette.hover_bg);
    }
    if is_active {
        let pill = PixelRect {
            x: rect.x.saturating_add(6),
            y: rect.y.saturating_add(7),
            width: 3.min(rect.width),
            height: rect.height.saturating_sub(14),
        };
        painter.fill_rounded_rect(pill, 1.5, accent);
    }
    let badge = profile_badge_rect(rect);
    let cx = f64::from(badge.x) + f64::from(badge.width) * 0.5;
    let cy = f64::from(badge.y) + f64::from(badge.height) * 0.5;
    let r = (f64::from(badge.width.min(badge.height)) * 0.5).max(1.0);
    let row_accent = [
        meta.accent_rgb[0],
        meta.accent_rgb[1],
        meta.accent_rgb[2],
        255,
    ];
    let row_tint = [meta.tint_rgb[0], meta.tint_rgb[1], meta.tint_rgb[2], 255];
    painter.fill_circle(cx, cy, r, row_tint);
    painter.stroke_circle(cx, cy, r, 1.25, row_accent);

    if is_active {
        draw_icon(
            painter,
            ChromeIcon::Check,
            f64::from(rect.x.saturating_add(rect.width).saturating_sub(18)),
            f64::from(rect.y) + f64::from(rect.height) * 0.5,
            13.0,
            1.75,
            accent,
        );
    }
}

fn profile_badge_rect(rect: PixelRect) -> PixelRect {
    let bsize = 22u32.min(rect.height.saturating_sub(8));
    PixelRect {
        x: rect.x.saturating_add(12),
        y: rect.y.saturating_add(rect.height.saturating_sub(bsize) / 2),
        width: bsize,
        height: bsize,
    }
}

fn draw_profile_search_text(
    buf: &mut [u8],
    cw: u32,
    ch: u32,
    state: &ShellState,
    search: PixelRect,
    palette: &ChromePalette,
) {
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
        search.x.saturating_add(26),
        sy,
        search.width.saturating_sub(34),
        1,
        search_color,
        search_text,
    );
}

fn draw_profile_row_text(
    buf: &mut [u8],
    cw: u32,
    ch: u32,
    rect: PixelRect,
    meta: &ProfileMeta,
    palette: &ChromePalette,
) {
    let badge = profile_badge_rect(rect);
    let by = badge
        .y
        .saturating_add(badge.height.saturating_sub(GLYPH_H) / 2);
    draw_text_rgba(
        buf,
        cw,
        ch,
        badge.x.saturating_add(4),
        by,
        badge.width.saturating_sub(6),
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
            .saturating_sub(28),
        1,
        palette.text,
        &meta.display_name,
    );
}

#[allow(clippy::too_many_arguments)]
fn draw_profile_footer(
    buf: &mut [u8],
    cw: u32,
    ch: u32,
    state: &ShellState,
    popover: PixelRect,
    layout: &ChromeLayout,
    total: usize,
    palette: &ChromePalette,
) {
    if total <= MAX_VISIBLE_PROFILE_ROWS || layout.profile_switcher_rows.is_empty() {
        return;
    }
    let max_offset = total.saturating_sub(MAX_VISIBLE_PROFILE_ROWS);
    let start = state.profile_switcher.scroll_offset.min(max_offset);
    let end = start.saturating_add(layout.profile_switcher_rows.len());
    let footer = PixelRect {
        x: popover.x.saturating_add(8),
        y: popover
            .y
            .saturating_add(popover.height)
            .saturating_sub(PROFILE_FOOTER_H),
        width: popover.width.saturating_sub(16),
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
        footer.x.saturating_add(6),
        fy,
        footer.width.saturating_sub(12),
        1,
        palette.text_muted,
        &label,
    );
}

pub(crate) fn draw_overlays(buf: &mut [u8], cw: u32, ch: u32, ctx: &OverlayPaintCtx<'_>) {
    let state = ctx.state;
    let layout = ctx.layout;
    let palette = ctx.palette;
    let accent = ctx.accent;
    let interaction = ctx.interaction;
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
        draw_rounded_overlay_card(
            buf,
            cw,
            ch,
            card,
            FIND_BAR_RADIUS,
            Some(ChromeIcon::Search),
            &label,
            palette,
            palette.overlay_border,
            false,
            1.0,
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
        );
    }
    if state.command_palette.open {
        draw_command_palette(buf, cw, ch, c, state, palette, accent);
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
        );
    }
}

fn draw_command_palette(
    buf: &mut [u8],
    cw: u32,
    ch: u32,
    content: PixelRect,
    state: &ShellState,
    palette: &ChromePalette,
    accent: [u8; 4],
) {
    let w = 440u32.min(content.width.saturating_sub(16).max(1));
    let h = 180u32.min(content.height.saturating_sub(16).max(1));
    let card = PixelRect {
        x: content
            .x
            .saturating_add((content.width.saturating_sub(w)) / 2),
        y: content
            .y
            .saturating_add(24.min(content.height.saturating_sub(h))),
        width: w,
        height: h,
    };
    let search = PixelRect {
        x: card.x.saturating_add(12),
        y: card.y.saturating_add(12),
        width: card.width.saturating_sub(24),
        height: 36u32.min(card.height.saturating_sub(24)),
    };
    let mut painter = VectorPainter::new(cw, ch);
    painter.draw_shadow_stack(card, f64::from(POPOVER_RADIUS_PX), 1.0);
    painter.fill_rounded_rect(card, f64::from(POPOVER_RADIUS_PX), palette.overlay_bg);
    painter.stroke_rounded_rect(card, f64::from(POPOVER_RADIUS_PX), 1.25, accent);
    painter.fill_rounded_rect(search, SEARCH_INPUT_RADIUS, palette.input_bg);
    painter.stroke_rounded_rect(search, SEARCH_INPUT_RADIUS, 1.0, palette.input_border);
    draw_icon(
        &mut painter,
        ChromeIcon::Search,
        f64::from(search.x.saturating_add(16)),
        f64::from(search.y) + f64::from(search.height) * 0.5,
        14.0,
        1.6,
        palette.text_muted,
    );
    painter.render_into_rgba(buf, cw, ch);

    let label = if state.command_palette.query.is_empty() {
        "Search commands or tabs...".to_owned()
    } else {
        state.command_palette.query.clone()
    };
    let color = if state.command_palette.query.is_empty() {
        palette.text_muted
    } else {
        palette.text
    };
    let ty = search
        .y
        .saturating_add(search.height.saturating_sub(GLYPH_H) / 2);
    draw_text_rgba(
        buf,
        cw,
        ch,
        search.x.saturating_add(30),
        ty,
        search.width.saturating_sub(40),
        1,
        color,
        &label,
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
) {
    if dock.width == 0 || dock.height == 0 {
        return;
    }
    fill_rect(buf, cw, ch, dock, palette.omnibox_bg);
    fill_rect(
        buf,
        cw,
        ch,
        PixelRect {
            x: dock.x,
            y: dock.y,
            width: dock.width,
            height: 1,
        },
        palette.divider,
    );
    let tab_bar_h = 30u32.min(dock.height);
    fill_rect(
        buf,
        cw,
        ch,
        PixelRect {
            x: dock.x,
            y: dock.y.saturating_add(tab_bar_h.saturating_sub(1)),
            width: dock.width,
            height: 1,
        },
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
            fill_rect(
                buf,
                cw,
                ch,
                PixelRect {
                    x: rect.x,
                    y: dock.y.saturating_add(tab_bar_h.saturating_sub(3)),
                    width: rect.width,
                    height: 3.min(tab_bar_h),
                },
                accent,
            );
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
) {
    if card.width == 0 || card.height == 0 {
        return;
    }
    let mut painter = VectorPainter::new(cw, ch);
    if with_veil {
        painter.draw_backdrop_veil(cw, ch, veil_alpha);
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
    draw_text_rgba(
        buf,
        cw,
        ch,
        card.x.saturating_add(text_offset),
        text_y,
        card.width.saturating_sub(text_offset.saturating_add(10)),
        1,
        palette.text,
        title,
    );
}

pub(crate) fn paint_brand_header_vector(
    painter: &mut VectorPainter,
    state: &ShellState,
    layout: &ChromeLayout,
    palette: &ChromePalette,
    interaction: &UiInteractionState,
) {
    if state.sidebar_mode == SidebarMode::VerticalExpanded
        && let Some(sb) = layout.sidebar
        && sb.width >= 96
        && sb.height >= 40
    {
        draw_browsr_logo(
            painter,
            f64::from(sb.x.saturating_add(22)),
            f64::from(sb.y.saturating_add(22)),
            24.0,
        );
    }
    paint_icon_button_vector(
        painter,
        layout.new_tab_button,
        ChromeHitTarget::NewTabButton,
        ChromeIcon::NewTab,
        palette,
        interaction,
    );
}

pub(crate) fn draw_brand_header_label(
    buf: &mut [u8],
    cw: u32,
    ch: u32,
    state: &ShellState,
    layout: &ChromeLayout,
    palette: &ChromePalette,
) {
    if state.sidebar_mode == SidebarMode::VerticalExpanded
        && let Some(sb) = layout.sidebar
        && sb.width >= 120
        && sb.height >= 40
    {
        draw_text_rgba(
            buf,
            cw,
            ch,
            sb.x.saturating_add(40),
            sb.y.saturating_add(16),
            sb.width.saturating_sub(82),
            2,
            palette.text,
            "Browsr",
        );
    }
}

pub(crate) fn paint_icon_button_vector(
    painter: &mut VectorPainter,
    rect: PixelRect,
    target: ChromeHitTarget,
    icon: ChromeIcon,
    palette: &ChromePalette,
    interaction: &UiInteractionState,
) {
    if rect.width == 0 || rect.height == 0 {
        return;
    }
    let bg = if interaction.is_pressed(&target) {
        palette.press_bg
    } else if interaction.is_hovered(&target) {
        palette.hover_bg
    } else {
        palette.input_bg
    };
    painter.fill_rounded_rect(rect, 8.0, bg);
    painter.stroke_rounded_rect(rect, 8.0, 1.0, palette.divider);
    draw_icon(
        painter,
        icon,
        f64::from(rect.x) + f64::from(rect.width) * 0.5,
        f64::from(rect.y) + f64::from(rect.height) * 0.5,
        13.0,
        1.5,
        palette.text_muted,
    );
}

pub(crate) fn paint_takeover_pill_vector(
    painter: &mut VectorPainter,
    banner: PixelRect,
    palette: &ChromePalette,
) {
    if banner.width < 120 || banner.height < 16 {
        return;
    }
    let pill = takeover_pill_rect(banner);
    painter.fill_rounded_rect(pill, f64::from(BANNER_RADIUS_PX), palette.banner_pill_bg);
}

pub(crate) fn draw_takeover_labels(
    buf: &mut [u8],
    cw: u32,
    ch: u32,
    banner: PixelRect,
    palette: &ChromePalette,
) {
    let text_y = banner
        .y
        .saturating_add(banner.height.saturating_sub(GLYPH_H) / 2);
    let max_w = if banner.width >= 120 {
        banner.width.saturating_sub(116)
    } else {
        banner.width.saturating_sub(24)
    };
    draw_text_rgba(
        buf,
        cw,
        ch,
        banner.x.saturating_add(12),
        text_y,
        max_w,
        1,
        palette.banner_text,
        "AGENT ACTIVE",
    );
    if banner.width >= 120 && banner.height >= 16 {
        let pill = takeover_pill_rect(banner);
        let py = pill
            .y
            .saturating_add(pill.height.saturating_sub(GLYPH_H) / 2);
        draw_text_rgba(
            buf,
            cw,
            ch,
            pill.x.saturating_add(12),
            py,
            pill.width.saturating_sub(20),
            1,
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
