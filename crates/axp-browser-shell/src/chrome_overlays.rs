//! Overlay and DevTools dock painters for browser chrome.

use crate::chrome::{ChromeLayout, PixelRect};
use crate::chrome_font::{GLYPH_H, draw_text_rgba_scaled};
use crate::chrome_font_vector::{ChromeFont, draw_text_styled, measure_text_styled};
use crate::chrome_icons::{ChromeIcon, draw_icon};
use crate::chrome_paint::ChromePalette;
use crate::chrome_vector::{VectorPainter, clamp_scale_factor, fill_rect, scale_rect, scale_u32};
use crate::devtools::{DevToolsState, DevToolsTab};
use crate::interaction::UiInteractionState;
use crate::model::ShellState;
use crate::tokens::{ICON_STROKE_PX, POPOVER_RADIUS_PX, RADIUS_CONTROL_PX, RADIUS_PANEL_PX};

pub(crate) const SEARCH_INPUT_RADIUS: f64 = 10.0;

/// Shared rendering context for chrome overlay and popover painters.
pub(crate) struct OverlayPaintCtx<'a> {
    pub(crate) state: &'a ShellState,
    pub(crate) layout: &'a ChromeLayout,
    pub(crate) palette: &'a ChromePalette,
    pub(crate) accent: [u8; 4],
    pub(crate) interaction: &'a UiInteractionState,
    pub(crate) scale: f32,
}

