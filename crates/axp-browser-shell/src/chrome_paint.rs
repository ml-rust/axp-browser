//! RGBA8 browser chrome and pane compositor routines backed by `vello_cpu`.

use axp_browser_present::validate_canvas_budget;

use crate::ai_drawer::draw_ai_drawer;
use crate::chrome::{ChromeHitTarget, ChromeLayout, PixelRect, compute_chrome_layout};
use crate::chrome_font::{GLYPH_H, draw_text_rgba_scaled};
use crate::chrome_font_vector::measure_text_width;
use crate::chrome_icons::{ChromeIcon, draw_icon};
use crate::chrome_overlays::{OverlayPaintCtx, draw_overlays, paint_takeover_pill_vector};
use crate::chrome_overlays_extra::draw_profile_switcher_popover;
use crate::chrome_sidebar::{draw_sidebar_chrome_labels, paint_sidebar_chrome_vector};
use crate::chrome_toolbar::{draw_omnibox_labels, paint_omnibox_vector, paint_split_handle_vector};
use crate::chrome_vector::{
    VectorPainter, blit_web_pane, clamp_scale_factor, draw_split_dividers, fill_rect, lerp_rgba,
    scale_f64, scale_rect, scale_u32,
};
use crate::error::ShellError;
use crate::interaction::UiInteractionState;
use crate::internal_pages::{is_internal_url, render_internal_page};
use crate::model::{ShellState, SidebarMode, TabItem, ThemeMode};
use crate::tokens::{CANVAS_RADIUS_PX, ICON_STROKE_PX, RADIUS_CONTROL_PX, tokens_for_theme};

const SPLIT_DIVIDER_PX: u32 = 2;

#[derive(Debug, Clone, Copy)]
pub(crate) struct ChromePalette {
    pub(crate) bg: [u8; 4],
    pub(crate) sidebar_bg: [u8; 4],
    pub(crate) omnibox_bg: [u8; 4],
    pub(crate) input_bg: [u8; 4],
    pub(crate) input_border: [u8; 4],
    pub(crate) raised: [u8; 4],
    pub(crate) tint: [u8; 4],
    pub(crate) on_accent: [u8; 4],
    pub(crate) info: [u8; 4],
    pub(crate) tab_bg: [u8; 4],
    pub(crate) tab_active_bg: [u8; 4],
    pub(crate) hover_bg: [u8; 4],
    pub(crate) press_bg: [u8; 4],
    pub(crate) divider: [u8; 4],
    pub(crate) text: [u8; 4],
    pub(crate) text_muted: [u8; 4],
    pub(crate) tls_ok: [u8; 4],
    pub(crate) tls_warn: [u8; 4],
    pub(crate) banner_bg: [u8; 4],
    pub(crate) banner_text: [u8; 4],
    pub(crate) banner_pill_bg: [u8; 4],
    pub(crate) content_bg: [u8; 4],
    pub(crate) overlay_bg: [u8; 4],
    pub(crate) overlay_border: [u8; 4],
}

fn resolve_palette(theme: ThemeMode) -> ChromePalette {
    let t = tokens_for_theme(theme);
    let (tls_ok, tls_warn, banner_bg, banner_text, banner_pill_bg, press_bg) = match theme {
        ThemeMode::Light => (
            [22, 150, 78, 255],
            [188, 120, 24, 255],
            [236, 178, 56, 255],
            [30, 24, 12, 255],
            [255, 248, 228, 255],
            [0xcd, 0xda, 0xdd, 0xff],
        ),
        ThemeMode::Dark | ThemeMode::System => (
            [56, 198, 118, 255],
            [232, 164, 52, 255],
            [204, 134, 24, 255],
            [24, 18, 8, 255],
            [42, 30, 12, 255],
            [0x1f, 0x28, 0x30, 0xff],
        ),
    };
    ChromePalette {
        bg: t.shell,
        sidebar_bg: t.shell,
        omnibox_bg: t.panel,
        input_bg: t.canvas,
        input_border: t.separator,
        raised: t.raised,
        tint: t.tint,
        on_accent: t.on_accent,
        info: t.info,
        tab_bg: t.shell,
        tab_active_bg: t.panel,
        hover_bg: t.hover,
        press_bg,
        divider: t.separator,
        text: t.ink,
        text_muted: t.secondary,
        tls_ok,
        tls_warn,
        banner_bg,
        banner_text,
        banner_pill_bg,
        content_bg: t.canvas,
        overlay_bg: [t.panel[0], t.panel[1], t.panel[2], 244],
        overlay_border: t.separator,
    }
}

