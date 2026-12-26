//! RGBA8 browser chrome and pane compositor routines backed by `vello_cpu`.

use axp_browser_present::validate_canvas_budget;

use crate::ai_drawer::draw_ai_drawer;
use crate::error::ShellError;
use crate::interaction::{FrameHitMap, UiInteractionState};
use crate::internal_pages::{is_internal_url, render_internal_page_with_interaction};
use crate::model::{ShellState, ThemeMode};
use crate::shell::font_vector::{
    UiFont, draw_text_styled, measure_text_styled, vertical_center_text_y,
};
use crate::shell::icons::{UiIcon, draw_icon};
use crate::shell::layout::{PixelRect, ShellLayout, compute_shell_layout};
use crate::shell::overlays::{OverlayPaintCtx, draw_overlays};
use crate::shell::overlays_extra::{
    draw_profile_switcher_popover, paint_active_popover, paint_modal_and_toast,
};
use crate::shell::sidebar::{draw_sidebar_chrome_labels, paint_sidebar_chrome_vector};
use crate::shell::tabs::{draw_tab_labels, paint_chrome_containers, paint_tabs_vector};
use crate::shell::toolbar::{draw_omnibox_labels, paint_omnibox_vector, paint_split_handle_vector};
use crate::shell::vector::{
    VectorPainter, blit_web_pane, clamp_scale_factor, fill_rect, scale_f64, scale_rect, scale_u32,
};
use crate::tokens::{ICON_STROKE_PX, tokens_for_theme};

