//! DevTools dock pane, syntax highlighting, and footer painters.

use crate::devtools::{DevToolsState, DevToolsTab};
use crate::shell::font_vector::{UiFont, draw_text_styled, measure_text_styled};
use crate::shell::icons::{UiIcon, draw_icon};
use crate::shell::layout::PixelRect;
use crate::shell::paint::ShellPalette;
use crate::shell::vector::{VectorPainter, fill_rect, scale_rect, scale_u32};

const DEVTOOLS_ROW_H: u32 = 20;
const DOM_INDENT_STEP_PX: u32 = 10;
const DOM_BASE_X_PX: u32 = 22;
const DOM_CHEVRON_X_PX: u32 = 14;

pub(crate) struct SyntaxColors {
    bracket: [u8; 4],
    tag: [u8; 4],
    attr: [u8; 4],
    val: [u8; 4],
    prop: [u8; 4],
    swatch: [u8; 4],
}

pub(crate) fn syntax_colors(palette: &ShellPalette, accent: [u8; 4]) -> SyntaxColors {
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

pub(crate) fn devtools_tab_title(tab: DevToolsTab) -> &'static str {
    match tab {
        DevToolsTab::Dom => "Elements",
        DevToolsTab::Css => "CSS",
        DevToolsTab::Network => "Network",
        DevToolsTab::Console => "Console",
        DevToolsTab::Sources => "Sources",
        DevToolsTab::Performance => "Performance",
        DevToolsTab::Storage => "Storage",
        DevToolsTab::AxpSemantic => "AXP",
    }
}

pub(crate) fn hline(buf: &mut [u8], cw: u32, ch: u32, rect: PixelRect, color: [u8; 4], s: f32) {
    fill_rect(
        buf,
        cw,
        ch,
        scale_rect(PixelRect { height: 1, ..rect }, s),
        color,
    );
}

pub(crate) fn vline(buf: &mut [u8], cw: u32, ch: u32, rect: PixelRect, color: [u8; 4], s: f32) {
    fill_rect(
        buf,
        cw,
        ch,
        scale_rect(PixelRect { width: 1, ..rect }, s),
        color,
    );
}

pub(crate) fn measure_logical(font_px: f32, font: UiFont, text: &str, s: f32) -> u32 {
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
    font: UiFont,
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

pub(crate) struct CanvasCtx<'a> {
    pub(crate) buf: &'a mut [u8],
    pub(crate) cw: u32,
    pub(crate) ch: u32,
    pub(crate) s: f32,
}

