//! RGBA8 browser chrome and pane compositor routines backed by `vello_cpu`.

use axp_browser_present::validate_canvas_budget;

use crate::ai_drawer::draw_ai_drawer;
use crate::chrome::{ChromeHitTarget, ChromeLayout, PixelRect, compute_chrome_layout};
use crate::chrome_font_vector::{ChromeFont, draw_text_styled, measure_text_styled};
use crate::chrome_icons::{ChromeIcon, draw_icon};
use crate::chrome_overlays::{OverlayPaintCtx, draw_overlays};
use crate::chrome_overlays_extra::draw_profile_switcher_popover;
use crate::chrome_sidebar::{draw_sidebar_chrome_labels, paint_sidebar_chrome_vector};
use crate::chrome_toolbar::{draw_omnibox_labels, paint_omnibox_vector, paint_split_handle_vector};
use crate::chrome_vector::{
    VectorPainter, blit_web_pane, clamp_scale_factor, clip_rounded_corners_rgba, fill_rect,
    scale_f64, scale_rect, scale_u32,
};
use crate::error::ShellError;
use crate::interaction::UiInteractionState;
use crate::internal_pages::{is_internal_url, render_internal_page};
use crate::model::{ShellState, SidebarMode, TabItem, ThemeMode};
use crate::tokens::{CANVAS_RADIUS_PX, ICON_STROKE_PX, RADIUS_CONTROL_PX, tokens_for_theme};

const SPLIT_CARD_RADIUS_PX: f32 = 12.0;

fn centered_text_top_y(rect: PixelRect, font_px_logical: f32, s: f32) -> u32 {
    let center_y = (rect.y as f32 + rect.height as f32 * 0.5) * s;
    let font_phys = font_px_logical * s;
    (center_y - font_phys * 0.54).round().max(0.0) as u32
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct ChromePalette {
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

fn resolve_palette(theme: ThemeMode) -> ChromePalette {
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
    ChromePalette {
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
    let is_split = layout.panes.len() > 1;
    if is_split {
        paint_split_content_panes(buf, phys_w, phys_h, ctx, content_phys, web_pane);
    } else {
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
        clip_rounded_corners_rgba(
            buf,
            phys_w,
            phys_h,
            content_phys,
            CANVAS_RADIUS_PX * s,
            palette.bg,
        );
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

fn paint_split_content_panes(
    buf: &mut [u8],
    phys_w: u32,
    phys_h: u32,
    ctx: &OverlayPaintCtx<'_>,
    content_phys: PixelRect,
    web_pane: Option<(u32, u32, &[u8])>,
) {
    let layout = ctx.layout;
    let palette = ctx.palette;
    let s = ctx.scale;
    fill_rect(buf, phys_w, phys_h, content_phys, palette.bg);
    let active_is_internal = ctx
        .state
        .active_tab()
        .is_some_and(|t| is_internal_url(&t.url));
    if !active_is_internal && let Some((pw, ph, rgba)) = web_pane {
        blit_web_pane(buf, phys_w, phys_h, content_phys, pw, ph, rgba);
    }
    for (_, pane_rect) in &layout.panes {
        let pane_phys = scale_rect(*pane_rect, s);
        if active_is_internal {
            fill_rect(buf, phys_w, phys_h, pane_phys, palette.content_bg);
            render_internal_page(
                buf, phys_w, phys_h, ctx.state, *pane_rect, palette, ctx.accent, s,
            );
        } else if web_pane.is_none() {
            fill_rect(buf, phys_w, phys_h, pane_phys, palette.content_bg);
        }
        clip_rounded_corners_rgba(
            buf,
            phys_w,
            phys_h,
            pane_phys,
            SPLIT_CARD_RADIUS_PX * s,
            palette.bg,
        );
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

fn takeover_bar_rect(banner: PixelRect) -> PixelRect {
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

fn takeover_action_rects(bar: PixelRect, s: f32) -> (PixelRect, PixelRect, PixelRect) {
    let px = 13.5 * s;
    let take_text_w =
        (measure_text_styled(px, ChromeFont::SemiBold, "Take over") as f32 / s).ceil() as u32;
    let pause_w = (measure_text_styled(px, ChromeFont::SemiBold, "Pause") as f32 / s).ceil() as u32;
    let act_w =
        (measure_text_styled(px, ChromeFont::SemiBold, "Activity") as f32 / s).ceil() as u32;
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

fn paint_takeover_banner_vector(
    painter: &mut VectorPainter,
    banner: PixelRect,
    palette: &ChromePalette,
    accent: [u8; 4],
    s: f32,
) {
    let bar = takeover_bar_rect(banner);
    if !bar.is_non_empty() {
        return;
    }
    let bar_phys = scale_rect(bar, s);
    let bar_r = scale_f64(10.0, s);
    let stroke_w = scale_f64(f64::from(ICON_STROKE_PX), s);
    painter.fill_rounded_rect(bar_phys, bar_r, palette.tint);
    let cy = f64::from(bar_phys.y) + f64::from(bar_phys.height) * 0.5;
    draw_icon(
        painter,
        ChromeIcon::Activity,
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
    font: ChromeFont,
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
        centered_text_top_y(rect, 13.5, s),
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
    palette: &ChromePalette,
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
        centered_text_top_y(bar, 13.5, s),
        scale_u32(max_w, s),
        13.5 * s,
        ChromeFont::SemiBold,
        accent,
        "Local assistant · Active",
    );
    if let Some((act_rect, pause_rect, take_rect)) = actions {
        draw_pill_label(
            buf,
            cw,
            ch,
            take_rect,
            ChromeFont::SemiBold,
            palette.on_accent,
            "Take over",
            s,
        );
        draw_pill_label(
            buf,
            cw,
            ch,
            pause_rect,
            ChromeFont::SemiBold,
            accent,
            "Pause",
            s,
        );
        draw_pill_label(
            buf,
            cw,
            ch,
            act_rect,
            ChromeFont::SemiBold,
            accent,
            "Activity",
            s,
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

        if !compact && rect.width >= 76 && interaction.is_hovered(&target) {
            let close_cx = scale_f64(
                f64::from(rect.x.saturating_add(rect.width).saturating_sub(14)),
                s,
            );
            draw_icon(
                painter,
                ChromeIcon::Close,
                close_cx,
                cy,
                scale_f64(12.0, s),
                stroke_w,
                palette.text_muted,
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
    let text_x = rect.x.saturating_add(34);
    let right_pad = if rect.width >= 76 { 24 } else { 8 };
    let max_w = rect
        .x
        .saturating_add(rect.width)
        .saturating_sub(text_x)
        .saturating_sub(right_pad);
    let (color, font) = if is_active {
        (accent, ChromeFont::Medium)
    } else {
        (palette.text, ChromeFont::Regular)
    };
    draw_text_styled(
        buf,
        cw,
        ch,
        scale_u32(text_x, s),
        centered_text_top_y(rect, 13.0, s),
        scale_u32(max_w, s),
        13.0 * s,
        font,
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
