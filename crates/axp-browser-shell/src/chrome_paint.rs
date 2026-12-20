//! RGBA8 browser chrome and pane compositor routines.

use axp_browser_present::validate_canvas_budget;

use crate::chrome::{ChromeLayout, PixelRect, compute_chrome_layout};
use crate::chrome_font::{GLYPH_H, draw_text_rgba};
use crate::chrome_overlays::{draw_overlays, draw_profile_switcher_popover};
use crate::error::ShellError;
use crate::model::{ShellState, SidebarMode, TabItem, ThemeMode};
use crate::tokens::tokens_for_theme;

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
    let (tls_ok, tls_warn, banner_bg, banner_text) = match theme {
        ThemeMode::Light => (
            [22, 150, 78, 255],
            [188, 120, 24, 255],
            [236, 178, 56, 255],
            [30, 24, 12, 255],
        ),
        ThemeMode::Dark | ThemeMode::System => (
            [56, 198, 118, 255],
            [232, 164, 52, 255],
            [204, 134, 24, 255],
            [24, 18, 8, 255],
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
        divider: t.separator,
        text: t.ink,
        text_muted: t.secondary,
        tls_ok,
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

    draw_sidebar_and_tabs(&mut buf, width, height, state, &layout, &palette, accent);
    draw_omnibox(&mut buf, width, height, state, &layout, &palette, accent);
    if let Some(banner) = layout.takeover_banner {
        draw_takeover_banner(&mut buf, width, height, banner, &palette);
    }

    fill_rect(&mut buf, width, height, layout.content, palette.content_bg);
    if let Some((pw, ph, rgba)) = web_pane {
        blit_web_pane(&mut buf, width, height, layout.content, pw, ph, rgba);
    }
    draw_split_dividers(&mut buf, width, height, &layout, &palette);
    draw_overlays(&mut buf, width, height, state, &layout, &palette, accent);
    draw_profile_switcher_popover(&mut buf, width, height, state, &layout, &palette, accent);

    Ok((layout, buf))
}

fn draw_sidebar_and_tabs(
    buf: &mut [u8],
    cw: u32,
    ch: u32,
    state: &ShellState,
    layout: &ChromeLayout,
    palette: &ChromePalette,
    accent: [u8; 4],
) {
    let container = layout.sidebar.or(layout.top_tab_strip);
    let Some(container_rect) = container else {
        return;
    };
    fill_rect(buf, cw, ch, container_rect, palette.sidebar_bg);
    let is_top_strip = layout.top_tab_strip.is_some();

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
        let bg = if is_active {
            palette.tab_active_bg
        } else {
            palette.tab_bg
        };
        fill_rect(buf, cw, ch, *rect, bg);
        if is_active {
            let stripe = if is_top_strip {
                let h = 3.min(rect.height);
                PixelRect {
                    x: rect.x,
                    y: rect.y.saturating_add(rect.height.saturating_sub(h)),
                    width: rect.width,
                    height: h,
                }
            } else {
                PixelRect {
                    x: rect.x,
                    y: rect.y,
                    width: 3.min(rect.width),
                    height: rect.height,
                }
            };
            fill_rect(buf, cw, ch, stripe, accent);
        }
        draw_tab_label(buf, cw, ch, *rect, tab, is_active, compact, palette);
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_tab_label(
    buf: &mut [u8],
    cw: u32,
    ch: u32,
    rect: PixelRect,
    tab: &TabItem,
    is_active: bool,
    compact: bool,
    palette: &ChromePalette,
) {
    let mut text_x = rect.x.saturating_add(8);
    if tab.agent_active {
        let size = 6.min(rect.height);
        let dot = PixelRect {
            x: text_x,
            y: rect.y.saturating_add(rect.height.saturating_sub(size) / 2),
            width: 6,
            height: size,
        };
        fill_rect(buf, cw, ch, dot, palette.banner_bg);
        text_x = text_x.saturating_add(10);
    } else if tab.is_pinned {
        let size = 4.min(rect.height);
        let pin = PixelRect {
            x: text_x,
            y: rect.y.saturating_add(rect.height.saturating_sub(size) / 2),
            width: 4,
            height: size,
        };
        fill_rect(buf, cw, ch, pin, palette.tls_ok);
        text_x = text_x.saturating_add(8);
    }
    let text_y = rect
        .y
        .saturating_add(rect.height.saturating_sub(GLYPH_H) / 2);
    let max_w = rect
        .x
        .saturating_add(rect.width)
        .saturating_sub(text_x)
        .saturating_sub(4);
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

fn draw_omnibox(
    buf: &mut [u8],
    cw: u32,
    ch: u32,
    state: &ShellState,
    layout: &ChromeLayout,
    palette: &ChromePalette,
    accent: [u8; 4],
) {
    let bar = layout.omnibox;
    if bar.width == 0 || bar.height == 0 {
        return;
    }
    fill_rect(buf, cw, ch, bar, palette.omnibox_bg);
    if state.sidebar_mode == SidebarMode::TopTabStrip {
        let top_accent = PixelRect {
            x: bar.x,
            y: bar.y,
            width: bar.width,
            height: 3.min(bar.height),
        };
        fill_rect(buf, cw, ch, top_accent, accent);
    }
    let bottom_line = PixelRect {
        x: bar.x,
        y: bar.y.saturating_add(bar.height.saturating_sub(1)),
        width: bar.width,
        height: 1,
    };
    fill_rect(buf, cw, ch, bottom_line, palette.divider);

    let pad_x = 12u32.min(bar.width / 4);
    let pad_y = 12u32.min(bar.height / 4);
    let right_limit = layout
        .layout_toggle_button
        .x
        .saturating_sub(8)
        .max(bar.x.saturating_add(pad_x));
    let box_x = bar.x.saturating_add(pad_x);
    let box_rect = PixelRect {
        x: box_x,
        y: bar.y.saturating_add(pad_y),
        width: right_limit.saturating_sub(box_x),
        height: bar.height.saturating_sub(pad_y.saturating_mul(2)),
    };
    let border = if state.omnibox.focused {
        accent
    } else {
        palette.input_border
    };
    fill_rect(buf, cw, ch, box_rect, border);
    let inner = PixelRect {
        x: box_rect.x.saturating_add(1),
        y: box_rect.y.saturating_add(1),
        width: box_rect.width.saturating_sub(2),
        height: box_rect.height.saturating_sub(2),
    };
    fill_rect(buf, cw, ch, inner, palette.input_bg);

    let tls_ok = state.active_tab().is_some_and(|t| t.tls_secure);
    let badge_color = if tls_ok {
        palette.tls_ok
    } else {
        palette.tls_warn
    };
    let badge = PixelRect {
        x: inner.x.saturating_add(8),
        y: inner.y.saturating_add(inner.height.saturating_sub(10) / 2),
        width: 8,
        height: 10.min(inner.height),
    };
    fill_rect(buf, cw, ch, badge, badge_color);

    let text_x = badge.x.saturating_add(badge.width).saturating_add(8);
    let text_y = inner
        .y
        .saturating_add(inner.height.saturating_sub(GLYPH_H) / 2);
    let max_w = inner
        .x
        .saturating_add(inner.width)
        .saturating_sub(text_x)
        .saturating_sub(8);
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

    draw_layout_toggle_button(buf, cw, ch, state, layout.layout_toggle_button, palette);
    draw_profile_button(buf, cw, ch, state, layout.profile_button, palette, accent);
}

fn draw_layout_toggle_button(
    buf: &mut [u8],
    cw: u32,
    ch: u32,
    state: &ShellState,
    rect: PixelRect,
    palette: &ChromePalette,
) {
    if rect.width == 0 || rect.height == 0 {
        return;
    }
    let bg = if state.sidebar_mode == SidebarMode::TopTabStrip {
        palette.hover_bg
    } else {
        palette.input_bg
    };
    fill_rect(buf, cw, ch, rect, bg);
    stroke_rect_border(buf, cw, ch, rect, palette.divider);
    let label = if state.sidebar_mode == SidebarMode::TopTabStrip {
        "TABS"
    } else {
        "SIDE"
    };
    let text_y = rect
        .y
        .saturating_add(rect.height.saturating_sub(GLYPH_H) / 2);
    draw_text_rgba(
        buf,
        cw,
        ch,
        rect.x.saturating_add(10),
        text_y,
        rect.width.saturating_sub(14),
        1,
        palette.text,
        label,
    );
}

fn draw_profile_button(
    buf: &mut [u8],
    cw: u32,
    ch: u32,
    state: &ShellState,
    rect: PixelRect,
    palette: &ChromePalette,
    accent: [u8; 4],
) {
    if rect.width == 0 || rect.height == 0 {
        return;
    }
    let bg = if state.profile_switcher.open {
        palette.hover_bg
    } else {
        palette.input_bg
    };
    let border = if state.profile_switcher.open {
        accent
    } else {
        palette.divider
    };
    fill_rect(buf, cw, ch, rect, bg);
    stroke_rect_border(buf, cw, ch, rect, border);

    let Some(profile) = state.active_profile() else {
        return;
    };
    let badge_size = 24u32.min(rect.height.saturating_sub(6));
    let badge = PixelRect {
        x: rect.x.saturating_add(6),
        y: rect
            .y
            .saturating_add(rect.height.saturating_sub(badge_size) / 2),
        width: badge_size,
        height: badge_size,
    };
    let tint = [
        profile.meta.tint_rgb[0],
        profile.meta.tint_rgb[1],
        profile.meta.tint_rgb[2],
        255,
    ];
    fill_rect(buf, cw, ch, badge, tint);
    stroke_rect_border(buf, cw, ch, badge, accent);
    let badge_text_y = badge
        .y
        .saturating_add(badge.height.saturating_sub(GLYPH_H) / 2);
    draw_text_rgba(
        buf,
        cw,
        ch,
        badge.x.saturating_add(4),
        badge_text_y,
        badge.width.saturating_sub(6),
        1,
        [20, 44, 50, 255],
        &profile.meta.initials,
    );

    let name_x = badge.x.saturating_add(badge.width).saturating_add(8);
    let text_y = rect
        .y
        .saturating_add(rect.height.saturating_sub(GLYPH_H) / 2);
    let max_name_w = rect
        .x
        .saturating_add(rect.width)
        .saturating_sub(name_x)
        .saturating_sub(18);
    draw_text_rgba(
        buf,
        cw,
        ch,
        name_x,
        text_y,
        max_name_w,
        1,
        palette.text,
        &profile.meta.display_name,
    );

    let chevron = if state.profile_switcher.open {
        "^"
    } else {
        "v"
    };
    let chev_x = rect.x.saturating_add(rect.width).saturating_sub(14);
    draw_text_rgba(
        buf,
        cw,
        ch,
        chev_x,
        text_y,
        12,
        1,
        palette.text_muted,
        chevron,
    );
}

fn draw_takeover_banner(
    buf: &mut [u8],
    cw: u32,
    ch: u32,
    banner: PixelRect,
    palette: &ChromePalette,
) {
    fill_rect(buf, cw, ch, banner, palette.banner_bg);
    let text_y = banner
        .y
        .saturating_add(banner.height.saturating_sub(GLYPH_H) / 2);
    let max_w = banner.width.saturating_sub(24);
    draw_text_rgba(
        buf,
        cw,
        ch,
        banner.x.saturating_add(12),
        text_y,
        max_w,
        1,
        palette.banner_text,
        "AGENT ACTIVE - CLICK TO TAKE OVER",
    );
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
            let line = PixelRect {
                x: rx.saturating_sub(SPLIT_DIVIDER_PX / 2),
                y: rect.y,
                width: SPLIT_DIVIDER_PX,
                height: rect.height,
            };
            fill_rect(buf, cw, ch, line, palette.divider);
        }
        let by = rect.y.saturating_add(rect.height);
        if by < c_bottom {
            let line = PixelRect {
                x: rect.x,
                y: by.saturating_sub(SPLIT_DIVIDER_PX / 2),
                width: rect.width,
                height: SPLIT_DIVIDER_PX,
            };
            fill_rect(buf, cw, ch, line, palette.divider);
        }
    }
}

pub(crate) fn stroke_rect_border(buf: &mut [u8], cw: u32, ch: u32, r: PixelRect, color: [u8; 4]) {
    let edges = [
        PixelRect {
            x: r.x,
            y: r.y,
            width: r.width,
            height: 1,
        },
        PixelRect {
            x: r.x,
            y: r.y.saturating_add(r.height.saturating_sub(1)),
            width: r.width,
            height: 1,
        },
        PixelRect {
            x: r.x,
            y: r.y,
            width: 1,
            height: r.height,
        },
        PixelRect {
            x: r.x.saturating_add(r.width.saturating_sub(1)),
            y: r.y,
            width: 1,
            height: r.height,
        },
    ];
    for edge in edges {
        fill_rect(buf, cw, ch, edge, color);
    }
}

pub(crate) fn fill_rect(buf: &mut [u8], cw: u32, ch: u32, rect: PixelRect, color: [u8; 4]) {
    let x0 = rect.x.min(cw);
    let y0 = rect.y.min(ch);
    let x1 = rect.x.saturating_add(rect.width).min(cw);
    let y1 = rect.y.saturating_add(rect.height).min(ch);
    if x0 >= x1 || y0 >= y1 {
        return;
    }
    let cw_usize = cw as usize;
    for y in y0..y1 {
        let row_start = (y as usize).saturating_mul(cw_usize);
        for x in x0..x1 {
            let idx = row_start.saturating_add(x as usize).saturating_mul(4);
            if let Some(dst) = buf.get_mut(idx..idx + 4) {
                dst.copy_from_slice(&color);
            }
        }
    }
}

pub(crate) fn blend_rect(buf: &mut [u8], cw: u32, ch: u32, rect: PixelRect, color: [u8; 4]) {
    let x0 = rect.x.min(cw);
    let y0 = rect.y.min(ch);
    let x1 = rect.x.saturating_add(rect.width).min(cw);
    let y1 = rect.y.saturating_add(rect.height).min(ch);
    if x0 >= x1 || y0 >= y1 {
        return;
    }
    let alpha = u32::from(color[3]);
    let inv = 255u32.saturating_sub(alpha);
    let cw_usize = cw as usize;
    for y in y0..y1 {
        let row_start = (y as usize).saturating_mul(cw_usize);
        for x in x0..x1 {
            let idx = row_start.saturating_add(x as usize).saturating_mul(4);
            if let Some(dst) = buf.get_mut(idx..idx + 4) {
                dst[0] = ((u32::from(color[0]) * alpha + u32::from(dst[0]) * inv) / 255) as u8;
                dst[1] = ((u32::from(color[1]) * alpha + u32::from(dst[1]) * inv) / 255) as u8;
                dst[2] = ((u32::from(color[2]) * alpha + u32::from(dst[2]) * inv) / 255) as u8;
                dst[3] = 255;
            }
        }
    }
}

fn blit_web_pane(
    dst: &mut [u8],
    cw: u32,
    ch: u32,
    content: PixelRect,
    src_w: u32,
    src_h: u32,
    src: &[u8],
) {
    let copy_w = src_w.min(content.width).min(cw.saturating_sub(content.x));
    let copy_h = src_h.min(content.height).min(ch.saturating_sub(content.y));
    if copy_w == 0 || copy_h == 0 {
        return;
    }
    let src_stride = (src_w as usize).saturating_mul(4);
    let dst_stride = (cw as usize).saturating_mul(4);
    let row_bytes = (copy_w as usize).saturating_mul(4);
    for row in 0..copy_h {
        let s_start = (row as usize).saturating_mul(src_stride);
        let s_end = s_start.saturating_add(row_bytes);
        let d_start = (content.y.saturating_add(row) as usize)
            .saturating_mul(dst_stride)
            .saturating_add((content.x as usize).saturating_mul(4));
        let d_end = d_start.saturating_add(row_bytes);
        if let (Some(src_row), Some(dst_row)) =
            (src.get(s_start..s_end), dst.get_mut(d_start..d_end))
        {
            dst_row.copy_from_slice(src_row);
        } else {
            break;
        }
    }
}
