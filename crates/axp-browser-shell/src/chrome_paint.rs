//! RGBA8 browser chrome and pane compositor routines backed by `vello_cpu`.

use axp_browser_present::validate_canvas_budget;

use crate::ai_drawer::draw_ai_drawer;
use crate::chrome::{ChromeHitTarget, ChromeLayout, PixelRect, compute_chrome_layout};
use crate::chrome_font::{GLYPH_H, draw_text_rgba_scaled};
use crate::chrome_icons::{ChromeIcon, draw_icon};
use crate::chrome_overlays::{
    OverlayPaintCtx, draw_brand_header_label, draw_overlays, draw_takeover_labels,
    paint_brand_header_vector, paint_takeover_pill_vector,
};
use crate::chrome_overlays_extra::draw_profile_switcher_popover;
use crate::chrome_toolbar::{draw_omnibox_labels, paint_omnibox_vector};
use crate::chrome_vector::{
    VectorPainter, blit_web_pane, clamp_scale_factor, draw_split_dividers, fill_rect, lerp_rgba,
    scale_f64, scale_rect, scale_u32,
};
use crate::error::ShellError;
use crate::interaction::UiInteractionState;
use crate::internal_pages::{is_internal_url, render_internal_page};
use crate::model::{ShellState, SidebarMode, TabItem, ThemeMode};
use crate::tokens::{CANVAS_RADIUS_PX, TAB_RADIUS_PX, tokens_for_theme};

const SPLIT_DIVIDER_PX: u32 = 2;