pub(crate) fn centered_text_top_y(
    rect: PixelRect,
    font_px_logical: f32,
    font: UiFont,
    s: f32,
) -> u32 {
    vertical_center_text_y(
        scale_u32(rect.y, s),
        scale_u32(rect.height, s),
        font_px_logical * s,
        font,
    )
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct ShellPalette {
    pub(crate) bg: [u8; 4],
    pub(crate) panel: [u8; 4],
    pub(crate) sidebar_bg: [u8; 4],
    pub(crate) sidebar_top: [u8; 4],
    pub(crate) omnibox_bg: [u8; 4],
    pub(crate) input_bg: [u8; 4],
    pub(crate) input_border: [u8; 4],
    pub(crate) border_hairline: [u8; 4],
    pub(crate) raised: [u8; 4],
    pub(crate) tint: [u8; 4],
    pub(crate) on_accent: [u8; 4],
    pub(crate) info: [u8; 4],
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
    pub(crate) content_bg: [u8; 4],
    pub(crate) overlay_bg: [u8; 4],
    pub(crate) overlay_border: [u8; 4],
}

pub(crate) fn resolve_palette(theme: ThemeMode) -> ShellPalette {
    let t = tokens_for_theme(theme);
    let (tls_warn, banner_bg, banner_text, press_bg) = match theme {
        ThemeMode::Light => (
            [188, 120, 24, 255],
            [236, 178, 56, 255],
            [30, 24, 12, 255],
            [0xcd, 0xda, 0xdd, 0xff],
        ),
        ThemeMode::Dark | ThemeMode::System => (
            [232, 164, 52, 255],
            [204, 134, 24, 255],
            [24, 18, 8, 255],
            [0x1f, 0x28, 0x30, 0xff],
        ),
    };
    ShellPalette {
        bg: t.shell,
        panel: t.panel,
        sidebar_bg: t.shell,
        sidebar_top: t.panel,
        omnibox_bg: t.shell,
        input_bg: t.canvas,
        input_border: t.separator,
        border_hairline: t.border_hairline,
        raised: t.raised,
        tint: t.tint,
        on_accent: t.on_accent,
        info: t.info,
        tab_active_bg: t.panel,
        hover_bg: t.hover,
        press_bg,
        divider: t.separator,
        text: t.ink,
        text_muted: t.secondary,
        tls_ok: t.focus_ring,
        tls_warn,
        banner_bg,
        banner_text,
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
) -> Result<(ShellLayout, Vec<u8>), ShellError> {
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
) -> Result<(ShellLayout, Vec<u8>), ShellError> {
    render_browser_frame_scaled(state, interaction, width, height, 1.0, web_pane)
}

/// Render browser chrome and optional web pane into a physical `(phys_width, phys_height)` RGBA8
/// buffer while returning [`ShellLayout`] in logical CSS pixels.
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
) -> Result<(ShellLayout, Vec<u8>), ShellError> {
    render_browser_frame_with_hit_map(
        state,
        interaction,
        phys_width,
        phys_height,
        scale_factor,
        web_pane,
        None,
    )
}

/// Render browser chrome only (omitting both webpage and internal `browsr://*` page bodies)
/// into a physical `(phys_width, phys_height)` RGBA8 buffer at `scale_factor`.
pub fn render_browser_chrome_only_scaled(
    state: &ShellState,
    interaction: &UiInteractionState,
    phys_width: u32,
    phys_height: u32,
    scale_factor: f32,
) -> Result<(ShellLayout, Vec<u8>), ShellError> {
    render_browser_frame_inner(
        state,
        interaction,
        phys_width,
        phys_height,
        scale_factor,
        false,
        None,
        None,
    )
}

/// Render browser chrome and optional web pane while populating `hit_map` with internal-page hits.
pub(crate) fn render_browser_frame_with_hit_map(
    state: &ShellState,
    interaction: &UiInteractionState,
    phys_width: u32,
    phys_height: u32,
    scale_factor: f32,
    web_pane: Option<(u32, u32, &[u8])>,
    hit_map: Option<&mut FrameHitMap>,
) -> Result<(ShellLayout, Vec<u8>), ShellError> {
    render_browser_frame_inner(
        state,
        interaction,
        phys_width,
        phys_height,
        scale_factor,
        true,
        web_pane,
        hit_map,
    )
}

#[allow(clippy::too_many_arguments)]
fn render_browser_frame_inner(
    state: &ShellState,
    interaction: &UiInteractionState,
    phys_width: u32,
    phys_height: u32,
    scale_factor: f32,
    include_content: bool,
    web_pane: Option<(u32, u32, &[u8])>,
    hit_map: Option<&mut FrameHitMap>,
) -> Result<(ShellLayout, Vec<u8>), ShellError> {
    let s = clamp_scale_factor(scale_factor);
    let byte_len_u64 = validate_canvas_budget(phys_width, phys_height)
        .map_err(|err| ShellError::Present(err.to_string()))?;
    let byte_len = usize::try_from(byte_len_u64)
        .map_err(|_| ShellError::Present("canvas byte length overflow".to_owned()))?;

    let logical_w = (phys_width as f32 / s).round().max(1.0) as u32;
    let logical_h = (phys_height as f32 / s).round().max(1.0) as u32;

    let palette = resolve_palette(state.theme_mode);
    let accent = tokens_for_theme(state.theme_mode).focus_ring;

    let layout = compute_shell_layout(state, logical_w, logical_h);
    let mut buf = vec![0u8; byte_len];
    let full = PixelRect {
        x: 0,
        y: 0,
        width: phys_width,
        height: phys_height,
    };
    fill_rect(&mut buf, phys_width, phys_height, full, palette.bg);

    let mut overlay_ctx = OverlayPaintCtx {
        state,
        layout: &layout,
        palette: &palette,
        accent,
        interaction,
        scale: s,
        omnibox_rect: PixelRect::ZERO,
    };
    overlay_ctx.omnibox_rect =
        paint_chrome_vector_pass(&mut buf, phys_width, phys_height, &overlay_ctx);
    paint_content_and_overlays(
        &mut buf,
        phys_width,
        phys_height,
        &overlay_ctx,
        include_content,
        web_pane,
        hit_map,
    );

    Ok((layout, buf))
}

fn paint_chrome_vector_pass(
    buf: &mut [u8],
    phys_w: u32,
    phys_h: u32,
    ctx: &OverlayPaintCtx<'_>,
) -> PixelRect {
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
        let mut banner_vec = VectorPainter::new(phys_w, phys_h);
        paint_takeover_banner_vector(&mut banner_vec, banner, ctx.palette, ctx.accent, s);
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
        draw_takeover_banner_labels(buf, phys_w, phys_h, banner, ctx.palette, ctx.accent, s);
    }
    omnibox_inner
}