pub(crate) fn draw_overlays(buf: &mut [u8], cw: u32, ch: u32, ctx: &OverlayPaintCtx<'_>) {
    let state = ctx.state;
    let layout = ctx.layout;
    let palette = ctx.palette;
    let accent = ctx.accent;
    let interaction = ctx.interaction;
    let c = layout.content;
    let s = clamp_scale_factor(ctx.scale);
    if c.width == 0 || c.height == 0 {
        return;
    }
    if state.find_bar.open {
        crate::chrome_find_bar::draw_find_bar_and_highlights(
            buf, cw, ch, state, c, palette, accent, s,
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
            s,
        );
    }
    if state.command_palette.open {
        draw_command_palette(buf, cw, ch, c, state, palette, accent, s);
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
            layout.window_w,
            layout.window_h,
            s,
        );
    }
    if state.context_menu.open {
        crate::context_menu::draw_context_menu_scaled(
            buf,
            cw,
            ch,
            &state.context_menu,
            state.theme_mode,
            accent,
            s,
        );
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_command_palette(
    buf: &mut [u8],
    cw: u32,
    ch: u32,
    content: PixelRect,
    state: &ShellState,
    palette: &ChromePalette,
    accent: [u8; 4],
    s: f32,
) {
    let entries = state.command_palette.matching_entries(state);
    let visible_count = entries.len().min(6);
    let (header_h, row_h, footer_h) = (44u32, 37u32, 26u32);
    let desired_h = 16 + header_h + (visible_count as u32) * row_h + footer_h;
    let pct_w = (content.width.saturating_mul(76) / 100).max(1);
    let w = 680u32
        .min(pct_w)
        .min(content.width.saturating_sub(16).max(1));
    let h = desired_h.min(content.height.saturating_sub(16).max(1));
    let card = PixelRect {
        x: content
            .x
            .saturating_add((content.width.saturating_sub(w)) / 2),
        y: content
            .y
            .saturating_add(12.min(content.height.saturating_sub(h))),
        width: w,
        height: h,
    };
    let search = PixelRect {
        x: card.x.saturating_add(8),
        y: card.y.saturating_add(8),
        width: card.width.saturating_sub(16),
        height: header_h.min(card.height.saturating_sub(16)),
    };
    let selected_idx = state
        .command_palette
        .selected_index
        .min(visible_count.saturating_sub(1));
    let panel_r = f64::from(RADIUS_PANEL_PX);
    let row_r = f64::from(RADIUS_CONTROL_PX);

    let mut painter = VectorPainter::new(cw, ch);
    painter.set_scale(s);
    painter.draw_shadow_stack(card, panel_r, 1.0);
    painter.fill_rounded_rect(card, panel_r, palette.overlay_bg);
    painter.stroke_rounded_rect(card, panel_r, 1.25, accent);
    draw_icon(
        &mut painter,
        ChromeIcon::Search,
        f64::from(search.x.saturating_add(14)),
        f64::from(search.y) + f64::from(search.height) * 0.5,
        16.0,
        f64::from(ICON_STROKE_PX),
        palette.text_muted,
    );
    let divider_y = search.y.saturating_add(search.height);
    painter.fill_rounded_rect(
        PixelRect {
            x: search.x,
            y: divider_y,
            width: search.width,
            height: 1,
        },
        0.0,
        palette.divider,
    );
    for idx in 0..visible_count {
        let ry = divider_y
            .saturating_add(4)
            .saturating_add((idx as u32) * row_h);
        if ry.saturating_add(row_h) > card.y.saturating_add(card.height).saturating_sub(footer_h) {
            break;
        }
        if idx == selected_idx {
            painter.fill_rounded_rect(
                PixelRect {
                    x: card.x.saturating_add(8),
                    y: ry,
                    width: card.width.saturating_sub(16),
                    height: row_h.saturating_sub(2),
                },
                row_r,
                palette.tint,
            );
        }
    }
    painter.render_into_rgba(buf, cw, ch);
    draw_command_palette_labels(
        buf,
        cw,
        ch,
        card,
        search,
        divider_y,
        row_h,
        footer_h,
        selected_idx,
        &entries[..visible_count],
        &state.command_palette.query,
        palette,
        accent,
        s,
    );
}

#[allow(clippy::too_many_arguments)]
fn draw_command_palette_labels(
    buf: &mut [u8],
    cw: u32,
    ch: u32,
    card: PixelRect,
    search: PixelRect,
    divider_y: u32,
    row_h: u32,
    footer_h: u32,
    selected_idx: usize,
    entries: &[crate::palette::PaletteEntry],
    query: &str,
    palette: &ChromePalette,
    accent: [u8; 4],
    s: f32,
) {
    let label = if query.is_empty() {
        "Search commands or tabs..."
    } else {
        query
    };
    let color = if query.is_empty() {
        palette.text_muted
    } else {
        palette.text
    };
    let ty = search
        .y
        .saturating_add(search.height.saturating_sub(GLYPH_H) / 2);
    draw_text_rgba_scaled(
        buf,
        cw,
        ch,
        scale_u32(search.x.saturating_add(30), s),
        scale_u32(ty, s),
        scale_u32(search.width.saturating_sub(40), s),
        s,
        color,
        label,
    );
    let bottom_limit = card.y.saturating_add(card.height).saturating_sub(footer_h);
    for (idx, entry) in entries.iter().enumerate() {
        let ry = divider_y
            .saturating_add(4)
            .saturating_add((idx as u32) * row_h);
        if ry.saturating_add(row_h) > bottom_limit {
            break;
        }
        let text_y = ry.saturating_add(row_h.saturating_sub(GLYPH_H) / 2);
        let row_color = if idx == selected_idx {
            accent
        } else {
            palette.text
        };
        draw_text_rgba_scaled(
            buf,
            cw,
            ch,
            scale_u32(card.x.saturating_add(18), s),
            scale_u32(text_y, s),
            scale_u32(card.width.saturating_sub(160), s),
            s,
            row_color,
            &entry.label,
        );
        if !entry.detail.is_empty() && card.width >= 260 {
            draw_text_rgba_scaled(
                buf,
                cw,
                ch,
                scale_u32(card.x.saturating_add(card.width).saturating_sub(136), s),
                scale_u32(text_y, s),
                scale_u32(118, s),
                s,
                palette.text_muted,
                &entry.detail,
            );
        }
    }
    let fy = bottom_limit.saturating_add(footer_h.saturating_sub(GLYPH_H) / 2);
    draw_text_rgba_scaled(
        buf,
        cw,
        ch,
        scale_u32(card.x.saturating_add(16), s),
        scale_u32(fy, s),
        scale_u32(card.width.saturating_sub(32), s),
        s,
        palette.text_muted,
        "Up/Down Select · Enter Open · Esc Close",
    );
}

const DEVTOOLS_HEADER_H: u32 = 34;
const DEVTOOLS_FOOTER_H: u32 = 24;
const DEVTOOLS_ROW_H: u32 = 22;

struct SyntaxColors {
    bracket: [u8; 4],
    tag: [u8; 4],
    attr: [u8; 4],
    val: [u8; 4],
    prop: [u8; 4],
    swatch: [u8; 4],
}

fn syntax_colors(palette: &ChromePalette, accent: [u8; 4]) -> SyntaxColors {
    let c = palette.content_bg;
    let lum = (u32::from(c[0]) * 299 + u32::from(c[1]) * 587 + u32::from(c[2]) * 114) / 1000;
    if lum < 128 {
        SyntaxColors {
            bracket: [132, 150, 164, 255],
            tag: accent,
            attr: [208, 174, 255, 255],
            val: [134, 214, 176, 255],
            prop: [136, 186, 255, 255],
            swatch: [235, 242, 246, 255],
        }
    } else {
        SyntaxColors {
            bracket: [110, 130, 144, 255],
            tag: accent,
            attr: [99, 68, 176, 255],
            val: [18, 128, 86, 255],
            prop: [39, 93, 188, 255],
            swatch: [23, 45, 57, 255],
        }
    }
}

fn devtools_tab_title(tab: DevToolsTab) -> &'static str {
    match tab {
        DevToolsTab::Dom => "Elements",
        DevToolsTab::Css => "Styles",
        DevToolsTab::Network => "Network",
        DevToolsTab::Console => "Console",
        DevToolsTab::Sources => "Sources",
        DevToolsTab::Performance => "Performance",
        DevToolsTab::Storage => "Storage",
        DevToolsTab::AxpSemantic => "AXP",
    }
}

