//! Profile switcher popover painter extracted from `chrome_overlays`.

use crate::chrome::{ChromeHitTarget, ChromeLayout, PixelRect};
use crate::chrome_font::{GLYPH_H, draw_text_rgba_scaled};
use crate::chrome_icons::{ChromeIcon, draw_icon};
use crate::chrome_overlays::{OverlayPaintCtx, SEARCH_INPUT_RADIUS};
use crate::chrome_paint::ChromePalette;
use crate::chrome_vector::{VectorPainter, clamp_scale_factor, scale_u32};
use crate::model::{ProfileMeta, ShellState};
use crate::tokens::{MAX_VISIBLE_PROFILE_ROWS, POPOVER_RADIUS_PX, PROFILE_CARD_RADIUS_PX};

const PROFILE_SEARCH_H: u32 = 34;
const PROFILE_FOOTER_H: u32 = 26;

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
    let s = clamp_scale_factor(ctx.scale);

    let mut painter = VectorPainter::new(cw, ch);
    painter.set_scale(s);
    painter.draw_backdrop_veil(layout.window_w, layout.window_h, popover_alpha);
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

    draw_profile_search_text(buf, cw, ch, state, search, palette, s);
    for (profile_id, rect) in &layout.profile_switcher_rows {
        let Some(meta) = filtered.iter().find(|m| m.id == *profile_id) else {
            continue;
        };
        draw_profile_row_text(buf, cw, ch, *rect, meta, palette, s);
    }
    draw_profile_footer(buf, cw, ch, state, popover, layout, total, palette, s);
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
    s: f32,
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
    draw_text_rgba_scaled(
        buf,
        cw,
        ch,
        scale_u32(search.x.saturating_add(26), s),
        scale_u32(sy, s),
        scale_u32(search.width.saturating_sub(34), s),
        s,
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
    s: f32,
) {
    let badge = profile_badge_rect(rect);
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
        &meta.initials,
    );
    let ty = rect
        .y
        .saturating_add(rect.height.saturating_sub(GLYPH_H) / 2);
    let nx = badge.x.saturating_add(badge.width).saturating_add(8);
    let max_w = rect
        .x
        .saturating_add(rect.width)
        .saturating_sub(nx)
        .saturating_sub(28);
    draw_text_rgba_scaled(
        buf,
        cw,
        ch,
        scale_u32(nx, s),
        scale_u32(ty, s),
        scale_u32(max_w, s),
        s,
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
    s: f32,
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
    draw_text_rgba_scaled(
        buf,
        cw,
        ch,
        scale_u32(footer.x.saturating_add(6), s),
        scale_u32(fy, s),
        scale_u32(footer.width.saturating_sub(12), s),
        s,
        palette.text_muted,
        &label,
    );
}
