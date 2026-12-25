//! Mobile reflow viewport content painter for DevTools Device Emulation.

use crate::shell::devtools_paint::{SyntaxColors, draw_span, hline, measure_logical};
use crate::shell::font_vector::{UiFont, vertical_center_text_y};
use crate::shell::layout::PixelRect;
use crate::shell::paint::ShellPalette;
use crate::shell::vector::VectorPainter;

/// Paint the mobile-reflowed editorial content inside the bezel-free canvas.
#[allow(clippy::too_many_arguments)]
pub(crate) fn draw_mobile_reflow_surface(
    buf: &mut [u8],
    cw: u32,
    ch: u32,
    frame: PixelRect,
    palette: &ShellPalette,
    accent: [u8; 4],
    syn: &SyntaxColors,
    s: f32,
) {
    let pad_x = 18u32;
    let inner_x = frame.x.saturating_add(pad_x);
    let max_x = frame.x.saturating_add(frame.width).saturating_sub(pad_x);
    let inner_w = max_x.saturating_sub(inner_x);
    let bottom = frame.y.saturating_add(frame.height).saturating_sub(10);
    if inner_w < 100 {
        return;
    }

    let hdr_div_y = draw_mobile_origin_bar(buf, cw, ch, frame, inner_x, max_x, palette, accent, s);
    let mut y = draw_mobile_hero(
        buf,
        cw,
        ch,
        inner_x,
        max_x,
        hdr_div_y.saturating_add(10),
        bottom,
        palette,
        accent,
        s,
    );
    let Some(next_y) = y.take() else {
        return;
    };
    y = Some(next_y.saturating_add(10));
    let Some(mut cur_y) = y else {
        return;
    };
    if cur_y.saturating_add(44) <= bottom {
        draw_mobile_metric_tiles(buf, cw, ch, inner_x, inner_w, cur_y, palette, syn, s);
        cur_y = cur_y.saturating_add(54);
    } else {
        return;
    }
    if cur_y.saturating_add(116) <= bottom {
        cur_y = draw_readiness_table(buf, cw, ch, inner_x, inner_w, cur_y, palette, syn, s);
        cur_y = cur_y.saturating_add(10);
    } else {
        return;
    }
    let code_h = bottom.saturating_sub(cur_y).min(58);
    if code_h >= 42 {
        draw_code_card(buf, cw, ch, inner_x, inner_w, cur_y, code_h, s);
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_mobile_origin_bar(
    buf: &mut [u8],
    cw: u32,
    ch: u32,
    frame: PixelRect,
    inner_x: u32,
    max_x: u32,
    palette: &ShellPalette,
    accent: [u8; 4],
    s: f32,
) -> u32 {
    let header_h = 30u32;
    let hdr_div_y = frame.y.saturating_add(header_h);
    let div = PixelRect {
        x: frame.x.saturating_add(1),
        y: hdr_div_y,
        width: frame.width.saturating_sub(2),
        height: 1,
    };
    hline(buf, cw, ch, div, palette.divider, s);
    let hdr_ty = vertical_center_text_y(frame.y, header_h, 11.0, UiFont::Bold);
    let right_lbl = "AXP 1.0 · Rust Engine";
    let rw = measure_logical(9.5, UiFont::Medium, right_lbl, s);
    let left_max = max_x.saturating_sub(rw + 8);
    let _ = draw_span(
        buf,
        cw,
        ch,
        inner_x,
        hdr_ty,
        left_max,
        11.0,
        UiFont::Bold,
        palette.text,
        "docs.browsr.dev",
        s,
    );
    let r_ty = vertical_center_text_y(frame.y, header_h, 9.5, UiFont::Medium);
    let _ = draw_span(
        buf,
        cw,
        ch,
        max_x.saturating_sub(rw),
        r_ty,
        max_x,
        9.5,
        UiFont::Medium,
        accent,
        right_lbl,
        s,
    );
    hdr_div_y
}

#[allow(clippy::too_many_arguments)]
fn draw_mobile_hero(
    buf: &mut [u8],
    cw: u32,
    ch: u32,
    inner_x: u32,
    max_x: u32,
    mut y: u32,
    bottom: u32,
    palette: &ShellPalette,
    accent: [u8; 4],
    s: f32,
) -> Option<u32> {
    if y.saturating_add(13) > bottom {
        return None;
    }
    let _ = draw_span(
        buf,
        cw,
        ch,
        inner_x,
        y,
        max_x,
        9.0,
        UiFont::Bold,
        accent,
        "ARCHITECTURE · MOBILE REFLOW",
        s,
    );
    y = y.saturating_add(14);
    if y.saturating_add(24) > bottom {
        return None;
    }
    let _ = draw_span(
        buf,
        cw,
        ch,
        inner_x,
        y,
        max_x,
        19.0,
        UiFont::Bold,
        palette.text,
        "Process-isolated rendering",
        s,
    );
    y = y.saturating_add(26);
    for line in [
        "Each tab runs in a sandboxed process with a deterministic",
        "layout and paint pipeline reflowed cleanly to 390 px.",
    ] {
        if y.saturating_add(14) > bottom {
            return None;
        }
        let _ = draw_span(
            buf,
            cw,
            ch,
            inner_x,
            y,
            max_x,
            10.5,
            UiFont::Regular,
            palette.text_muted,
            line,
            s,
        );
        y = y.saturating_add(14);
    }
    Some(y)
}

#[allow(clippy::too_many_arguments)]
fn draw_mobile_metric_tiles(
    buf: &mut [u8],
    cw: u32,
    ch: u32,
    inner_x: u32,
    inner_w: u32,
    card_y: u32,
    palette: &ShellPalette,
    syn: &SyntaxColors,
    s: f32,
) {
    let card_h = 44u32;
    let gap = 8u32;
    let metrics = [
        ("VIEWPORT", "390 px"),
        ("SCALE", "3×"),
        ("LAYOUT", "1.8 ms"),
    ];
    let tile_w = inner_w.saturating_sub(gap * 2) / 3;
    let mut vp = VectorPainter::new(cw, ch);
    vp.set_scale(s);
    for idx in 0..metrics.len() {
        let tx = inner_x.saturating_add((idx as u32).saturating_mul(tile_w + gap));
        let tile = PixelRect {
            x: tx,
            y: card_y,
            width: tile_w,
            height: card_h,
        };
        vp.fill_rounded_rect(tile, 6.0, syn.low_bg);
        vp.stroke_rounded_rect(tile, 6.0, 1.0, palette.border_hairline);
    }
    vp.render_into_rgba(buf, cw, ch);

    for (idx, (k, v)) in metrics.iter().enumerate() {
        let tx = inner_x.saturating_add((idx as u32).saturating_mul(tile_w + gap));
        let tmax = tx.saturating_add(tile_w).saturating_sub(6);
        let _ = draw_span(
            buf,
            cw,
            ch,
            tx.saturating_add(9),
            card_y.saturating_add(8),
            tmax,
            8.5,
            UiFont::Bold,
            palette.text_muted,
            k,
            s,
        );
        let _ = draw_span(
            buf,
            cw,
            ch,
            tx.saturating_add(9),
            card_y.saturating_add(22),
            tmax,
            12.0,
            UiFont::MonoMedium,
            palette.text,
            v,
            s,
        );
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_readiness_table(
    buf: &mut [u8],
    cw: u32,
    ch: u32,
    inner_x: u32,
    inner_w: u32,
    top_y: u32,
    palette: &ShellPalette,
    syn: &SyntaxColors,
    s: f32,
) -> u32 {
    let max_x = inner_x.saturating_add(inner_w);
    let _ = draw_span(
        buf,
        cw,
        ch,
        inner_x,
        top_y,
        max_x,
        10.5,
        UiFont::Bold,
        palette.text,
        "Subsystem Readiness",
        s,
    );
    let table_y = top_y.saturating_add(16);
    let rows = [
        ("DOM & HTML5", "SlabDom"),
        ("CSS & Media", "Cascade + @media"),
        ("Layout", "Taffy Flex / Grid"),
        ("Compositor", "vello_cpu + wgpu"),
        ("E2E Sync", "Encrypted WebDAV"),
    ];
    let row_h = 20u32;
    let table_h = row_h * rows.len() as u32;
    let table_rect = PixelRect {
        x: inner_x,
        y: table_y,
        width: inner_w,
        height: table_h,
    };

    let mut vp = VectorPainter::new(cw, ch);
    vp.set_scale(s);
    vp.fill_rounded_rect(table_rect, 6.0, palette.content_bg);
    for idx in (0..rows.len()).step_by(2) {
        let ry = table_y.saturating_add((idx as u32) * row_h);
        let top_pad = u32::from(idx == 0);
        let row_bg = PixelRect {
            x: inner_x.saturating_add(1),
            y: ry.saturating_add(top_pad),
            width: inner_w.saturating_sub(2),
            height: row_h.saturating_sub(top_pad),
        };
        vp.fill_rect_alpha(row_bg, syn.low_bg);
    }
    vp.stroke_rounded_rect(table_rect, 6.0, 1.0, palette.border_hairline);
    vp.render_into_rgba(buf, cw, ch);

    let col2_x = inner_x.saturating_add(inner_w * 42 / 100);
    for (idx, (k, v)) in rows.iter().enumerate() {
        let ry = table_y.saturating_add((idx as u32) * row_h);
        if idx > 0 {
            let line = PixelRect {
                x: inner_x.saturating_add(1),
                y: ry,
                width: inner_w.saturating_sub(2),
                height: 1,
            };
            hline(buf, cw, ch, line, palette.divider, s);
        }
        let ty_k = vertical_center_text_y(ry, row_h, 10.0, UiFont::Medium);
        let ty_v = vertical_center_text_y(ry, row_h, 9.5, UiFont::Mono);
        let _ = draw_span(
            buf,
            cw,
            ch,
            inner_x.saturating_add(10),
            ty_k,
            col2_x.saturating_sub(6),
            10.0,
            UiFont::Medium,
            palette.text,
            k,
            s,
        );
        let _ = draw_span(
            buf,
            cw,
            ch,
            col2_x,
            ty_v,
            max_x.saturating_sub(8),
            9.5,
            UiFont::Mono,
            palette.text_muted,
            v,
            s,
        );
    }
    table_y.saturating_add(table_h)
}

#[allow(clippy::too_many_arguments)]
fn draw_code_card(
    buf: &mut [u8],
    cw: u32,
    ch: u32,
    inner_x: u32,
    inner_w: u32,
    y: u32,
    h: u32,
    s: f32,
) {
    let card = PixelRect {
        x: inner_x,
        y,
        width: inner_w,
        height: h,
    };
    let mut vp = VectorPainter::new(cw, ch);
    vp.set_scale(s);
    vp.fill_rounded_rect(card, 6.0, [0x14, 0x17, 0x1C, 255]);
    vp.stroke_rounded_rect(card, 6.0, 1.0, [255, 255, 255, 24]);
    vp.render_into_rgba(buf, cw, ch);

    let max_x = inner_x.saturating_add(inner_w).saturating_sub(10);
    let bottom = y.saturating_add(h).saturating_sub(6);
    let lines: &[(&str, [u8; 4])] = &[
        ("let dom = SlabDom::parse(html);", [136, 186, 255, 255]),
        (
            "let tree = taffy.layout(&dom, 390.0);",
            [134, 214, 176, 255],
        ),
        ("vello_cpu::paint(&tree, 3.0);", [208, 174, 255, 255]),
    ];
    let mut ly = y.saturating_add(8);
    for (text, color) in lines {
        if ly.saturating_add(13) > bottom {
            break;
        }
        let _ = draw_span(
            buf,
            cw,
            ch,
            inner_x.saturating_add(10),
            ly,
            max_x,
            9.5,
            UiFont::Mono,
            *color,
            text,
            s,
        );
        ly = ly.saturating_add(14);
    }
}
