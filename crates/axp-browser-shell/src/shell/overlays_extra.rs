//! Profile switcher popover painter extracted from `chrome_overlays`.

use crate::model::{ProfileMeta, ShellState};
use crate::omnibox::{
    DEFAULT_SEARCH_ENGINES, OmniSuggestion, OmniSuggestionKind, build_omni_suggestions,
};
use crate::shell::font_bitmap::{GLYPH_H, draw_text_rgba_scaled};
use crate::shell::font_vector::{
    UiFont, draw_text_styled, measure_text_styled, vertical_center_text_y,
};
use crate::shell::icons::{UiIcon, draw_icon};
use crate::shell::layout::{PixelRect, ShellHitTarget, ShellLayout};
use crate::shell::overlays::{OverlayPaintCtx, SEARCH_INPUT_RADIUS};
use crate::shell::paint::ShellPalette;
use crate::shell::vector::{VectorPainter, clamp_scale_factor, scale_u32};
use crate::tokens::{MAX_VISIBLE_PROFILE_ROWS, POPOVER_RADIUS_PX, PROFILE_CARD_RADIUS_PX};

const PROFILE_SEARCH_H: u32 = 34;
const PROFILE_FOOTER_H: u32 = 26;

fn collect_omnibox_suggestions(state: &ShellState) -> Vec<OmniSuggestion> {
    let open_tabs: Vec<_> = state
        .active_workspace()
        .map(|ws| {
            ws.tabs
                .iter()
                .map(|t| (t.tab_id, t.title.clone(), t.url.clone()))
                .collect()
        })
        .unwrap_or_default();
    let bookmarks: Vec<_> = state
        .bookmarks
        .iter()
        .map(|b| (b.title.clone(), b.url.clone()))
        .collect();
    let history: Vec<_> = state
        .history
        .iter()
        .map(|h| (h.title.clone(), h.url.clone()))
        .collect();
    let engine_idx = match state.settings.search_engine {
        axp_browser_proto::SearchEngine::Google => 1,
        axp_browser_proto::SearchEngine::Brave => 2,
        _ => 0,
    };
    build_omni_suggestions(
        &state.omnibox.text,
        &open_tabs,
        &bookmarks,
        &history,
        &DEFAULT_SEARCH_ENGINES[engine_idx],
    )
}

pub(crate) fn draw_omnibox_dropdown(
    buf: &mut [u8],
    cw: u32,
    ch: u32,
    ctx: &OverlayPaintCtx<'_>,
    s: f32,
) {
    let suggestions = collect_omnibox_suggestions(ctx.state);
    if suggestions.is_empty() {
        return;
    }
    let anchor = if ctx.omnibox_rect.is_non_empty() {
        ctx.omnibox_rect
    } else {
        ctx.layout.omnibox
    };
    if !anchor.is_non_empty() {
        return;
    }
    let visible = &suggestions[..suggestions.len().min(6)];
    let (pad, row_h, radius) = (6u32, 38u32, 14.0f64);
    let card = PixelRect {
        x: anchor.x,
        y: anchor.y.saturating_add(anchor.height).saturating_add(6),
        width: anchor.width,
        height: pad
            .saturating_mul(2)
            .saturating_add((visible.len() as u32).saturating_mul(row_h)),
    };
    let mut painter = VectorPainter::new(cw, ch);
    painter.set_scale(s);
    painter.draw_shadow_stack(card, radius, 1.0);
    painter.fill_rounded_rect(card, radius, ctx.palette.panel);
    painter.stroke_rounded_rect(card, radius, 1.0, ctx.palette.divider);
    for (idx, item) in visible.iter().enumerate() {
        let ry = card
            .y
            .saturating_add(pad)
            .saturating_add((idx as u32) * row_h);
        let pill = PixelRect {
            x: card.x.saturating_add(pad),
            y: ry.saturating_add(1),
            width: card.width.saturating_sub(pad.saturating_mul(2)),
            height: row_h.saturating_sub(2),
        };
        if ctx.interaction.press_slot.popover_row == Some(idx) {
            painter.fill_rounded_rect(pill, 9.0, ctx.palette.press_bg);
        } else if idx == 0 {
            painter.fill_rounded_rect(pill, 9.0, ctx.palette.tint);
            painter.stroke_rounded_rect(pill, 9.0, 1.5, ctx.accent);
        } else if ctx.interaction.hover_slot.popover_row == Some(idx) {
            painter.fill_rounded_rect(pill, 9.0, ctx.palette.hover_bg);
        }
        let icon = match item.kind {
            OmniSuggestionKind::Bookmark => UiIcon::Star,
            OmniSuggestionKind::History => UiIcon::Clock,
            OmniSuggestionKind::SearchEngine => UiIcon::Search,
            OmniSuggestionKind::TypedUrl
            | OmniSuggestionKind::OpenTab
            | OmniSuggestionKind::Command => UiIcon::Globe,
        };
        let icon_color = if idx == 0 {
            ctx.accent
        } else {
            ctx.palette.text_muted
        };
        draw_icon(
            &mut painter,
            icon,
            f64::from(card.x.saturating_add(pad).saturating_add(18)),
            f64::from(ry) + f64::from(row_h) * 0.5,
            16.0,
            1.6,
            icon_color,
        );
    }
    painter.render_into_rgba(buf, cw, ch);
    draw_omnibox_dropdown_labels(
        buf,
        cw,
        ch,
        card,
        pad,
        row_h,
        visible,
        ctx.palette,
        ctx.accent,
        s,
    );
}