#[derive(Debug, Clone, Copy)]
pub(crate) struct ChromePalette {
    pub(crate) bg: [u8; 4],
    pub(crate) sidebar_bg: [u8; 4],
    pub(crate) omnibox_bg: [u8; 4],
    pub(crate) input_bg: [u8; 4],
    pub(crate) input_border: [u8; 4],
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
    let accent_rgb = state
        .active_profile()
        .map(|p| p.meta.accent_rgb)
        .unwrap_or([64, 128, 255]);
    let accent = [accent_rgb[0], accent_rgb[1], accent_rgb[2], 255];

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
    paint_brand_header_vector(
        &mut chrome_vec,
        ctx.state,
        ctx.layout,
        ctx.palette,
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

    draw_brand_header_label(buf, phys_w, phys_h, ctx.state, ctx.layout, ctx.palette, s);
    draw_tab_labels(buf, phys_w, phys_h, ctx.state, ctx.layout, ctx.palette, s);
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
        draw_takeover_labels(buf, phys_w, phys_h, banner, ctx.palette, s);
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

    let mut frame_vec = VectorPainter::new(phys_w, phys_h);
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
        fill_rect(
            buf,
            cw,
            ch,
            scale_rect(container_rect, s),
            palette.sidebar_bg,
        );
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
    let is_top_strip = layout.top_tab_strip.is_some();
    let compact = state.sidebar_mode == SidebarMode::VerticalCompact;
    let tab_r = scale_f64(f64::from(TAB_RADIUS_PX), s);

    for (tab_id, rect) in &layout.tab_rects {
        let Some(tab) = ws.tabs.iter().find(|t| t.tab_id == *tab_id) else {
            continue;
        };
        let is_active = active_id == Some(*tab_id);
        let target = ChromeHitTarget::Tab(*tab_id);
        let is_pressed = interaction.is_pressed(&target);
        let is_hovered = interaction.is_hovered(&target);
        let pr = scale_rect(*rect, s);

        if is_active {
            painter.draw_shadow_stack(pr, tab_r, 0.45);
            painter.fill_rounded_rect(pr, tab_r, palette.tab_active_bg);
            painter.stroke_rounded_rect(pr, tab_r, scale_f64(1.0, s), palette.divider);
            let pill = if is_top_strip {
                let h = 3.min(rect.height);
                PixelRect {
                    x: rect.x.saturating_add(12),
                    y: rect
                        .y
                        .saturating_add(rect.height.saturating_sub(h.saturating_add(2))),
                    width: rect.width.saturating_sub(24),
                    height: h,
                }
            } else {
                PixelRect {
                    x: rect.x.saturating_add(3),
                    y: rect.y.saturating_add(7),
                    width: 3.min(rect.width),
                    height: rect.height.saturating_sub(14),
                }
            };
            painter.fill_rounded_rect(scale_rect(pill, s), scale_f64(1.5, s), accent);
        } else if is_pressed {
            painter.fill_rounded_rect(pr, tab_r, palette.press_bg);
        } else if is_hovered {
            painter.fill_rounded_rect(pr, tab_r, palette.hover_bg);
        }

        if tab.agent_active {
            let cy = f64::from(pr.y) + f64::from(pr.height) * 0.5;
            painter.fill_circle(
                scale_f64(f64::from(rect.x.saturating_add(13)), s),
                cy,
                scale_f64(3.5, s),
                palette.banner_bg,
            );
        } else if tab.is_pinned {
            let cy = f64::from(pr.y) + f64::from(pr.height) * 0.5;
            painter.fill_circle(
                scale_f64(f64::from(rect.x.saturating_add(12)), s),
                cy,
                scale_f64(2.5, s),
                palette.tls_ok,
            );
        }

        if !compact && rect.width >= 76 {
            let close_cx = scale_f64(
                f64::from(rect.x.saturating_add(rect.width).saturating_sub(14)),
                s,
            );
            let close_cy = f64::from(pr.y) + f64::from(pr.height) * 0.5;
            let close_color = if is_active {
                palette.text_muted
            } else {
                lerp_rgba(palette.text_muted, palette.tab_bg, 0.35)
            };
            draw_icon(
                painter,
                ChromeIcon::Close,
                close_cx,
                close_cy,
                scale_f64(10.0, s),
                scale_f64(1.4, s),
                close_color,
            );
        }
    }
}

fn draw_tab_labels(
    buf: &mut [u8],
    cw: u32,
    ch: u32,
    state: &ShellState,
    layout: &ChromeLayout,
    palette: &ChromePalette,
    s: f32,
) {
    let Some(ws) = state.active_workspace() else {
        return;
    };
    let active_id = ws.active_tab_id;
    let compact = state.sidebar_mode == SidebarMode::VerticalCompact;
    for (tab_id, rect) in &layout.tab_rects {
        let Some(tab) = ws.tabs.iter().find(|t| t.tab_id == *tab_id) else {
            continue;
        };
        let is_active = active_id == Some(*tab_id);
        draw_single_tab_label(buf, cw, ch, *rect, tab, is_active, compact, palette, s);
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
    compact: bool,
    palette: &ChromePalette,
    s: f32,
) {
    let mut text_x = rect.x.saturating_add(12);
    if tab.agent_active {
        text_x = text_x.saturating_add(10);
    } else if tab.is_pinned {
        text_x = text_x.saturating_add(8);
    }
    let text_y = rect
        .y
        .saturating_add(rect.height.saturating_sub(GLYPH_H) / 2);
    let right_pad = if !compact && rect.width >= 76 { 24 } else { 6 };
    let max_w = rect
        .x
        .saturating_add(rect.width)
        .saturating_sub(text_x)
        .saturating_sub(right_pad);
    let color = if is_active {
        palette.text
    } else {
        palette.text_muted
    };
    let label = if compact {
        tab.title
            .chars()
            .next()
            .map(|c| c.to_ascii_uppercase().to_string())
            .unwrap_or_else(|| "?".to_owned())
    } else {
        tab.title.clone()
    };
    draw_text_rgba_scaled(
        buf,
        cw,
        ch,
        scale_u32(text_x, s),
        scale_u32(text_y, s),
        scale_u32(max_w, s),
        s,
        color,
        &label,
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