#[allow(clippy::too_many_arguments)]
fn paint_content_and_overlays(
    buf: &mut [u8],
    phys_w: u32,
    phys_h: u32,
    ctx: &OverlayPaintCtx<'_>,
    include_content: bool,
    web_pane: Option<(u32, u32, &[u8])>,
    hit_map: Option<&mut FrameHitMap>,
) {
    let layout = ctx.layout;
    let palette = ctx.palette;
    let s = ctx.scale;
    let content_phys = scale_rect(layout.content, s);
    let is_split = layout.panes.len() > 1;
    if is_split {
        paint_split_content_panes(
            buf,
            phys_w,
            phys_h,
            ctx,
            content_phys,
            include_content,
            web_pane,
            hit_map,
        );
    } else {
        fill_rect(buf, phys_w, phys_h, content_phys, palette.content_bg);
        if include_content {
            if ctx
                .state
                .active_tab()
                .is_some_and(|t| is_internal_url(&t.url))
            {
                render_internal_page_with_interaction(
                    buf,
                    phys_w,
                    phys_h,
                    ctx.state,
                    layout.content,
                    palette,
                    ctx.accent,
                    s,
                    Some(ctx.interaction),
                    hit_map,
                );
            } else if let Some((pw, ph, rgba)) = web_pane {
                blit_web_pane(buf, phys_w, phys_h, content_phys, pw, ph, rgba);
            }
        }
    }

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
    let bar_area = match layout.sidebar {
        Some(sb) => {
            let x = sb.x.saturating_add(sb.width);
            PixelRect {
                x,
                y: layout.content.y,
                width: layout.window_w.saturating_sub(x),
                height: layout.content.height,
            }
        }
        None => PixelRect {
            x: 0,
            y: layout.content.y,
            width: layout.window_w,
            height: layout.content.height,
        },
    };
    crate::shell::permissions::draw_permission_and_status_bars(
        buf,
        phys_w,
        phys_h,
        bar_area,
        ctx.state,
        layout.content.y as f32,
        palette,
        ctx.accent,
        s,
    );
    paint_active_popover(buf, phys_w, phys_h, ctx);
    paint_modal_and_toast(buf, phys_w, phys_h, ctx);
}

#[allow(clippy::too_many_arguments)]
fn paint_split_content_panes(
    buf: &mut [u8],
    phys_w: u32,
    phys_h: u32,
    ctx: &OverlayPaintCtx<'_>,
    content_phys: PixelRect,
    include_content: bool,
    web_pane: Option<(u32, u32, &[u8])>,
    mut hit_map: Option<&mut FrameHitMap>,
) {
    let layout = ctx.layout;
    let palette = ctx.palette;
    let s = ctx.scale;
    fill_rect(buf, phys_w, phys_h, content_phys, palette.bg);
    let active_is_internal = include_content
        && ctx
            .state
            .active_tab()
            .is_some_and(|t| is_internal_url(&t.url));
    if include_content
        && !active_is_internal
        && let Some((pw, ph, rgba)) = web_pane
    {
        blit_web_pane(buf, phys_w, phys_h, content_phys, pw, ph, rgba);
    }
    for (_, pane_rect) in &layout.panes {
        let pane_phys = scale_rect(*pane_rect, s);
        if active_is_internal {
            fill_rect(buf, phys_w, phys_h, pane_phys, palette.content_bg);
            render_internal_page_with_interaction(
                buf,
                phys_w,
                phys_h,
                ctx.state,
                *pane_rect,
                palette,
                ctx.accent,
                s,
                Some(ctx.interaction),
                hit_map.as_deref_mut(),
            );
        } else if !include_content || web_pane.is_none() {
            fill_rect(buf, phys_w, phys_h, pane_phys, palette.content_bg);
        }
    }
    if layout.panes.len() >= 2 {
        let a = scale_rect(layout.panes[0].1, s);
        let b = scale_rect(layout.panes[1].1, s);
        let gutter_x = a.x.saturating_add(a.width);
        if b.x > gutter_x {
            let gutter = PixelRect {
                x: gutter_x,
                y: content_phys.y,
                width: b.x.saturating_sub(gutter_x),
                height: content_phys.height,
            };
            fill_rect(buf, phys_w, phys_h, gutter, palette.bg);
        }
    }
    let mut frame_vec = VectorPainter::new(phys_w, phys_h);
    paint_split_handle_vector(&mut frame_vec, &layout.panes, palette, s);
    frame_vec.render_into_rgba(buf, phys_w, phys_h);
}

