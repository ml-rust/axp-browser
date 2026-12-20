//! RGBA8 browser chrome and pane compositor routines backed by `vello_cpu`.

use axp_browser_present::validate_canvas_budget;

use crate::chrome::{ChromeHitTarget, ChromeLayout, PixelRect, compute_chrome_layout};
use crate::chrome_font::{GLYPH_H, draw_text_rgba};
use crate::chrome_icons::{ChromeIcon, draw_icon};
use crate::chrome_overlays::{
    OverlayPaintCtx, draw_brand_header_label, draw_overlays, draw_profile_switcher_popover,
    draw_takeover_labels, paint_brand_header_vector, paint_icon_button_vector,
    paint_takeover_pill_vector,
};
use crate::chrome_vector::{VectorPainter, blit_web_pane, fill_rect, lerp_rgba};
use crate::error::ShellError;
use crate::interaction::UiInteractionState;
use crate::internal_pages::{is_internal_url, render_internal_page};
use crate::model::{ShellState, SidebarMode, TabItem, ThemeMode};
use crate::tokens::{CANVAS_RADIUS_PX, OMNIBOX_RADIUS_PX, TAB_RADIUS_PX, tokens_for_theme};

const SPLIT_DIVIDER_PX: u32 = 2;
const NAV_GROUP_W: u32 = 84;
const ICON_SIZE_SM: f64 = 13.0;
const ICON_SIZE_MD: f64 = 15.0;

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

/// Render browser chrome using live hover, press, and animation state from `interaction`.
pub fn render_browser_frame_with_interaction(
    state: &ShellState,
    interaction: &UiInteractionState,
    width: u32,
    height: u32,
    web_pane: Option<(u32, u32, &[u8])>,
) -> Result<(ChromeLayout, Vec<u8>), ShellError> {
    let byte_len_u64 = validate_canvas_budget(width, height)
        .map_err(|err| ShellError::Present(err.to_string()))?;
    let byte_len = usize::try_from(byte_len_u64)
        .map_err(|_| ShellError::Present("canvas byte length overflow".to_owned()))?;

    let palette = resolve_palette(state.theme_mode);
    let accent_rgb = state
        .active_profile()
        .map(|p| p.meta.accent_rgb)
        .unwrap_or([64, 128, 255]);
    let accent = [accent_rgb[0], accent_rgb[1], accent_rgb[2], 255];

    let layout = compute_chrome_layout(state, width, height);
    let mut buf = vec![0u8; byte_len];
    let full = PixelRect {
        x: 0,
        y: 0,
        width,
        height,
    };
    fill_rect(&mut buf, width, height, full, palette.bg);
    if layout.accent_rail.width > 0 {
        fill_rect(&mut buf, width, height, layout.accent_rail, accent);
    }

    let mut chrome_vec = VectorPainter::new(width, height);
    paint_chrome_containers(&mut buf, width, height, &layout, &palette);
    paint_brand_header_vector(&mut chrome_vec, state, &layout, &palette, interaction);
    paint_tabs_vector(
        &mut chrome_vec,
        state,
        &layout,
        &palette,
        accent,
        interaction,
    );
    let omnibox_inner = paint_omnibox_vector(
        &mut chrome_vec,
        state,
        &layout,
        &palette,
        accent,
        interaction,
    );
    chrome_vec.render_into_rgba(&mut buf, width, height);
    if let Some(banner) = layout.takeover_banner {
        fill_rect(&mut buf, width, height, banner, palette.banner_bg);
        let mut banner_vec = VectorPainter::new(width, height);
        paint_takeover_pill_vector(&mut banner_vec, banner, &palette);
        banner_vec.render_into_rgba(&mut buf, width, height);
    }

    draw_brand_header_label(&mut buf, width, height, state, &layout, &palette);
    draw_tab_labels(&mut buf, width, height, state, &layout, &palette);
    draw_omnibox_labels(
        &mut buf,
        width,
        height,
        state,
        &layout,
        omnibox_inner,
        &palette,
    );
    if let Some(banner) = layout.takeover_banner {
        draw_takeover_labels(&mut buf, width, height, banner, &palette);
    }

    fill_rect(&mut buf, width, height, layout.content, palette.content_bg);
    let showing_internal = state.active_tab().is_some_and(|t| is_internal_url(&t.url));
    if showing_internal {
        render_internal_page(
            &mut buf,
            width,
            height,
            state,
            layout.content,
            &palette,
            accent,
        );
    } else if let Some((pw, ph, rgba)) = web_pane {
        blit_web_pane(&mut buf, width, height, layout.content, pw, ph, rgba);
    }
    draw_split_dividers(&mut buf, width, height, &layout, &palette);

    let mut frame_vec = VectorPainter::new(width, height);
    frame_vec.stroke_rounded_rect(
        layout.content,
        f64::from(CANVAS_RADIUS_PX),
        1.0,
        palette.divider,
    );
    frame_vec.render_into_rgba(&mut buf, width, height);

    let overlay_ctx = OverlayPaintCtx {
        state,
        layout: &layout,
        palette: &palette,
        accent,
        interaction,
    };
    draw_overlays(&mut buf, width, height, &overlay_ctx);
    draw_profile_switcher_popover(&mut buf, width, height, &overlay_ctx);

    Ok((layout, buf))
}