fn hline(buf: &mut [u8], cw: u32, ch: u32, rect: PixelRect, color: [u8; 4], s: f32) {
    fill_rect(
        buf,
        cw,
        ch,
        scale_rect(PixelRect { height: 1, ..rect }, s),
        color,
    );
}

fn vline(buf: &mut [u8], cw: u32, ch: u32, rect: PixelRect, color: [u8; 4], s: f32) {
    fill_rect(
        buf,
        cw,
        ch,
        scale_rect(PixelRect { width: 1, ..rect }, s),
        color,
    );
}

fn measure_logical(font_px: f32, font: ChromeFont, text: &str, s: f32) -> u32 {
    (measure_text_styled(font_px * s, font, text) as f32 / s).ceil() as u32
}

#[allow(clippy::too_many_arguments)]
fn draw_span(
    buf: &mut [u8],
    cw: u32,
    ch: u32,
    x: u32,
    y: u32,
    max_x: u32,
    font_px: f32,
    font: ChromeFont,
    color: [u8; 4],
    text: &str,
    s: f32,
) -> u32 {
    if text.is_empty() || x >= max_x {
        return x;
    }
    draw_text_styled(
        buf,
        cw,
        ch,
        scale_u32(x, s),
        scale_u32(y, s),
        scale_u32(max_x.saturating_sub(x), s),
        font_px * s,
        font,
        color,
        text,
    );
    x.saturating_add(measure_logical(font_px, font, text, s))
        .min(max_x)
}

struct CanvasCtx<'a> {
    buf: &'a mut [u8],
    cw: u32,
    ch: u32,
    s: f32,
}

#[derive(Clone, Copy)]
struct SpanStyle {
    font_px: f32,
    font: ChromeFont,
    color: [u8; 4],
}

impl CanvasCtx<'_> {
    fn span(&mut self, x: u32, y: u32, max_x: u32, style: SpanStyle, text: &str) -> u32 {
        draw_span(
            self.buf,
            self.cw,
            self.ch,
            x,
            y,
            max_x,
            style.font_px,
            style.font,
            style.color,
            text,
            self.s,
        )
    }
}

fn draw_devtools_header_icons(
    canvas: &mut CanvasCtx<'_>,
    dock: PixelRect,
    tab_bar_h: u32,
    active_tab: DevToolsTab,
    palette: &ChromePalette,
    accent: [u8; 4],
) {
    let header_rect = PixelRect {
        height: tab_bar_h,
        ..dock
    };
    let mut vp = VectorPainter::new(canvas.cw, canvas.ch);
    vp.set_scale(canvas.s);
    vp.fill_rect_alpha(dock, palette.omnibox_bg);
    vp.fill_rect_alpha(header_rect, palette.bg);
    // Left toolbar icons + right utility icons inside the 34px header bar.
    let cy = f64::from(dock.y) + f64::from(tab_bar_h) * 0.5;
    let stroke = f64::from(ICON_STROKE_PX);
    if dock.width >= 160 {
        let pick_col = if active_tab == DevToolsTab::Dom {
            accent
        } else {
            palette.text_muted
        };
        let lx = f64::from(dock.x.saturating_add(18));
        draw_icon(
            &mut vp,
            ChromeIcon::Crosshair,
            lx,
            cy,
            14.5,
            stroke,
            pick_col,
        );
        let sx = f64::from(dock.x.saturating_add(44));
        draw_icon(
            &mut vp,
            ChromeIcon::Smartphone,
            sx,
            cy,
            14.5,
            stroke,
            palette.text_muted,
        );
    }
    if dock.width >= 300 {
        let right = dock.x.saturating_add(dock.width);
        for (icon, offset) in [
            (ChromeIcon::Terminal, 76),
            (ChromeIcon::Settings, 48),
            (ChromeIcon::Close, 20),
        ] {
            let rx = f64::from(right.saturating_sub(offset));
            draw_icon(&mut vp, icon, rx, cy, 14.0, stroke, palette.text_muted);
        }
    }
    vp.render_into_rgba(canvas.buf, canvas.cw, canvas.ch);
}