#[allow(clippy::too_many_arguments)]
fn draw_omnibox_dropdown_labels(
    buf: &mut [u8],
    cw: u32,
    ch: u32,
    card: PixelRect,
    pad: u32,
    row_h: u32,
    visible: &[OmniSuggestion],
    palette: &ShellPalette,
    accent: [u8; 4],
    s: f32,
) {
    let title_px = 13.0 * s;
    let url_px = 12.0 * s;
    let left_x = card.x.saturating_add(pad).saturating_add(36);
    let inner_right = card
        .x
        .saturating_add(card.width)
        .saturating_sub(pad.saturating_add(12));
    for (idx, item) in visible.iter().enumerate() {
        let ry = card
            .y
            .saturating_add(pad)
            .saturating_add((idx as u32) * row_h);
        let ry_phys = scale_u32(ry, s);
        let rh_phys = scale_u32(row_h, s);
        let display_url = item
            .target
            .strip_prefix("https://")
            .or_else(|| item.target.strip_prefix("http://"))
            .unwrap_or(&item.target);
        let avail_w = inner_right.saturating_sub(left_x);
        let url_w = if !display_url.is_empty() && display_url != item.label && avail_w > 220 {
            let max_url_phys = scale_u32(avail_w.saturating_mul(42) / 100, s);
            let measured =
                measure_text_styled(url_px, UiFont::Regular, display_url).min(max_url_phys);
            let ux = scale_u32(inner_right, s).saturating_sub(measured);
            let uy = vertical_center_text_y(ry_phys, rh_phys, url_px, UiFont::Regular);
            draw_text_styled(
                buf,
                cw,
                ch,
                ux,
                uy,
                measured,
                url_px,
                UiFont::Regular,
                palette.text_muted,
                display_url,
            );
            (measured as f32 / s).ceil() as u32 + 12
        } else {
            0
        };
        let title_w = avail_w.saturating_sub(url_w);
        let title_y = vertical_center_text_y(ry_phys, rh_phys, title_px, UiFont::Regular);
        let title_color = if idx == 0 { accent } else { palette.text };
        draw_text_styled(
            buf,
            cw,
            ch,
            scale_u32(left_x, s),
            title_y,
            scale_u32(title_w, s),
            title_px,
            UiFont::Regular,
            title_color,
            &item.label,
        );
    }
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
        UiIcon::Search,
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
        let row_target = ShellHitTarget::ProfileSwitcherItem(profile_id.clone());
        let is_hovered = interaction.is_hovered(&row_target);
        let is_pressed = interaction.is_pressed(&row_target);
        let is_focused = interaction.is_focused(&row_target);
        paint_profile_row_vector(
            &mut painter,
            *rect,
            meta,
            is_active,
            is_hovered,
            is_pressed,
            is_focused,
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

#[allow(clippy::too_many_arguments)]
fn paint_profile_row_vector(
    painter: &mut VectorPainter,
    rect: PixelRect,
    meta: &ProfileMeta,
    is_active: bool,
    is_hovered: bool,
    is_pressed: bool,
    is_focused: bool,
    palette: &ShellPalette,
    accent: [u8; 4],
) {
    let row_r = f64::from(PROFILE_CARD_RADIUS_PX) - 4.0;
    let inset = PixelRect {
        x: rect.x.saturating_add(4),
        y: rect.y.saturating_add(2),
        width: rect.width.saturating_sub(8),
        height: rect.height.saturating_sub(4),
    };
    if is_pressed {
        painter.fill_rounded_rect(inset, row_r, palette.press_bg);
    } else if is_active || is_hovered {
        painter.fill_rounded_rect(inset, row_r, palette.hover_bg);
    }
    if is_focused {
        painter.stroke_rounded_rect(inset, row_r, 2.0, accent);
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
            UiIcon::Check,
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
    palette: &ShellPalette,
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
    palette: &ShellPalette,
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
    layout: &ShellLayout,
    total: usize,
    palette: &ShellPalette,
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

fn popover_anchor_for_menu(active_id: &str, layout: &ShellLayout) -> (PixelRect, bool, bool) {
    let non_empty = |r: PixelRect| r.width > 0 && r.height > 0;
    let right_toolbar_btn = if non_empty(layout.omnibox) {
        PixelRect {
            x: layout.window_w.saturating_sub(42),
            y: layout.omnibox.y.saturating_add(8),
            width: 30,
            height: layout.omnibox.height.saturating_sub(16).max(20),
        }
    } else if non_empty(layout.settings_button) {
        layout.settings_button
    } else {
        layout.content
    };
    let sidebar_header = layout.sidebar.map(|sb| PixelRect {
        x: sb.x.saturating_add(8),
        y: sb.y.saturating_add(8),
        width: sb.width.saturating_sub(16).max(1),
        height: 32,
    });
    match active_id {
        "profile" | "profilekey" | "routing" => {
            let anchor = if non_empty(layout.profile_button) {
                layout.profile_button
            } else {
                right_toolbar_btn
            };
            (anchor, layout.sidebar.is_some(), false)
        }
        "space" => {
            let anchor = layout
                .sidebar
                .and_then(|sb| axp_browser_ui::sidebar_space_switcher_rect(sb, layout.window_w))
                .or(sidebar_header)
                .or_else(|| non_empty(layout.new_tab_button).then_some(layout.new_tab_button))
                .unwrap_or(right_toolbar_btn);
            (anchor, false, false)
        }
        "move" | "folder-menu" | "tab-menu" | "tab-hover" => {
            let anchor = sidebar_header
                .or_else(|| non_empty(layout.new_tab_button).then_some(layout.new_tab_button))
                .unwrap_or(right_toolbar_btn);
            (anchor, false, false)
        }
        "extensions-pop" => {
            let anchor = if non_empty(layout.layout_toggle_button) {
                layout.layout_toggle_button
            } else {
                right_toolbar_btn
            };
            (anchor, false, true)
        }
        "identity" | "permission" | "autofill" | "search-options" | "tooltip" => {
            let anchor = layout
                .home_button
                .filter(|&r| non_empty(r))
                .unwrap_or_else(|| PixelRect {
                    x: layout.omnibox.x.saturating_add(12),
                    y: layout.omnibox.y.saturating_add(8),
                    width: 28,
                    height: layout.omnibox.height.saturating_sub(16).max(20),
                });
            (anchor, false, false)
        }
        "menu" | "window-menu" | "submenu" | "page-menu" | "history-pop" | "downloads-pop"
        | "bookmark-menu" | "zoom" | "share" | "translate" | "agent-pop" => {
            (right_toolbar_btn, false, true)
        }
        _ => (right_toolbar_btn, false, true),
    }
}

pub(crate) fn paint_active_popover(
    buf: &mut [u8],
    phys_w: u32,
    phys_h: u32,
    ctx: &OverlayPaintCtx<'_>,
) {
    let layout = ctx.layout;
    if ctx.state.popovers.is_open()
        && let Some(active_id) = ctx.state.popovers.active_id()
        && let Some(spec) = crate::popovers::menu_spec_for_state(active_id, ctx.state)
    {
        let (anchor_rect, open_upward, align_right) = popover_anchor_for_menu(active_id, layout);
        let anchor = crate::popovers::PopoverAnchor {
            x: anchor_rect.x,
            y: anchor_rect.y,
            w: anchor_rect.width,
            h: anchor_rect.height,
        };
        let (pop_w, pop_h) = crate::popovers::measure_dynamic_menu(&spec);
        let rect = crate::popovers::position_popover_aligned(
            anchor,
            pop_w,
            pop_h,
            layout.window_w,
            layout.window_h,
            open_upward,
            align_right,
        );
        crate::popovers::paint_dynamic_popover_menu(
            buf,
            phys_w,
            phys_h,
            rect,
            ctx.scale,
            &spec,
            ctx.state.popovers.selected_idx(),
            ctx.palette,
        );
    }
}

pub(crate) fn paint_modal_and_toast(
    buf: &mut [u8],
    phys_w: u32,
    phys_h: u32,
    ctx: &OverlayPaintCtx<'_>,
) {
    let viewport = PixelRect {
        x: 0,
        y: 0,
        width: ctx.layout.window_w,
        height: ctx.layout.window_h,
    };
    if ctx.state.modal_dialog.is_open() {
        crate::dialogs::paint_modal_dialog(
            buf,
            phys_w,
            phys_h,
            viewport,
            ctx.scale,
            &ctx.state.modal_dialog,
            ctx.palette,
        );
    }
    if let Some(toast) = ctx.state.toasts.active() {
        crate::exceptions::paint_toast(
            buf,
            phys_w,
            phys_h,
            viewport,
            ctx.scale,
            toast,
            ctx.palette,
        );
    }
}