fn paint_chrome_containers(
    buf: &mut [u8],
    cw: u32,
    ch: u32,
    layout: &ChromeLayout,
    palette: &ChromePalette,
) {
    if let Some(container_rect) = layout.sidebar.or(layout.top_tab_strip) {
        fill_rect(buf, cw, ch, container_rect, palette.sidebar_bg);
    }
    if layout.omnibox.width > 0 && layout.omnibox.height > 0 {
        fill_rect(buf, cw, ch, layout.omnibox, palette.omnibox_bg);
        let bottom_line = PixelRect {
            x: layout.omnibox.x,
            y: layout
                .omnibox
                .y
                .saturating_add(layout.omnibox.height.saturating_sub(1)),
            width: layout.omnibox.width,
            height: 1,
        };
        fill_rect(buf, cw, ch, bottom_line, palette.divider);
    }
}

fn paint_tabs_vector(
    painter: &mut VectorPainter,
    state: &ShellState,
    layout: &ChromeLayout,
    palette: &ChromePalette,
    accent: [u8; 4],
    interaction: &UiInteractionState,
) {
    let Some(ws) = state.active_workspace() else {
        return;
    };
    let active_id = ws.active_tab_id;
    let is_top_strip = layout.top_tab_strip.is_some();
    let compact = state.sidebar_mode == SidebarMode::VerticalCompact;
    let tab_r = f64::from(TAB_RADIUS_PX);

    for (tab_id, rect) in &layout.tab_rects {
        let Some(tab) = ws.tabs.iter().find(|t| t.tab_id == *tab_id) else {
            continue;
        };
        let is_active = active_id == Some(*tab_id);
        let target = ChromeHitTarget::Tab(*tab_id);
        let is_pressed = interaction.is_pressed(&target);
        let is_hovered = interaction.is_hovered(&target);

        if is_active {
            painter.draw_shadow_stack(*rect, tab_r, 0.45);
            painter.fill_rounded_rect(*rect, tab_r, palette.tab_active_bg);
            painter.stroke_rounded_rect(*rect, tab_r, 1.0, palette.divider);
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
            painter.fill_rounded_rect(pill, 1.5, accent);
        } else if is_pressed {
            painter.fill_rounded_rect(*rect, tab_r, palette.press_bg);
        } else if is_hovered {
            painter.fill_rounded_rect(*rect, tab_r, palette.hover_bg);
        }

        if tab.agent_active {
            let cy = f64::from(rect.y) + f64::from(rect.height) * 0.5;
            painter.fill_circle(
                f64::from(rect.x.saturating_add(13)),
                cy,
                3.5,
                palette.banner_bg,
            );
        } else if tab.is_pinned {
            let cy = f64::from(rect.y) + f64::from(rect.height) * 0.5;
            painter.fill_circle(
                f64::from(rect.x.saturating_add(12)),
                cy,
                2.5,
                palette.tls_ok,
            );
        }

        if !compact && rect.width >= 76 {
            let close_cx = f64::from(rect.x.saturating_add(rect.width).saturating_sub(14));
            let close_cy = f64::from(rect.y) + f64::from(rect.height) * 0.5;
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
                10.0,
                1.4,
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
        draw_single_tab_label(buf, cw, ch, *rect, tab, is_active, compact, palette);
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
    draw_text_rgba(buf, cw, ch, text_x, text_y, max_w, 1, color, &label);
}

fn paint_omnibox_vector(
    painter: &mut VectorPainter,
    state: &ShellState,
    layout: &ChromeLayout,
    palette: &ChromePalette,
    accent: [u8; 4],
    interaction: &UiInteractionState,
) -> PixelRect {
    let bar = layout.omnibox;
    let empty = PixelRect {
        x: 0,
        y: 0,
        width: 0,
        height: 0,
    };
    if bar.width == 0 || bar.height == 0 {
        return empty;
    }
    if state.sidebar_mode == SidebarMode::TopTabStrip {
        painter.fill_rounded_rect(
            PixelRect {
                x: bar.x,
                y: bar.y,
                width: bar.width,
                height: 3.min(bar.height),
            },
            0.0,
            accent,
        );
    }

    let pad_x = 12u32.min(bar.width / 4);
    let pad_y = 11u32.min(bar.height / 4);
    let show_nav = bar.width >= 420;
    let nav_offset = if show_nav { NAV_GROUP_W } else { 0 };
    if show_nav {
        let nav_cy = f64::from(bar.y) + f64::from(bar.height) * 0.5;
        let nav_icons = [ChromeIcon::Back, ChromeIcon::Forward, ChromeIcon::Reload];
        for (idx, icon) in nav_icons.into_iter().enumerate() {
            let cx = f64::from(bar.x.saturating_add(20 + (idx as u32) * 26));
            draw_icon(
                painter,
                icon,
                cx,
                nav_cy,
                ICON_SIZE_MD,
                1.6,
                palette.text_muted,
            );
        }
    }

    let right_anchor = if layout.theme_button.width > 0 {
        layout.theme_button.x
    } else if layout.settings_button.width > 0 {
        layout.settings_button.x
    } else {
        layout.layout_toggle_button.x
    };
    let right_limit = right_anchor
        .saturating_sub(10)
        .max(bar.x.saturating_add(pad_x).saturating_add(nav_offset));
    let box_x = bar.x.saturating_add(pad_x).saturating_add(nav_offset);
    let box_rect = PixelRect {
        x: box_x,
        y: bar.y.saturating_add(pad_y),
        width: right_limit.saturating_sub(box_x),
        height: bar.height.saturating_sub(pad_y.saturating_mul(2)),
    };
    let focus_t = interaction.omnibox_focus_t.clamp(0.0, 1.0);
    let border = lerp_rgba(palette.input_border, accent, focus_t);
    let stroke_w = 1.0 + 0.75 * f64::from(focus_t);
    let r = f64::from(OMNIBOX_RADIUS_PX);
    painter.fill_rounded_rect(box_rect, r, palette.input_bg);
    painter.stroke_rounded_rect(box_rect, r, stroke_w, border);

    let tls_ok = state.active_tab().is_some_and(|t| t.tls_secure);
    let shield_color = if tls_ok {
        palette.tls_ok
    } else {
        palette.tls_warn
    };
    if box_rect.width >= 32 {
        draw_icon(
            painter,
            ChromeIcon::Shield,
            f64::from(box_rect.x.saturating_add(16)),
            f64::from(box_rect.y) + f64::from(box_rect.height) * 0.5,
            ICON_SIZE_SM,
            1.6,
            shield_color,
        );
    }

    paint_toolbar_right_buttons(painter, state, layout, palette, accent, interaction);
    box_rect
}

fn paint_toolbar_right_buttons(
    painter: &mut VectorPainter,
    state: &ShellState,
    layout: &ChromeLayout,
    palette: &ChromePalette,
    accent: [u8; 4],
    interaction: &UiInteractionState,
) {
    let theme_icon = match state.theme_mode {
        ThemeMode::Light => ChromeIcon::Moon,
        ThemeMode::Dark | ThemeMode::System => ChromeIcon::Sun,
    };
    paint_icon_button_vector(
        painter,
        layout.theme_button,
        ChromeHitTarget::ThemeToggle,
        theme_icon,
        palette,
        interaction,
    );
    paint_icon_button_vector(
        painter,
        layout.settings_button,
        ChromeHitTarget::SettingsButton,
        ChromeIcon::Settings,
        palette,
        interaction,
    );
    paint_layout_toggle_vector(
        painter,
        state,
        layout.layout_toggle_button,
        palette,
        interaction,
    );
    paint_profile_button_vector(
        painter,
        state,
        layout.profile_button,
        palette,
        accent,
        interaction,
    );
}

fn paint_layout_toggle_vector(
    painter: &mut VectorPainter,
    state: &ShellState,
    rect: PixelRect,
    palette: &ChromePalette,
    interaction: &UiInteractionState,
) {
    if rect.width == 0 || rect.height == 0 {
        return;
    }
    let target = ChromeHitTarget::LayoutToggle;
    let bg = if interaction.is_pressed(&target) {
        palette.press_bg
    } else if interaction.is_hovered(&target) || state.sidebar_mode == SidebarMode::TopTabStrip {
        palette.hover_bg
    } else {
        palette.input_bg
    };
    let r = 10.0;
    painter.fill_rounded_rect(rect, r, bg);
    painter.stroke_rounded_rect(rect, r, 1.0, palette.divider);
    let icon = if state.sidebar_mode == SidebarMode::TopTabStrip {
        ChromeIcon::SplitPane
    } else {
        ChromeIcon::SidebarToggle
    };
    draw_icon(
        painter,
        icon,
        f64::from(rect.x.saturating_add(14)),
        f64::from(rect.y) + f64::from(rect.height) * 0.5,
        ICON_SIZE_SM,
        1.5,
        palette.text_muted,
    );
}

fn paint_profile_button_vector(
    painter: &mut VectorPainter,
    state: &ShellState,
    rect: PixelRect,
    palette: &ChromePalette,
    accent: [u8; 4],
    interaction: &UiInteractionState,
) {
    if rect.width == 0 || rect.height == 0 {
        return;
    }
    let target = ChromeHitTarget::ProfileButton;
    let bg = if interaction.is_pressed(&target) {
        palette.press_bg
    } else if state.profile_switcher.open || interaction.is_hovered(&target) {
        palette.hover_bg
    } else {
        palette.input_bg
    };
    let border = if state.profile_switcher.open {
        accent
    } else {
        palette.divider
    };
    let r = f64::from(rect.height) * 0.5;
    painter.fill_rounded_rect(rect, r, bg);
    painter.stroke_rounded_rect(rect, r, 1.0, border);

    if let Some(profile) = state.active_profile() {
        let badge = top_profile_badge_rect(rect);
        let cx = f64::from(badge.x) + f64::from(badge.width) * 0.5;
        let cy = f64::from(badge.y) + f64::from(badge.height) * 0.5;
        let br = (f64::from(badge.width.min(badge.height)) * 0.5).max(1.0);
        let tint = [
            profile.meta.tint_rgb[0],
            profile.meta.tint_rgb[1],
            profile.meta.tint_rgb[2],
            255,
        ];
        painter.fill_circle(cx, cy, br, tint);
        painter.stroke_circle(cx, cy, br, 1.25, accent);
    }

    draw_icon(
        painter,
        ChromeIcon::ChevronDown,
        f64::from(rect.x.saturating_add(rect.width).saturating_sub(14)),
        f64::from(rect.y) + f64::from(rect.height) * 0.5,
        12.0,
        1.6,
        palette.text_muted,
    );
}

fn draw_omnibox_labels(
    buf: &mut [u8],
    cw: u32,
    ch: u32,
    state: &ShellState,
    layout: &ChromeLayout,
    box_rect: PixelRect,
    palette: &ChromePalette,
) {
    if box_rect.width > 36 {
        let text_x = box_rect.x.saturating_add(30);
        let text_y = box_rect
            .y
            .saturating_add(box_rect.height.saturating_sub(GLYPH_H) / 2);
        let max_w = box_rect
            .x
            .saturating_add(box_rect.width)
            .saturating_sub(text_x)
            .saturating_sub(10);
        draw_text_rgba(
            buf,
            cw,
            ch,
            text_x,
            text_y,
            max_w,
            1,
            palette.text,
            &state.omnibox.text,
        );
    }

    let toggle = layout.layout_toggle_button;
    if toggle.width > 24 && toggle.height > 0 {
        let label = if state.sidebar_mode == SidebarMode::TopTabStrip {
            "TABS"
        } else {
            "SIDE"
        };
        let ty = toggle
            .y
            .saturating_add(toggle.height.saturating_sub(GLYPH_H) / 2);
        draw_text_rgba(
            buf,
            cw,
            ch,
            toggle.x.saturating_add(24),
            ty,
            toggle.width.saturating_sub(28),
            1,
            palette.text,
            label,
        );
    }

    let prof = layout.profile_button;
    if prof.width > 0
        && prof.height > 0
        && let Some(profile) = state.active_profile()
    {
        let badge = top_profile_badge_rect(prof);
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
            &profile.meta.initials,
        );
        let name_x = badge.x.saturating_add(badge.width).saturating_add(8);
        let ty = prof
            .y
            .saturating_add(prof.height.saturating_sub(GLYPH_H) / 2);
        let max_w = prof
            .x
            .saturating_add(prof.width)
            .saturating_sub(name_x)
            .saturating_sub(22);
        draw_text_rgba(
            buf,
            cw,
            ch,
            name_x,
            ty,
            max_w,
            1,
            palette.text,
            &profile.meta.display_name,
        );
    }
}

fn top_profile_badge_rect(rect: PixelRect) -> PixelRect {
    let badge_size = 24u32.min(rect.height.saturating_sub(6));
    PixelRect {
        x: rect.x.saturating_add(5),
        y: rect
            .y
            .saturating_add(rect.height.saturating_sub(badge_size) / 2),
        width: badge_size,
        height: badge_size,
    }
}

fn draw_split_dividers(
    buf: &mut [u8],
    cw: u32,
    ch: u32,
    layout: &ChromeLayout,
    palette: &ChromePalette,
) {
    if layout.panes.len() <= 1 {
        return;
    }
    let c_right = layout.content.x.saturating_add(layout.content.width);
    let c_bottom = layout.content.y.saturating_add(layout.content.height);
    for (_, rect) in &layout.panes {
        let rx = rect.x.saturating_add(rect.width);
        if rx < c_right {
            fill_rect(
                buf,
                cw,
                ch,
                PixelRect {
                    x: rx.saturating_sub(SPLIT_DIVIDER_PX / 2),
                    y: rect.y,
                    width: SPLIT_DIVIDER_PX,
                    height: rect.height,
                },
                palette.divider,
            );
        }
        let by = rect.y.saturating_add(rect.height);
        if by < c_bottom {
            fill_rect(
                buf,
                cw,
                ch,
                PixelRect {
                    x: rect.x,
                    y: by.saturating_sub(SPLIT_DIVIDER_PX / 2),
                    width: rect.width,
                    height: SPLIT_DIVIDER_PX,
                },
                palette.divider,
            );
        }
    }
}