/// Render the full browser chrome and optional composited web pane into an RGBA8 buffer.
pub fn render_browser_frame(
    state: &ShellState,
    width: u32,
    height: u32,
    web_pane: Option<(u32, u32, &[u8])>,
) -> Result<(ChromeLayout, Vec<u8>), ShellError> {
    let interaction = UiInteractionState::settled_for(state);
    render_browser_frame_with_interaction(state, &interaction, width, height, web_pane)
}

/// Render browser chrome using live hover, press, and animation state at `1.0x` scale.
pub fn render_browser_frame_with_interaction(
    state: &ShellState,
    interaction: &UiInteractionState,
    width: u32,
    height: u32,
    web_pane: Option<(u32, u32, &[u8])>,
) -> Result<(ChromeLayout, Vec<u8>), ShellError> {
    render_browser_frame_scaled(state, interaction, width, height, 1.0, web_pane)
}

/// Render browser chrome and optional web pane into a physical `(phys_width, phys_height)` RGBA8
/// buffer while returning [`ChromeLayout`] in logical CSS pixels.
///
/// Invalid or non-positive `scale_factor` values default to `1.0`; finite positive values are
/// clamped to `0.5..=4.0`.
pub fn render_browser_frame_scaled(
    state: &ShellState,
    interaction: &UiInteractionState,
    phys_width: u32,
    phys_height: u32,
    scale_factor: f32,
    web_pane: Option<(u32, u32, &[u8])>,
) -> Result<(ChromeLayout, Vec<u8>), ShellError> {
    let s = clamp_scale_factor(scale_factor);
    let byte_len_u64 = validate_canvas_budget(phys_width, phys_height)
        .map_err(|err| ShellError::Present(err.to_string()))?;
    let byte_len = usize::try_from(byte_len_u64)
        .map_err(|_| ShellError::Present("canvas byte length overflow".to_owned()))?;

    let logical_w = (phys_width as f32 / s).round().max(1.0) as u32;
    let logical_h = (phys_height as f32 / s).round().max(1.0) as u32;

    let palette = resolve_palette(state.theme_mode);
    let accent = tokens_for_theme(state.theme_mode).focus_ring;

    let layout = compute_chrome_layout(state, logical_w, logical_h);
    let mut buf = vec![0u8; byte_len];
    let full = PixelRect {
        x: 0,
        y: 0,
        width: phys_width,
        height: phys_height,
    };
    fill_rect(&mut buf, phys_width, phys_height, full, palette.bg);
    if layout.accent_rail.width > 0 {
        fill_rect(
            &mut buf,
            phys_width,
            phys_height,
            scale_rect(layout.accent_rail, s),
            accent,
        );
    }

    let overlay_ctx = OverlayPaintCtx {
        state,
        layout: &layout,
        palette: &palette,
        accent,
        interaction,
        scale: s,
    };
    paint_chrome_vector_pass(&mut buf, phys_width, phys_height, &overlay_ctx);
    paint_content_and_overlays(&mut buf, phys_width, phys_height, &overlay_ctx, web_pane);

    Ok((layout, buf))
}