fn draw_devtools_header_tabs(
    canvas: &mut CanvasCtx<'_>,
    header: PixelRect,
    tab_rects: &[(DevToolsTab, PixelRect)],
    active_tab: DevToolsTab,
    palette: &ChromePalette,
    accent: [u8; 4],
) {
    let show_right = header.width >= 300;
    let tabs_right = header
        .x
        .saturating_add(header.width)
        .saturating_sub(if show_right { 96 } else { 8 });
    let mut tx = header.x.saturating_add(74);
    let ty = header
        .y
        .saturating_add(header.height.saturating_sub(13) / 2);
    let s = canvas.s;
    for (tab, _) in tab_rects {
        let label = devtools_tab_title(*tab);
        let tw = measure_logical(12.5, ChromeFont::Medium, label, s);
        let slot_w = tw.saturating_add(18);
        if tx.saturating_add(tw) > tabs_right {
            break;
        }
        let is_active = *tab == active_tab;
        let color = if is_active {
            accent
        } else {
            palette.text_muted
        };
        draw_text_styled(
            canvas.buf,
            canvas.cw,
            canvas.ch,
            scale_u32(tx.saturating_add(9), s),
            scale_u32(ty, s),
            scale_u32(tw.saturating_add(2), s),
            12.5 * s,
            ChromeFont::Medium,
            color,
            label,
        );
        if is_active {
            let bar = PixelRect {
                x: tx.saturating_add(4),
                y: header.y.saturating_add(header.height.saturating_sub(2)),
                width: slot_w.saturating_sub(8),
                height: 2,
            };
            fill_rect(canvas.buf, canvas.cw, canvas.ch, scale_rect(bar, s), accent);
        }
        tx = tx.saturating_add(slot_w);
    }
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
    s: f32,
) {
    if dock.width == 0 || dock.height == 0 {
        return;
    }
    let tab_bar_h = DEVTOOLS_HEADER_H.min(dock.height);
    let header_rect = PixelRect {
        height: tab_bar_h,
        ..dock
    };
    let mut canvas = CanvasCtx { buf, cw, ch, s };
    draw_devtools_header_icons(
        &mut canvas,
        dock,
        tab_bar_h,
        devtools.active_tab,
        palette,
        accent,
    );
    let top_line = PixelRect { height: 1, ..dock };
    hline(canvas.buf, cw, ch, top_line, palette.divider, s);
    let bot_line = PixelRect {
        y: dock.y.saturating_add(tab_bar_h.saturating_sub(1)),
        height: 1,
        ..dock
    };
    hline(canvas.buf, cw, ch, bot_line, palette.divider, s);
    if dock.width >= 160 {
        let sep = PixelRect {
            x: dock.x.saturating_add(62),
            y: dock.y.saturating_add(8),
            width: 1,
            height: tab_bar_h.saturating_sub(16),
        };
        vline(canvas.buf, cw, ch, sep, palette.divider, s);
    }
    draw_devtools_header_tabs(
        &mut canvas,
        header_rect,
        tab_rects,
        devtools.active_tab,
        palette,
        accent,
    );
    draw_devtools_body(buf, cw, ch, dock, tab_bar_h, devtools, palette, accent, s);
}

#[allow(clippy::too_many_arguments)]
fn draw_devtools_body(
    buf: &mut [u8],
    cw: u32,
    ch: u32,
    dock: PixelRect,
    tab_bar_h: u32,
    devtools: &DevToolsState,
    palette: &ChromePalette,
    accent: [u8; 4],
    s: f32,
) {
    let body_y = dock.y.saturating_add(tab_bar_h);
    let footer_h = DEVTOOLS_FOOTER_H.min(dock.height.saturating_sub(tab_bar_h));
    let footer_y = dock.y.saturating_add(dock.height).saturating_sub(footer_h);
    let syn = syntax_colors(palette, accent);

    if footer_y > body_y {
        let body_h = footer_y.saturating_sub(body_y);
        if devtools.active_tab == DevToolsTab::Dom && dock.width >= 520 {
            let split_x = dock.x.saturating_add((dock.width.saturating_mul(62)) / 100);
            draw_dom_tree_pane(
                buf,
                cw,
                ch,
                PixelRect {
                    x: dock.x,
                    y: body_y,
                    width: split_x.saturating_sub(dock.x),
                    height: body_h,
                },
                devtools,
                palette,
                accent,
                &syn,
                s,
            );
            vline(
                buf,
                cw,
                ch,
                PixelRect {
                    x: split_x,
                    y: body_y,
                    width: 1,
                    height: body_h,
                },
                palette.divider,
                s,
            );
            let rx = split_x.saturating_add(1);
            draw_styles_pane(
                buf,
                cw,
                ch,
                PixelRect {
                    x: rx,
                    y: body_y,
                    width: dock.x.saturating_add(dock.width).saturating_sub(rx),
                    height: body_h,
                },
                devtools,
                palette,
                accent,
                &syn,
                s,
            );
        } else if devtools.active_tab == DevToolsTab::Dom {
            draw_dom_tree_pane(
                buf,
                cw,
                ch,
                PixelRect {
                    x: dock.x,
                    y: body_y,
                    width: dock.width,
                    height: body_h,
                },
                devtools,
                palette,
                accent,
                &syn,
                s,
            );
        } else {
            draw_devtools_generic_rows(
                buf,
                cw,
                ch,
                PixelRect {
                    x: dock.x,
                    y: body_y,
                    width: dock.width,
                    height: body_h,
                },
                devtools,
                palette,
                s,
            );
        }
    }
    if footer_h >= 16 {
        draw_devtools_footer(
            buf, cw, ch, dock, footer_y, footer_h, devtools, palette, accent, &syn, s,
        );
    }
}