#[derive(Clone, Copy)]
struct SpanStyle {
    font_px: f32,
    font: UiFont,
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

fn draw_dom_attr_tokens(
    canvas: &mut CanvasCtx<'_>,
    pos: (u32, u32, u32),
    node: &axp_browser_proto::DevToolsDomNode,
    palette: &ShellPalette,
    syn: &SyntaxColors,
) {
    let (mut x, ty, max_x) = pos;
    let bracket = SpanStyle {
        font_px: 12.0,
        font: UiFont::Mono,
        color: syn.bracket,
    };
    let tag = SpanStyle {
        font_px: 12.0,
        font: UiFont::Mono,
        color: syn.tag,
    };
    let attr_st = SpanStyle {
        font_px: 12.0,
        font: UiFont::Mono,
        color: syn.attr,
    };
    let val_st = SpanStyle {
        font_px: 12.0,
        font: UiFont::Mono,
        color: syn.val,
    };
    let text_st = SpanStyle {
        font_px: 12.0,
        font: UiFont::Mono,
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
    palette: &ShellPalette,
    syn: &SyntaxColors,
) {
    let (pane_x, row_y, max_x) = row;
    let ty = crate::shell::font_vector::vertical_center_text_y(
        row_y,
        DEVTOOLS_ROW_H,
        12.0,
        UiFont::Mono,
    );
    let indent = u32::from(node.depth.min(8)).saturating_mul(DOM_INDENT_STEP_PX);
    let mut x = pane_x.saturating_add(DOM_BASE_X_PX).saturating_add(indent);
    let bracket = SpanStyle {
        font_px: 12.0,
        font: UiFont::Mono,
        color: syn.bracket,
    };
    let tag = SpanStyle {
        font_px: 12.0,
        font: UiFont::MonoMedium,
        color: syn.tag,
    };
    x = canvas.span(x, ty, max_x, bracket, "<");
    x = canvas.span(x, ty, max_x, tag, &node.tag);
    draw_dom_attr_tokens(canvas, (x, ty, max_x), node, palette, syn);
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn draw_dom_tree_pane(
    buf: &mut [u8],
    cw: u32,
    ch: u32,
    pane: PixelRect,
    devtools: &DevToolsState,
    palette: &ShellPalette,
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
            let indent = u32::from(node.depth.min(8)).saturating_mul(DOM_INDENT_STEP_PX);
            let cx = f64::from(
                pane.x
                    .saturating_add(DOM_CHEVRON_X_PX)
                    .saturating_add(indent),
            );
            let cy = f64::from(row_y) + f64::from(DEVTOOLS_ROW_H) * 0.5;
            draw_icon(
                &mut chevrons,
                UiIcon::ChevronDown,
                cx,
                cy,
                10.0,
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
    palette: &ShellPalette,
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
    for (idx, tab_lbl) in ["Styles", "Computed", "Layout"].iter().enumerate() {
        let tw = measure_logical(11.5, UiFont::Medium, tab_lbl, s);
        if sx.saturating_add(tw) > max_x {
            break;
        }
        let active = idx == 0;
        let col = if active { accent } else { palette.text_muted };
        let font = if active {
            UiFont::Medium
        } else {
            UiFont::Regular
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
    palette: &ShellPalette,
    syn: &SyntaxColors,
) {
    let (rx, mut ry, max_x, bottom) = bounds;
    let s = canvas.s;
    let prop_st = SpanStyle {
        font_px: 11.5,
        font: UiFont::Mono,
        color: syn.prop,
    };
    let bracket_st = SpanStyle {
        font_px: 11.5,
        font: UiFont::Mono,
        color: syn.bracket,
    };
    let val_st = SpanStyle {
        font_px: 11.5,
        font: UiFont::Mono,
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
pub(crate) fn draw_styles_pane(
    buf: &mut [u8],
    cw: u32,
    ch: u32,
    pane: PixelRect,
    devtools: &DevToolsState,
    palette: &ShellPalette,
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
        font: UiFont::MonoMedium,
        color: syn.tag,
    };
    let br_st = SpanStyle {
        font_px: 11.5,
        font: UiFont::Mono,
        color: syn.bracket,
    };
    let nx = canvas.span(rx, ry, max_x, tag_st, selector);
    let _ = canvas.span(nx, ry, max_x, br_st, " {");
    let src_w = measure_logical(11.0, UiFont::Mono, "styles.css:42", s);
    if max_x > nx.saturating_add(src_w).saturating_add(8) {
        draw_text_styled(
            canvas.buf,
            cw,
            ch,
            scale_u32(max_x.saturating_sub(src_w), s),
            scale_u32(ry, s),
            scale_u32(src_w.saturating_add(2), s),
            11.0 * s,
            UiFont::Mono,
            syn.prop,
            "styles.css:42",
        );
    }
    let decl_bounds = (rx, ry.saturating_add(16), max_x, bottom);
    draw_styles_rule_decls(&mut canvas, decl_bounds, sel_tag, palette, syn);
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn draw_devtools_generic_rows(
    buf: &mut [u8],
    cw: u32,
    ch: u32,
    pane: PixelRect,
    devtools: &DevToolsState,
    palette: &ShellPalette,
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
            UiFont::Mono,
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
    palette: &ShellPalette,
    accent: [u8; 4],
    syn: &SyntaxColors,
) {
    let (mut bx, ty, max_left) = bounds;
    let br_st = SpanStyle {
        font_px: 11.5,
        font: UiFont::Mono,
        color: syn.bracket,
    };
    let muted_st = SpanStyle {
        font_px: 11.5,
        font: UiFont::Mono,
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
                    font: UiFont::MonoMedium,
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
pub(crate) fn draw_devtools_footer(
    buf: &mut [u8],
    cw: u32,
    ch: u32,
    dock: PixelRect,
    footer_y: u32,
    footer_h: u32,
    devtools: &DevToolsState,
    palette: &ShellPalette,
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
    let status_w = measure_logical(11.5, UiFont::Regular, &status, s);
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
        UiFont::Regular,
        palette.text_muted,
        &status,
    );
    let mut canvas = CanvasCtx { buf, cw, ch, s };
    let bounds = (dock.x.saturating_add(12), ty, max_left);
    draw_devtools_breadcrumbs(&mut canvas, bounds, devtools, palette, accent, syn);
}