pub(crate) fn takeover_bar_rect(banner: PixelRect) -> PixelRect {
    let inset_x = 8u32.min(banner.width / 8);
    let top_gap = 1u32.min(banner.height / 4);
    let vertical_trim = 4u32.min(banner.height / 2);
    PixelRect {
        x: banner.x.saturating_add(inset_x),
        y: banner.y.saturating_add(top_gap),
        width: banner.width.saturating_sub(inset_x.saturating_mul(2)),
        height: banner.height.saturating_sub(vertical_trim).max(1),
    }
}

pub(crate) fn takeover_action_rects(bar: PixelRect, s: f32) -> (PixelRect, PixelRect, PixelRect) {
    let px = 13.5 * s;
    let take_text_w =
        (measure_text_styled(px, UiFont::SemiBold, "Take over") as f32 / s).ceil() as u32;
    let pause_w = (measure_text_styled(px, UiFont::SemiBold, "Pause") as f32 / s).ceil() as u32;
    let act_w = (measure_text_styled(px, UiFont::SemiBold, "Activity") as f32 / s).ceil() as u32;
    let take_w = take_text_w.saturating_add(34);
    let take_h = 28u32.min(bar.height.saturating_sub(6)).max(20);
    let take_y = bar.y.saturating_add(bar.height.saturating_sub(take_h) / 2);
    let right = bar.x.saturating_add(bar.width).saturating_sub(10);
    let gap = 26u32;

    let take_rect = PixelRect {
        x: right.saturating_sub(take_w),
        y: take_y,
        width: take_w,
        height: take_h,
    };
    let pause_rect = PixelRect {
        x: take_rect.x.saturating_sub(gap.saturating_add(pause_w)),
        y: take_y,
        width: pause_w,
        height: take_h,
    };
    let act_rect = PixelRect {
        x: pause_rect.x.saturating_sub(gap.saturating_add(act_w)),
        y: take_y,
        width: act_w,
        height: take_h,
    };
    (act_rect, pause_rect, take_rect)
}