fn draw_dom_attr_tokens(
    canvas: &mut CanvasCtx<'_>,
    pos: (u32, u32, u32),
    node: &axp_browser_proto::DevToolsDomNode,
    palette: &ChromePalette,
    syn: &SyntaxColors,
) {
    let (mut x, ty, max_x) = pos;
    let bracket = SpanStyle {
        font_px: 12.0,
        font: ChromeFont::Mono,
        color: syn.bracket,
    };
    let tag = SpanStyle {
        font_px: 12.0,
        font: ChromeFont::Mono,
        color: syn.tag,
    };
    let attr_st = SpanStyle {
        font_px: 12.0,
        font: ChromeFont::Mono,
        color: syn.attr,
    };
    let val_st = SpanStyle {
        font_px: 12.0,
        font: ChromeFont::Mono,
        color: syn.val,
    };
    let text_st = SpanStyle {
        font_px: 12.0,
        font: ChromeFont::Mono,
        color: palette.text,
    };
    let preview = node.text_preview.trim();
    if let Some((attr, val)) = preview.split_once('=').filter(|(k, _)| !k.contains(' ')) {
        x = canvas.span(x, ty, max_x, attr_st, &format!(" {attr}"));
        x = canvas.span(x, ty, max_x, bracket, "=");
        x = canvas.span(x, ty, max_x, val_st, val);
        let _ = canvas.span(x, ty, max_x, bracket, ">");
    } else if !preview.is_empty() {
        x = canvas.span(x, ty, max_x, bracket, ">");
        x = canvas.span(x, ty, max_x, text_st, preview);
        x = canvas.span(x, ty, max_x, bracket, "</");
        x = canvas.span(x, ty, max_x, tag, &node.tag);
        let _ = canvas.span(x, ty, max_x, bracket, ">");
    } else {
        let _ = canvas.span(x, ty, max_x, bracket, ">");
    }
}

fn draw_dom_node_row(
    canvas: &mut CanvasCtx<'_>,
    row: (u32, u32, u32),
    node: &axp_browser_proto::DevToolsDomNode,
    palette: &ChromePalette,
    syn: &SyntaxColors,
) {
    let (pane_x, row_y, max_x) = row;
    let ty = row_y.saturating_add(DEVTOOLS_ROW_H.saturating_sub(12) / 2);
    let indent = u32::from(node.depth.min(8)).saturating_mul(16);
    let mut x = pane_x.saturating_add(28).saturating_add(indent);
    let bracket = SpanStyle {
        font_px: 12.0,
        font: ChromeFont::Mono,
        color: syn.bracket,
    };
    let tag = SpanStyle {
        font_px: 12.0,
        font: ChromeFont::MonoMedium,
        color: syn.tag,
    };
    x = canvas.span(x, ty, max_x, bracket, "<");
    x = canvas.span(x, ty, max_x, tag, &node.tag);
    draw_dom_attr_tokens(canvas, (x, ty, max_x), node, palette, syn);
}