fn paint_chrome_vector_pass(buf: &mut [u8], phys_w: u32, phys_h: u32, ctx: &OverlayPaintCtx<'_>) {
    let s = ctx.scale;
    let mut chrome_vec = VectorPainter::new(phys_w, phys_h);
    paint_chrome_containers(buf, phys_w, phys_h, ctx.layout, ctx.palette, s);
    paint_sidebar_chrome_vector(
        &mut chrome_vec,
        ctx.state,
        ctx.layout,
        ctx.palette,
        ctx.accent,
        ctx.interaction,
        s,
    );
    paint_tabs_vector(
        &mut chrome_vec,
        ctx.state,
        ctx.layout,
        ctx.palette,
        ctx.accent,
        ctx.interaction,
        s,
    );
    let omnibox_inner = paint_omnibox_vector(
        &mut chrome_vec,
        ctx.state,
        ctx.layout,
        ctx.palette,
        ctx.accent,
        ctx.interaction,
        s,
    );
    chrome_vec.render_into_rgba(buf, phys_w, phys_h);
    if let Some(banner) = ctx.layout.takeover_banner {
        fill_rect(
            buf,
            phys_w,
            phys_h,
            scale_rect(banner, s),
            ctx.palette.banner_bg,
        );
        let mut banner_vec = VectorPainter::new(phys_w, phys_h);
        paint_takeover_pill_vector(&mut banner_vec, banner, ctx.palette, s);
        banner_vec.render_into_rgba(buf, phys_w, phys_h);
    }

    draw_sidebar_chrome_labels(
        buf,
        phys_w,
        phys_h,
        ctx.state,
        ctx.layout,
        ctx.palette,
        ctx.accent,
        s,
    );
    draw_tab_labels(
        buf,
        phys_w,
        phys_h,
        ctx.state,
        ctx.layout,
        ctx.palette,
        ctx.accent,
        s,
    );
    draw_omnibox_labels(
        buf,
        phys_w,
        phys_h,
        ctx.state,
        ctx.layout,
        omnibox_inner,
        ctx.palette,
        s,
    );
    if let Some(banner) = ctx.layout.takeover_banner {
        draw_takeover_banner_labels(buf, phys_w, phys_h, banner, ctx.palette, s);
    }
}

fn paint_content_and_overlays(
    buf: &mut [u8],
    phys_w: u32,
    phys_h: u32,
    ctx: &OverlayPaintCtx<'_>,
    web_pane: Option<(u32, u32, &[u8])>,
) {
    let layout = ctx.layout;
    let palette = ctx.palette;
    let s = ctx.scale;
    let content_phys = scale_rect(layout.content, s);
    fill_rect(buf, phys_w, phys_h, content_phys, palette.content_bg);
    if ctx
        .state
        .active_tab()
        .is_some_and(|t| is_internal_url(&t.url))
    {
        render_internal_page(
            buf,
            phys_w,
            phys_h,
            ctx.state,
            layout.content,
            palette,
            ctx.accent,
            s,
        );
    } else if let Some((pw, ph, rgba)) = web_pane {
        blit_web_pane(buf, phys_w, phys_h, content_phys, pw, ph, rgba);
    }
    let mut frame_vec = VectorPainter::new(phys_w, phys_h);
    if !paint_split_handle_vector(&mut frame_vec, &layout.panes, palette, s) {
        let panes_phys: Vec<(u64, PixelRect)> = layout
            .panes
            .iter()
            .map(|(id, rect)| (*id, scale_rect(*rect, s)))
            .collect();
        draw_split_dividers(
            buf,
            phys_w,
            phys_h,
            content_phys,
            &panes_phys,
            palette.divider,
            scale_u32(SPLIT_DIVIDER_PX, s).max(1),
        );
    }
    frame_vec.stroke_rounded_rect(
        content_phys,
        scale_f64(f64::from(CANVAS_RADIUS_PX), s),
        scale_f64(1.0, s),
        palette.divider,
    );
    frame_vec.render_into_rgba(buf, phys_w, phys_h);

    draw_overlays(buf, phys_w, phys_h, ctx);
    draw_profile_switcher_popover(buf, phys_w, phys_h, ctx);
    draw_ai_drawer(
        buf,
        phys_w,
        phys_h,
        &ctx.state.ai_drawer,
        layout.content,
        palette,
        ctx.accent,
        s,
    );
    crate::chrome_permissions::draw_permission_and_status_bars(
        buf,
        phys_w,
        phys_h,
        ctx.state,
        layout.content.y as f32,
        palette,
        ctx.accent,
        s,
    );
    paint_active_popover(buf, phys_w, phys_h, ctx);
    paint_modal_and_toast(buf, phys_w, phys_h, ctx);
}

