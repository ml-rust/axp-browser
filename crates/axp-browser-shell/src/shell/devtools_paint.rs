//! DevTools dock pane, syntax highlighting, and footer painters.

use crate::devtools::{DevToolsState, DevToolsTab};
use crate::shell::font_vector::{
    UiFont, draw_text_styled, measure_text_styled, vertical_center_text_y,
};
use crate::shell::icons::{UiIcon, draw_icon};
use crate::shell::layout::PixelRect;
use crate::shell::paint::ShellPalette;
use crate::shell::vector::{VectorPainter, fill_rect, scale_rect, scale_u32};

pub(crate) use crate::shell::devtools_emulation::draw_device_emulation_banner;
pub(crate) use crate::shell::devtools_styles::draw_styles_pane;

const DEVTOOLS_ROW_H: u32 = 20;
const DOM_INDENT_STEP_PX: u32 = 10;
const DOM_BASE_X_PX: u32 = 22;
const DOM_CHEVRON_X_PX: u32 = 14;

pub(crate) struct SyntaxColors {
    pub(crate) bracket: [u8; 4],
    pub(crate) tag: [u8; 4],
    pub(crate) attr: [u8; 4],
    pub(crate) val: [u8; 4],
    pub(crate) prop: [u8; 4],
    pub(crate) swatch: [u8; 4],
    pub(crate) red: [u8; 4],
    pub(crate) bad_bg: [u8; 4],
    pub(crate) amber: [u8; 4],
    pub(crate) warn_bg: [u8; 4],
    pub(crate) blue: [u8; 4],
    pub(crate) vio: [u8; 4],
    pub(crate) low_bg: [u8; 4],
    pub(crate) head_bg: [u8; 4],
    pub(crate) is_dark: bool,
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
            red: [255, 146, 136, 255],
            bad_bg: [57, 38, 41, 255],
            amber: [255, 209, 138, 255],
            warn_bg: [51, 44, 33, 255],
            blue: [136, 186, 255, 255],
            vio: [198, 172, 255, 255],
            low_bg: [25, 32, 40, 255],
            head_bg: [29, 37, 45, 255],
            is_dark: true,
        }
    } else {
        SyntaxColors {
            bracket: [110, 130, 144, 255],
            tag: accent,
            attr: [99, 68, 176, 255],
            val: [18, 128, 86, 255],
            prop: [39, 93, 188, 255],
            swatch: [23, 45, 57, 255],
            red: [179, 39, 42, 255],
            bad_bg: [255, 240, 239, 255],
            amber: [149, 80, 11, 255],
            warn_bg: [255, 246, 230, 255],
            blue: [39, 93, 188, 255],
            vio: [99, 68, 176, 255],
            low_bg: [246, 249, 250, 255],
            head_bg: [237, 242, 244, 255],
            is_dark: false,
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
pub(crate) fn draw_span(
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
pub(crate) struct SpanStyle {
    pub(crate) font_px: f32,
    pub(crate) font: UiFont,
    pub(crate) color: [u8; 4],
}

impl SpanStyle {
    pub(crate) const fn mono(font_px: f32, color: [u8; 4]) -> Self {
        Self {
            font_px,
            font: UiFont::Mono,
            color,
        }
    }
    pub(crate) const fn mono_med(font_px: f32, color: [u8; 4]) -> Self {
        Self {
            font_px,
            font: UiFont::MonoMedium,
            color,
        }
    }
}

impl CanvasCtx<'_> {
    pub(crate) fn span(&mut self, x: u32, y: u32, max_x: u32, style: SpanStyle, text: &str) -> u32 {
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
    let bracket = SpanStyle::mono(12.0, syn.bracket);
    let tag = SpanStyle::mono(12.0, syn.tag);
    let attr_st = SpanStyle::mono(12.0, syn.attr);
    let val_st = SpanStyle::mono(12.0, syn.val);
    let text_st = SpanStyle::mono(12.0, palette.text);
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
    let ty = vertical_center_text_y(row_y, DEVTOOLS_ROW_H, 12.0, UiFont::Mono);
    let indent = u32::from(node.depth.min(8)).saturating_mul(DOM_INDENT_STEP_PX);
    let mut x = pane_x.saturating_add(DOM_BASE_X_PX).saturating_add(indent);
    let bracket = SpanStyle::mono(12.0, syn.bracket);
    let tag = SpanStyle::mono_med(12.0, syn.tag);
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
        if nodes.get(vis_i + 1).is_some_and(|n| n.depth > node.depth) {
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

fn dom_ancestor_chain(
    nodes: &[axp_browser_proto::DevToolsDomNode],
) -> Vec<&axp_browser_proto::DevToolsDomNode> {
    let Some(selected_idx) = nodes.len().checked_sub(1) else {
        return Vec::new();
    };
    let selected = &nodes[selected_idx];
    let mut chain = vec![selected];
    let mut current_depth = selected.depth;
    for node in nodes[..selected_idx].iter().rev() {
        if node.depth < current_depth {
            chain.push(node);
            current_depth = node.depth;
            if current_depth == 0 {
                break;
            }
        }
    }
    chain.reverse();
    chain
}

fn format_dom_crumb(node: &axp_browser_proto::DevToolsDomNode) -> String {
    let preview = node.text_preview.trim();
    if let Some(cls) = preview
        .strip_prefix("class=\"")
        .and_then(|r| r.strip_suffix('"'))
    {
        format!("{}.{cls}", node.tag)
    } else if let Some(id) = preview
        .strip_prefix("id=\"")
        .and_then(|r| r.strip_suffix('"'))
    {
        format!("{}#{id}", node.tag)
    } else {
        node.tag.clone()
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
    let br_st = SpanStyle::mono(11.5, syn.bracket);
    let muted_st = SpanStyle::mono(11.5, palette.text_muted);
    if devtools.active_tab == DevToolsTab::Dom {
        let chain = dom_ancestor_chain(&devtools.snapshot.dom);
        let count = chain.len();
        for (idx, node) in chain.into_iter().enumerate() {
            if idx > 0 {
                bx = canvas.span(bx, ty, max_left, br_st, " › ");
            }
            let crumb = format_dom_crumb(node);
            let st = if idx + 1 == count {
                SpanStyle::mono_med(11.5, accent)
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
    fill_rect(
        buf,
        cw,
        ch,
        scale_rect(
            PixelRect {
                y: footer_y,
                height: footer_h,
                ..dock
            },
            s,
        ),
        palette.bg,
    );
    hline(
        buf,
        cw,
        ch,
        PixelRect {
            y: footer_y,
            height: 1,
            ..dock
        },
        palette.divider,
        s,
    );
    let ty = vertical_center_text_y(footer_y, footer_h, 11.5, UiFont::Regular);
    let console_errs = devtools
        .snapshot
        .console
        .iter()
        .filter(|c| c.level.eq_ignore_ascii_case("error"))
        .count();
    let net_errs = devtools
        .snapshot
        .network
        .iter()
        .filter(|n| n.status >= 400)
        .count();
    let err_count = if devtools.active_tab == DevToolsTab::Network {
        net_errs
    } else {
        console_errs
    };
    let err_label = if err_count == 1 { "error" } else { "errors" };
    let status = if devtools.active_tab == DevToolsTab::Dom {
        let count = devtools.snapshot.dom.len();
        let noun = if count == 1 { "node" } else { "nodes" };
        format!("{count} {noun} · {err_count} {err_label}")
    } else {
        let count = devtools.visible_rows_for_active_tab().len();
        let noun = if count == 1 { "entry" } else { "entries" };
        format!("{count} {noun} · {err_count} {err_label}")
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