#[allow(clippy::too_many_arguments)]
fn draw_dom_tree_pane(
    buf: &mut [u8],
    cw: u32,
    ch: u32,
    pane: PixelRect,
    devtools: &DevToolsState,
    palette: &ChromePalette,
    accent: [u8; 4],
    syn: &SyntaxColors,
    s: f32,
) {
    let nodes = &devtools.snapshot.dom;
    let max_visible =
        usize::try_from((pane.height.saturating_sub(6) / DEVTOOLS_ROW_H).max(1)).unwrap_or(1);
    let start = devtools.scroll_offset.min(nodes.len().saturating_sub(1));
    let selected_idx = nodes.len().saturating_sub(1);
    let max_x = pane.x.saturating_add(pane.width).saturating_sub(10);
    let pane_bottom = pane.y.saturating_add(pane.height);

    let mut chevrons = VectorPainter::new(cw, ch);
    chevrons.set_scale(s);
    for (vis_i, node) in nodes.iter().enumerate().skip(start).take(max_visible) {
        let row_y = pane
            .y
            .saturating_add(4)
            .saturating_add(((vis_i - start) as u32).saturating_mul(DEVTOOLS_ROW_H));
        if row_y.saturating_add(DEVTOOLS_ROW_H) > pane_bottom {
            break;
        }
        if vis_i == selected_idx {
            let row_rect = PixelRect {
                x: pane.x,
                y: row_y,
                width: pane.width,
                height: DEVTOOLS_ROW_H,
            };
            chevrons.fill_rect_alpha(row_rect, palette.tint);
            chevrons.fill_rect_alpha(
                PixelRect {
                    width: 2,
                    ..row_rect
                },
                accent,
            );
        }
        let has_children = nodes.get(vis_i + 1).is_some_and(|n| n.depth > node.depth);
        if has_children {
            let indent = u32::from(node.depth.min(8)).saturating_mul(16);
            let cx = f64::from(pane.x.saturating_add(16).saturating_add(indent));
            let cy = f64::from(row_y) + f64::from(DEVTOOLS_ROW_H) * 0.5;
            draw_icon(
                &mut chevrons,
                ChromeIcon::ChevronDown,
                cx,
                cy,
                11.0,
                1.5,
                palette.text_muted,
            );
        }
    }
    chevrons.render_into_rgba(buf, cw, ch);

    let mut canvas = CanvasCtx { buf, cw, ch, s };
    for (vis_i, node) in nodes.iter().enumerate().skip(start).take(max_visible) {
        let row_y = pane
            .y
            .saturating_add(4)
            .saturating_add(((vis_i - start) as u32).saturating_mul(DEVTOOLS_ROW_H));
        if row_y.saturating_add(DEVTOOLS_ROW_H) > pane_bottom {
            break;
        }
        draw_dom_node_row(&mut canvas, (pane.x, row_y, max_x), node, palette, syn);
    }
}

fn draw_styles_subtabs(
    canvas: &mut CanvasCtx<'_>,
    pane: PixelRect,
    sub_h: u32,
    palette: &ChromePalette,
    accent: [u8; 4],
) {
    let s = canvas.s;
    let bar = PixelRect {
        height: sub_h,
        ..pane
    };
    fill_rect(
        canvas.buf,
        canvas.cw,
        canvas.ch,
        scale_rect(bar, s),
        palette.bg,
    );
    let div = PixelRect {
        y: pane.y.saturating_add(sub_h.saturating_sub(1)),
        height: 1,
        ..pane
    };
    hline(canvas.buf, canvas.cw, canvas.ch, div, palette.divider, s);

    let max_x = pane.x.saturating_add(pane.width).saturating_sub(10);
    let mut sx = pane.x.saturating_add(12);
    let sy = pane.y.saturating_add(sub_h.saturating_sub(12) / 2);
    for (idx, tab_lbl) in ["Styles", "Computed", "Layout", "AXP"].iter().enumerate() {
        let tw = measure_logical(11.5, ChromeFont::Medium, tab_lbl, s);
        if sx.saturating_add(tw) > max_x {
            break;
        }
        let active = idx == 0;
        let col = if active { accent } else { palette.text_muted };
        let font = if active {
            ChromeFont::Medium
        } else {
            ChromeFont::Regular
        };
        draw_text_styled(
            canvas.buf,
            canvas.cw,
            canvas.ch,
            scale_u32(sx, s),
            scale_u32(sy, s),
            scale_u32(tw.saturating_add(2), s),
            11.5 * s,
            font,
            col,
            tab_lbl,
        );
        if active {
            let line = PixelRect {
                x: sx,
                y: pane.y.saturating_add(sub_h.saturating_sub(2)),
                width: tw,
                height: 2,
            };
            fill_rect(
                canvas.buf,
                canvas.cw,
                canvas.ch,
                scale_rect(line, s),
                accent,
            );
        }
        sx = sx.saturating_add(tw.saturating_add(16));
    }
}