fn popover_anchor_for_menu(active_id: &str, layout: &ChromeLayout) -> (PixelRect, bool, bool) {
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
        "space" | "move" | "folder-menu" | "tab-menu" | "tab-hover" => {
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

fn paint_active_popover(buf: &mut [u8], phys_w: u32, phys_h: u32, ctx: &OverlayPaintCtx<'_>) {
    let layout = ctx.layout;
    if ctx.state.popovers.is_open()
        && let Some(active_id) = ctx.state.popovers.active_id()
        && let Some(spec) = crate::popovers::menu_spec(active_id)
    {
        let (anchor_rect, open_upward, align_right) = popover_anchor_for_menu(active_id, layout);
        let anchor = crate::popovers::PopoverAnchor {
            x: anchor_rect.x,
            y: anchor_rect.y,
            w: anchor_rect.width,
            h: anchor_rect.height,
        };
        let (pop_w, pop_h) = crate::popovers::measure_menu(&spec);
        let rect = crate::popovers::position_popover_aligned(
            anchor,
            pop_w,
            pop_h,
            layout.window_w,
            layout.window_h,
            open_upward,
            align_right,
        );
        crate::popovers::paint_popover_menu(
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

fn draw_takeover_banner_labels(
    buf: &mut [u8],
    cw: u32,
    ch: u32,
    banner: PixelRect,
    palette: &ChromePalette,
    s: f32,
) {
    let font_phys = 11.0 * s;
    let baseline_y =
        |r: PixelRect| (r.y as f32 * s) + ((r.height as f32 * s) + font_phys * 0.72) * 0.5;
    let text_top_y = |r: PixelRect| (baseline_y(r) - font_phys * 0.82).round().max(0.0) as u32;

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
        text_top_y(banner),
        scale_u32(max_w, s),
        s,
        palette.banner_text,
        "AGENT ACTIVE",
    );

    if banner.width >= 120 && banner.height >= 16 {
        let pill_w = 88u32.min(banner.width.saturating_sub(16));
        let pill_h = banner.height.saturating_sub(6).max(12);
        let pill = PixelRect {
            x: banner
                .x
                .saturating_add(banner.width)
                .saturating_sub(pill_w.saturating_add(10)),
            y: banner
                .y
                .saturating_add(banner.height.saturating_sub(pill_h) / 2),
            width: pill_w,
            height: pill_h,
        };
        let label = "Take over";
        let pill_phys_x = pill.x as f32 * s;
        let pill_phys_w = pill.width as f32 * s;
        let label_w = measure_text_width(label, s);
        let label_x = (pill_phys_x + (pill_phys_w - label_w).max(0.0) * 0.5)
            .round()
            .max(0.0) as u32;
        draw_text_rgba_scaled(
            buf,
            cw,
            ch,
            label_x,
            text_top_y(pill),
            pill_phys_w.ceil().max(1.0) as u32,
            s,
            palette.text,
            label,
        );
    }
}

fn paint_modal_and_toast(buf: &mut [u8], phys_w: u32, phys_h: u32, ctx: &OverlayPaintCtx<'_>) {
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

fn paint_chrome_containers(
    buf: &mut [u8],
    cw: u32,
    ch: u32,
    layout: &ChromeLayout,
    palette: &ChromePalette,
    s: f32,
) {
    if let Some(container_rect) = layout.sidebar.or(layout.top_tab_strip) {
        let cr_phys = scale_rect(container_rect, s);
        fill_rect(buf, cw, ch, cr_phys, palette.sidebar_bg);
        if layout.sidebar.is_some() {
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
        }
    }
    if layout.omnibox.width > 0 && layout.omnibox.height > 0 {
        let bar_phys = scale_rect(layout.omnibox, s);
        fill_rect(buf, cw, ch, bar_phys, palette.omnibox_bg);
        let line_h = scale_u32(1, s).max(1);
        let bottom_line = PixelRect {
            x: bar_phys.x,
            y: bar_phys
                .y
                .saturating_add(bar_phys.height.saturating_sub(line_h)),
            width: bar_phys.width,
            height: line_h,
        };
        fill_rect(buf, cw, ch, bottom_line, palette.divider);
    }
}

#[allow(clippy::too_many_arguments)]
fn paint_tabs_vector(
    painter: &mut VectorPainter,
    state: &ShellState,
    layout: &ChromeLayout,
    palette: &ChromePalette,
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
    let stroke_w = scale_f64(f64::from(ICON_STROKE_PX), s);

    for (idx, (tab_id, rect)) in layout.tab_rects.iter().enumerate() {
        let Some(tab) = ws.tabs.iter().find(|t| t.tab_id == *tab_id) else {
            continue;
        };
        let is_active = active_id == Some(*tab_id);
        let target = ChromeHitTarget::Tab(*tab_id);
        let pr = scale_rect(*rect, s);

        if is_active {
            painter.fill_rounded_rect(pr, tab_r, palette.tint);
        } else if interaction.is_pressed(&target) {
            painter.fill_rounded_rect(pr, tab_r, palette.press_bg);
        } else if interaction.is_hovered(&target) {
            painter.fill_rounded_rect(pr, tab_r, palette.hover_bg);
        } else if layout.top_tab_strip.is_some() {
            painter.fill_rounded_rect(pr, tab_r, palette.tab_active_bg);
        }

        let cy = f64::from(pr.y) + f64::from(pr.height) * 0.5;
        let icon = if tab.is_pinned {
            ChromeIcon::Pin
        } else if idx % 2 == 1 {
            ChromeIcon::FileText
        } else {
            ChromeIcon::Mountain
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
            scale_f64(f64::from(rect.x.saturating_add(16)), s)
        };
        draw_icon(
            painter,
            icon,
            icon_cx,
            cy,
            scale_f64(15.0, s),
            stroke_w,
            icon_color,
        );

        if !compact && rect.width >= 76 {
            let close_cx = scale_f64(
                f64::from(rect.x.saturating_add(rect.width).saturating_sub(14)),
                s,
            );
            let close_color = if is_active {
                accent
            } else {
                lerp_rgba(palette.text_muted, palette.tab_bg, 0.35)
            };
            draw_icon(
                painter,
                ChromeIcon::Close,
                close_cx,
                cy,
                scale_f64(12.0, s),
                stroke_w,
                close_color,
            );
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_tab_labels(
    buf: &mut [u8],
    cw: u32,
    ch: u32,
    state: &ShellState,
    layout: &ChromeLayout,
    palette: &ChromePalette,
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
    palette: &ChromePalette,
    accent: [u8; 4],
    s: f32,
) {
    let text_x = rect.x.saturating_add(30);
    let text_y = rect
        .y
        .saturating_add(rect.height.saturating_sub(GLYPH_H) / 2);
    let right_pad = if rect.width >= 76 { 24 } else { 6 };
    let max_w = rect
        .x
        .saturating_add(rect.width)
        .saturating_sub(text_x)
        .saturating_sub(right_pad);
    let color = if is_active { accent } else { palette.text };
    draw_text_rgba_scaled(
        buf,
        cw,
        ch,
        scale_u32(text_x, s),
        scale_u32(text_y, s),
        scale_u32(max_w, s),
        s,
        color,
        &tab.title,
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hidpi_scaled_frame_dimensions_and_logical_layout_round_trip() {
        let state = ShellState::new("default", Some("https://example.com"));
        let interaction = UiInteractionState::settled_for(&state);

        for (scale, logical_w, logical_h) in [
            (1.0_f32, 800_u32, 500_u32),
            (1.5_f32, 800_u32, 500_u32),
            (2.0_f32, 800_u32, 500_u32),
        ] {
            let phys_w = (logical_w as f32 * scale).round() as u32;
            let phys_h = (logical_h as f32 * scale).round() as u32;
            let (layout, rgba) =
                render_browser_frame_scaled(&state, &interaction, phys_w, phys_h, scale, None)
                    .expect("scaled frame render");
            assert_eq!(layout.window_w, logical_w);
            assert_eq!(layout.window_h, logical_h);
            assert_eq!(
                rgba.len(),
                (phys_w as usize) * (phys_h as usize) * 4,
                "unexpected RGBA buffer size at scale {scale}"
            );
        }
    }

    #[test]
    fn invalid_scale_factor_clamps_safely_to_one() {
        let state = ShellState::new("default", Some("https://example.com"));
        let interaction = UiInteractionState::settled_for(&state);
        for bad in [0.0_f32, -2.0_f32, f32::NAN, f32::INFINITY] {
            let (layout, rgba) =
                render_browser_frame_scaled(&state, &interaction, 640, 400, bad, None)
                    .expect("render with invalid scale");
            assert_eq!(layout.window_w, 640);
            assert_eq!(layout.window_h, 400);
            assert_eq!(rgba.len(), 640 * 400 * 4);
        }
    }
}
