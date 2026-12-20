//! RGBA8 browser chrome and pane compositor routines.

use axp_browser_present::validate_canvas_budget;

use crate::chrome::{ChromeLayout, PixelRect, compute_chrome_layout};
use crate::chrome_font::{GLYPH_H, draw_text_rgba};
use crate::error::ShellError;
use crate::model::{ShellState, SidebarMode, TabItem, ThemeMode};

const SPLIT_DIVIDER_PX: u32 = 2;

#[derive(Debug, Clone, Copy)]
struct ChromePalette {
    bg: [u8; 4],
    sidebar_bg: [u8; 4],
    omnibox_bg: [u8; 4],
    input_bg: [u8; 4],
    input_border: [u8; 4],
    tab_bg: [u8; 4],
    tab_active_bg: [u8; 4],
    divider: [u8; 4],
    text: [u8; 4],
    text_muted: [u8; 4],
    tls_ok: [u8; 4],
    tls_warn: [u8; 4],
    banner_bg: [u8; 4],
    banner_text: [u8; 4],
    content_bg: [u8; 4],
    overlay_bg: [u8; 4],
    overlay_border: [u8; 4],
}

fn resolve_palette(theme: ThemeMode) -> ChromePalette {
    match theme {
        ThemeMode::Light => ChromePalette {
            bg: [238, 241, 245, 255],
            sidebar_bg: [228, 232, 238, 255],
            omnibox_bg: [244, 246, 249, 255],
            input_bg: [255, 255, 255, 255],
            input_border: [198, 206, 218, 255],
            tab_bg: [216, 222, 230, 255],
            tab_active_bg: [255, 255, 255, 255],
            divider: [190, 198, 210, 255],
            text: [24, 30, 40, 255],
            text_muted: [92, 102, 118, 255],
            tls_ok: [22, 150, 78, 255],
            tls_warn: [188, 120, 24, 255],
            banner_bg: [236, 178, 56, 255],
            banner_text: [30, 24, 12, 255],
            content_bg: [250, 251, 252, 255],
            overlay_bg: [255, 255, 255, 236],
            overlay_border: [152, 164, 182, 255],
        },
        ThemeMode::Dark | ThemeMode::System => ChromePalette {
            bg: [18, 21, 27, 255],
            sidebar_bg: [24, 28, 36, 255],
            omnibox_bg: [28, 33, 42, 255],
            input_bg: [16, 19, 25, 255],
            input_border: [58, 66, 82, 255],
            tab_bg: [32, 38, 48, 255],
            tab_active_bg: [48, 56, 72, 255],
            divider: [52, 60, 76, 255],
            text: [232, 236, 244, 255],
            text_muted: [148, 158, 176, 255],
            tls_ok: [56, 198, 118, 255],
            tls_warn: [232, 164, 52, 255],
            banner_bg: [204, 134, 24, 255],
            banner_text: [24, 18, 8, 255],
            content_bg: [14, 16, 21, 255],
            overlay_bg: [28, 33, 44, 232],
            overlay_border: [86, 98, 120, 255],
        },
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
    fill_rect(&mut buf, width, height, layout.accent_rail, accent);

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
    let Some(sidebar) = layout.sidebar else {
        return;
    };
    fill_rect(buf, cw, ch, sidebar, palette.sidebar_bg);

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
            let stripe = PixelRect {
                x: rect.x,
                y: rect.y,
                width: 3.min(rect.width),
                height: rect.height,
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
    let bottom_line = PixelRect {
        x: bar.x,
        y: bar.y.saturating_add(bar.height.saturating_sub(1)),
        width: bar.width,
        height: 1,
    };
    fill_rect(buf, cw, ch, bottom_line, palette.divider);

    let pad_x = 10u32.min(bar.width / 4);
    let pad_y = 6u32.min(bar.height / 4);
    let box_rect = PixelRect {
        x: bar.x.saturating_add(pad_x),
        y: bar.y.saturating_add(pad_y),
        width: bar.width.saturating_sub(pad_x.saturating_mul(2)),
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

fn draw_overlays(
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
    if state.devtools.open {
        let h = 180u32.min(c.height / 2).max(28.min(c.height));
        let card = PixelRect {
            x: c.x,
            y: c.y.saturating_add(c.height).saturating_sub(h),
            width: c.width,
            height: h,
        };
        let label = format!("DEVTOOLS: {:?}", state.devtools.active_tab);
        draw_overlay_card(buf, cw, ch, card, &label, palette, accent);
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

fn stroke_rect_border(buf: &mut [u8], cw: u32, ch: u32, r: PixelRect, color: [u8; 4]) {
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

fn fill_rect(buf: &mut [u8], cw: u32, ch: u32, rect: PixelRect, color: [u8; 4]) {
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

fn blend_rect(buf: &mut [u8], cw: u32, ch: u32, rect: PixelRect, color: [u8; 4]) {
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