fn draw_styles_rule_decls(
    canvas: &mut CanvasCtx<'_>,
    bounds: (u32, u32, u32, u32),
    sel_tag: &str,
    palette: &ChromePalette,
    syn: &SyntaxColors,
) {
    let (rx, mut ry, max_x, bottom) = bounds;
    let s = canvas.s;
    let prop_st = SpanStyle {
        font_px: 11.5,
        font: ChromeFont::Mono,
        color: syn.prop,
    };
    let bracket_st = SpanStyle {
        font_px: 11.5,
        font: ChromeFont::Mono,
        color: syn.bracket,
    };
    let val_st = SpanStyle {
        font_px: 11.5,
        font: ChromeFont::Mono,
        color: palette.text,
    };
    let decls: &[(&str, &str, bool)] = if sel_tag == "h1" {
        &[
            ("font-size", "32px", false),
            ("font-weight", "700", false),
            ("line-height", "1.15", false),
            ("color", "var(--ink)", true),
        ]
    } else {
        &[
            ("display", "block", false),
            ("margin", "0", false),
            ("color", "var(--ink)", true),
        ]
    };
    for (prop, val, is_color) in decls {
        if ry.saturating_add(14) > bottom {
            break;
        }
        let mut dx = canvas.span(rx.saturating_add(14), ry, max_x, prop_st, prop);
        dx = canvas.span(dx, ry, max_x, bracket_st, ": ");
        if *is_color && dx.saturating_add(14) < max_x {
            let outer = PixelRect {
                x: dx,
                y: ry.saturating_add(1),
                width: 11,
                height: 11,
            };
            fill_rect(
                canvas.buf,
                canvas.cw,
                canvas.ch,
                scale_rect(outer, s),
                palette.divider,
            );
            let inner = PixelRect {
                x: dx.saturating_add(1),
                y: ry.saturating_add(2),
                width: 9,
                height: 9,
            };
            fill_rect(
                canvas.buf,
                canvas.cw,
                canvas.ch,
                scale_rect(inner, s),
                syn.swatch,
            );
            dx = dx.saturating_add(15);
        }
        dx = canvas.span(dx, ry, max_x, val_st, val);
        let _ = canvas.span(dx, ry, max_x, bracket_st, ";");
        ry = ry.saturating_add(16);
    }
    if ry.saturating_add(12) <= bottom {
        let _ = canvas.span(rx, ry, max_x, bracket_st, "}");
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_styles_pane(
    buf: &mut [u8],
    cw: u32,
    ch: u32,
    pane: PixelRect,
    devtools: &DevToolsState,
    palette: &ChromePalette,
    accent: [u8; 4],
    syn: &SyntaxColors,
    s: f32,
) {
    let sub_h = 28u32.min(pane.height);
    let mut canvas = CanvasCtx { buf, cw, ch, s };
    draw_styles_subtabs(&mut canvas, pane, sub_h, palette, accent);

    let max_x = pane.x.saturating_add(pane.width).saturating_sub(10);
    let sel_tag = devtools
        .snapshot
        .dom
        .last()
        .map_or("h1", |n| n.tag.as_str());
    let selector = if sel_tag == "h1" {
        "h1.hero-title"
    } else {
        sel_tag
    };
    let ry = pane.y.saturating_add(sub_h).saturating_add(8);
    let bottom = pane.y.saturating_add(pane.height).saturating_sub(4);
    if ry.saturating_add(14) > bottom {
        return;
    }
    let rx = pane.x.saturating_add(12);
    let tag_st = SpanStyle {
        font_px: 11.5,
        font: ChromeFont::MonoMedium,
        color: syn.tag,
    };
    let br_st = SpanStyle {
        font_px: 11.5,
        font: ChromeFont::Mono,
        color: syn.bracket,
    };
    let nx = canvas.span(rx, ry, max_x, tag_st, selector);
    let _ = canvas.span(nx, ry, max_x, br_st, " {");
    let src_w = measure_logical(11.0, ChromeFont::Mono, "styles.css:42", s);
    if max_x > nx.saturating_add(src_w).saturating_add(8) {
        draw_text_styled(
            canvas.buf,
            cw,
            ch,
            scale_u32(max_x.saturating_sub(src_w), s),
            scale_u32(ry, s),
            scale_u32(src_w.saturating_add(2), s),
            11.0 * s,
            ChromeFont::Mono,
            syn.prop,
            "styles.css:42",
        );
    }
    let decl_bounds = (rx, ry.saturating_add(16), max_x, bottom);
    draw_styles_rule_decls(&mut canvas, decl_bounds, sel_tag, palette, syn);
}

#[allow(clippy::too_many_arguments)]
fn draw_devtools_generic_rows(
    buf: &mut [u8],
    cw: u32,
    ch: u32,
    pane: PixelRect,
    devtools: &DevToolsState,
    palette: &ChromePalette,
    s: f32,
) {
    let max_visible =
        usize::try_from((pane.height.saturating_sub(6) / DEVTOOLS_ROW_H).max(1)).unwrap_or(1);
    let rows = devtools.visible_rows_for_active_tab();
    let start = devtools.scroll_offset.min(rows.len().saturating_sub(1));
    let max_x = pane.x.saturating_add(pane.width).saturating_sub(10);
    for (idx, line) in rows.iter().skip(start).take(max_visible).enumerate() {
        let ry = pane
            .y
            .saturating_add(4)
            .saturating_add((idx as u32).saturating_mul(DEVTOOLS_ROW_H));
        if ry.saturating_add(DEVTOOLS_ROW_H) > pane.y.saturating_add(pane.height) {
            break;
        }
        let ty = ry.saturating_add(DEVTOOLS_ROW_H.saturating_sub(12) / 2);
        let _ = draw_span(
            buf,
            cw,
            ch,
            pane.x.saturating_add(12),
            ty,
            max_x,
            12.0,
            ChromeFont::Mono,
            palette.text,
            line,
            s,
        );
    }
}

fn draw_devtools_breadcrumbs(
    canvas: &mut CanvasCtx<'_>,
    bounds: (u32, u32, u32),
    devtools: &DevToolsState,
    palette: &ChromePalette,
    accent: [u8; 4],
    syn: &SyntaxColors,
) {
    let (mut bx, ty, max_left) = bounds;
    let br_st = SpanStyle {
        font_px: 11.5,
        font: ChromeFont::Mono,
        color: syn.bracket,
    };
    let muted_st = SpanStyle {
        font_px: 11.5,
        font: ChromeFont::Mono,
        color: palette.text_muted,
    };
    if devtools.active_tab == DevToolsTab::Dom {
        let count = devtools.snapshot.dom.len();
        for (idx, node) in devtools.snapshot.dom.iter().enumerate() {
            if idx > 0 {
                bx = canvas.span(bx, ty, max_left, br_st, " › ");
            }
            let crumb = node
                .text_preview
                .strip_prefix("class=\"")
                .and_then(|rest| rest.strip_suffix('"'))
                .map_or_else(|| node.tag.clone(), |cls| format!("{}.{cls}", node.tag));
            let st = if idx + 1 == count {
                SpanStyle {
                    font_px: 11.5,
                    font: ChromeFont::MonoMedium,
                    color: accent,
                }
            } else {
                muted_st
            };
            bx = canvas.span(bx, ty, max_left, st, &crumb);
        }
    } else {
        let _ = canvas.span(
            bx,
            ty,
            max_left,
            muted_st,
            devtools_tab_title(devtools.active_tab),
        );
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_devtools_footer(
    buf: &mut [u8],
    cw: u32,
    ch: u32,
    dock: PixelRect,
    footer_y: u32,
    footer_h: u32,
    devtools: &DevToolsState,
    palette: &ChromePalette,
    accent: [u8; 4],
    syn: &SyntaxColors,
    s: f32,
) {
    let bar = PixelRect {
        y: footer_y,
        height: footer_h,
        ..dock
    };
    fill_rect(buf, cw, ch, scale_rect(bar, s), palette.bg);
    let div = PixelRect {
        y: footer_y,
        height: 1,
        ..dock
    };
    hline(buf, cw, ch, div, palette.divider, s);
    let ty = footer_y.saturating_add(footer_h.saturating_sub(11) / 2);
    let err_count = devtools
        .snapshot
        .console
        .iter()
        .filter(|c| c.level.eq_ignore_ascii_case("error"))
        .count();
    let status = if devtools.active_tab == DevToolsTab::Dom {
        format!("{} nodes · {err_count} errors", devtools.snapshot.dom.len())
    } else {
        format!(
            "{} entries · {err_count} errors",
            devtools.visible_rows_for_active_tab().len()
        )
    };
    let status_w = measure_logical(11.5, ChromeFont::Regular, &status, s);
    let right = dock.x.saturating_add(dock.width);
    let max_left = right.saturating_sub(status_w.saturating_add(24));
    draw_text_styled(
        buf,
        cw,
        ch,
        scale_u32(right.saturating_sub(status_w.saturating_add(12)), s),
        scale_u32(ty, s),
        scale_u32(status_w.saturating_add(2), s),
        11.5 * s,
        ChromeFont::Regular,
        palette.text_muted,
        &status,
    );
    let mut canvas = CanvasCtx { buf, cw, ch, s };
    let bounds = (dock.x.saturating_add(12), ty, max_left);
    draw_devtools_breadcrumbs(&mut canvas, bounds, devtools, palette, accent, syn);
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
    logical_w: u32,
    logical_h: u32,
    s: f32,
) {
    if card.width == 0 || card.height == 0 {
        return;
    }
    let mut painter = VectorPainter::new(cw, ch);
    painter.set_scale(s);
    if with_veil {
        painter.draw_backdrop_veil(logical_w, logical_h, veil_alpha);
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
    draw_text_rgba_scaled(
        buf,
        cw,
        ch,
        scale_u32(card.x.saturating_add(text_offset), s),
        scale_u32(text_y, s),
        scale_u32(card.width.saturating_sub(text_offset.saturating_add(10)), s),
        s,
        palette.text,
        title,
    );
}