pub(crate) fn paint_takeover_banner_vector(
    painter: &mut VectorPainter,
    banner: PixelRect,
    palette: &ShellPalette,
    accent: [u8; 4],
    s: f32,
) {
    let bar = takeover_bar_rect(banner);
    if !bar.is_non_empty() {
        return;
    }
    let bar_phys = scale_rect(bar, s);
    let bar_r = scale_f64(10.0, s);
    let stroke_w = f64::from(ICON_STROKE_PX);
    painter.fill_rounded_rect(bar_phys, bar_r, palette.tint);
    let cy = f64::from(bar_phys.y) + f64::from(bar_phys.height) * 0.5;
    draw_icon(
        painter,
        UiIcon::Activity,
        scale_f64(f64::from(bar.x.saturating_add(18)), s),
        cy,
        scale_f64(16.0, s),
        stroke_w,
        accent,
    );

    if bar.width >= 360 && bar.height >= 24 {
        let (_, _, take_rect) = takeover_action_rects(bar, s);
        let btn_r = scale_f64(10.0, s);
        painter.fill_rounded_rect(scale_rect(take_rect, s), btn_r, accent);
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_pill_label(
    buf: &mut [u8],
    cw: u32,
    ch: u32,
    rect: PixelRect,
    font: UiFont,
    color: [u8; 4],
    label: &str,
    s: f32,
) {
    let px = 13.5 * s;
    let tw = measure_text_styled(px, font, label) as f32;
    let lx = ((rect.x as f32 + rect.width as f32 * 0.5) * s - tw * 0.5)
        .round()
        .max(0.0) as u32;
    draw_text_styled(
        buf,
        cw,
        ch,
        lx,
        centered_text_top_y(rect, 13.5, font, s),
        scale_u32(rect.width, s),
        px,
        font,
        color,
        label,
    );
}

fn draw_takeover_banner_labels(
    buf: &mut [u8],
    cw: u32,
    ch: u32,
    banner: PixelRect,
    palette: &ShellPalette,
    accent: [u8; 4],
    s: f32,
) {
    let bar = takeover_bar_rect(banner);
    if !bar.is_non_empty() {
        return;
    }
    let show_actions = bar.width >= 360 && bar.height >= 24;
    let actions = show_actions.then(|| takeover_action_rects(bar, s));
    let reserved_right = actions.map_or(20, |(act_rect, _, _)| {
        bar.x
            .saturating_add(bar.width)
            .saturating_sub(act_rect.x)
            .saturating_add(16)
    });
    let max_w = bar.width.saturating_sub(36 + reserved_right);
    draw_text_styled(
        buf,
        cw,
        ch,
        scale_u32(bar.x.saturating_add(34), s),
        centered_text_top_y(bar, 13.5, UiFont::SemiBold, s),
        scale_u32(max_w, s),
        13.5 * s,
        UiFont::SemiBold,
        accent,
        "Local assistant · Active",
    );
    if let Some((act_rect, pause_rect, take_rect)) = actions {
        draw_pill_label(
            buf,
            cw,
            ch,
            take_rect,
            UiFont::SemiBold,
            palette.on_accent,
            "Take over",
            s,
        );
        draw_pill_label(
            buf,
            cw,
            ch,
            pause_rect,
            UiFont::SemiBold,
            accent,
            "Pause",
            s,
        );
        draw_pill_label(
            buf,
            cw,
            ch,
            act_rect,
            UiFont::SemiBold,
            accent,
            "Activity",
            s,
        );
    }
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

    #[test]
    fn chrome_only_skips_internal_browsr_page_body() {
        let mut state = ShellState::new("default", Some("browsr://home"));
        state.apply_host_tab_sync(
            &[(1, "Home".to_owned(), "browsr://home".to_owned())],
            Some(1),
        );
        let interaction = UiInteractionState::settled_for(&state);
        let (layout, full_rgba) =
            render_browser_frame_scaled(&state, &interaction, 960, 600, 1.0, None)
                .expect("full frame");
        let (_layout_chrome, chrome_rgba) =
            render_browser_chrome_only_scaled(&state, &interaction, 960, 600, 1.0)
                .expect("chrome-only frame");
        assert_ne!(
            full_rgba, chrome_rgba,
            "chrome-only capture must omit internal browsr:// page body"
        );
        let palette = resolve_palette(state.theme_mode);
        let cx = layout.content.x + layout.content.width / 2;
        let cy = layout.content.y + layout.content.height / 2;
        let off = ((cy as usize) * 960 + (cx as usize)) * 4;
        assert_eq!(&chrome_rgba[off..off + 4], &palette.content_bg);
    }
}
