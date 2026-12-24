//! DevTools Styles/Computed/Layout sub-panes and device emulation banner painters.

use crate::devtools::DevToolsState;
use crate::shell::devtools_paint::{
    CanvasCtx, SpanStyle, SyntaxColors, draw_span, hline, measure_logical,
};
use crate::shell::font_vector::{UiFont, draw_text_styled, vertical_center_text_y};
use crate::shell::layout::PixelRect;
use crate::shell::paint::ShellPalette;
use crate::shell::vector::{VectorPainter, fill_rect, scale_rect, scale_u32};

fn draw_styles_subtabs(
    canvas: &mut CanvasCtx<'_>,
    pane: PixelRect,
    sub_h: u32,
    active_subtab: u8,
    palette: &ShellPalette,
    accent: [u8; 4],
) {
    let s = canvas.s;
    fill_rect(
        canvas.buf,
        canvas.cw,
        canvas.ch,
        scale_rect(
            PixelRect {
                height: sub_h,
                ..pane
            },
            s,
        ),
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
    let active_idx = usize::from(active_subtab.min(2));
    for (idx, tab_lbl) in ["Styles", "Computed", "Layout"].iter().enumerate() {
        let active = idx == active_idx;
        let font = if active {
            UiFont::Medium
        } else {
            UiFont::Regular
        };
        let tw = measure_logical(11.5, UiFont::Medium, tab_lbl, s);
        if sx.saturating_add(tw) > max_x {
            break;
        }
        let sy = vertical_center_text_y(pane.y, sub_h, 11.5, font);
        let col = if active { accent } else { palette.text_muted };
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
    let prop_st = SpanStyle::mono(11.5, syn.prop);
    let bracket_st = SpanStyle::mono(11.5, syn.bracket);
    let val_st = SpanStyle::mono(11.5, palette.text);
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

fn draw_styles_computed_table(
    canvas: &mut CanvasCtx<'_>,
    pane: PixelRect,
    top_y: u32,
    sel_tag: &str,
    palette: &ShellPalette,
    syn: &SyntaxColors,
) {
    let s = canvas.s;
    let bottom = pane.y.saturating_add(pane.height).saturating_sub(4);
    let max_x = pane.x.saturating_add(pane.width).saturating_sub(10);
    let rows: &[(&str, &str, bool)] = if sel_tag == "h1" {
        &[
            ("display", "block", false),
            ("font-family", "Fraunces, serif", false),
            ("font-size", "60px", false),
            ("line-height", "1.15", false),
            ("color", "var(--ink)", true),
            ("margin", "0px 0px 16px", false),
        ]
    } else {
        &[
            ("display", "block", false),
            ("font-family", "system-ui, sans-serif", false),
            ("font-size", "16px", false),
            ("line-height", "1.5", false),
            ("color", "var(--ink)", true),
            ("margin", "0px", false),
        ]
    };
    let prop_st = SpanStyle::mono(11.5, syn.prop);
    let val_st = SpanStyle::mono(11.5, palette.text);
    let row_h = 21u32;
    let val_x = pane
        .x
        .saturating_add(pane.width.min(320).saturating_mul(42) / 100)
        .max(pane.x.saturating_add(108));
    for (idx, (prop, val, is_color)) in rows.iter().enumerate() {
        let ry = top_y.saturating_add((idx as u32).saturating_mul(row_h));
        if ry.saturating_add(row_h) > bottom {
            break;
        }
        if idx % 2 == 0 {
            let bg = PixelRect {
                x: pane.x,
                y: ry,
                width: pane.width,
                height: row_h,
            };
            fill_rect(
                canvas.buf,
                canvas.cw,
                canvas.ch,
                scale_rect(bg, s),
                syn.low_bg,
            );
        }
        let div = PixelRect {
            x: pane.x,
            y: ry.saturating_add(row_h.saturating_sub(1)),
            width: pane.width,
            height: 1,
        };
        hline(canvas.buf, canvas.cw, canvas.ch, div, palette.divider, s);
        let ty = vertical_center_text_y(ry, row_h, 11.5, UiFont::Mono);
        let _ = canvas.span(
            pane.x.saturating_add(12),
            ty,
            val_x.saturating_sub(6),
            prop_st,
            prop,
        );
        let mut dx = val_x;
        if *is_color && dx.saturating_add(14) < max_x {
            let sw = PixelRect {
                x: dx,
                y: ry.saturating_add((row_h.saturating_sub(10)) / 2),
                width: 10,
                height: 10,
            };
            fill_rect(
                canvas.buf,
                canvas.cw,
                canvas.ch,
                scale_rect(sw, s),
                palette.divider,
            );
            let inner = PixelRect {
                x: sw.x + 1,
                y: sw.y + 1,
                width: 8,
                height: 8,
            };
            fill_rect(
                canvas.buf,
                canvas.cw,
                canvas.ch,
                scale_rect(inner, s),
                syn.swatch,
            );
            dx = dx.saturating_add(14);
        }
        let _ = canvas.span(dx, ty, max_x, val_st, val);
    }
}

fn draw_styles_box_model(
    canvas: &mut CanvasCtx<'_>,
    pane: PixelRect,
    top_y: u32,
    palette: &ShellPalette,
    syn: &SyntaxColors,
) {
    let s = canvas.s;
    let avail_h = pane.y.saturating_add(pane.height).saturating_sub(top_y);
    let avail_w = pane.width.saturating_sub(24);
    if avail_w < 120 || avail_h < 84 {
        return;
    }
    let outer_w = 340u32.min(avail_w);
    let outer_h = 152u32.min(avail_h.saturating_sub(16));
    let ox = pane
        .x
        .saturating_add(pane.width.saturating_sub(outer_w) / 2);
    let oy = top_y.saturating_add(avail_h.saturating_sub(outer_h) / 2);
    let step_x = (outer_w / 11).clamp(16, 30);
    let step_y = (outer_h / 8).clamp(14, 19);
    let tints = if syn.is_dark {
        [
            [70, 60, 42, 255],
            [60, 54, 72, 255],
            [30, 69, 65, 255],
            [32, 57, 83, 255],
        ]
    } else {
        [
            [252, 235, 217, 255],
            [234, 226, 251, 255],
            [215, 240, 230, 255],
            [216, 235, 255, 255],
        ]
    };
    let mut vp = VectorPainter::new(canvas.cw, canvas.ch);
    vp.set_scale(s);
    for (j, color) in tints.iter().enumerate() {
        let j_u = j as u32;
        let rect = PixelRect {
            x: ox.saturating_add(step_x * j_u),
            y: oy.saturating_add(step_y * j_u),
            width: outer_w.saturating_sub(step_x * 2 * j_u),
            height: outer_h.saturating_sub(step_y * 2 * j_u),
        };
        vp.fill_rounded_rect(rect, 4.0, *color);
        vp.stroke_rounded_rect(rect, 4.0, 1.0, palette.border_hairline);
    }
    vp.render_into_rgba(canvas.buf, canvas.cw, canvas.ch);
    let cx = ox.saturating_add(outer_w / 2);
    for (j, lbl) in ["margin", "border", "padding"].iter().enumerate() {
        let lw = measure_logical(10.5, UiFont::Regular, lbl, s);
        let ly = vertical_center_text_y(
            oy.saturating_add(step_y * j as u32),
            step_y,
            10.5,
            UiFont::Regular,
        );
        let _ = draw_span(
            canvas.buf,
            canvas.cw,
            canvas.ch,
            cx.saturating_sub(lw / 2),
            ly,
            ox.saturating_add(outer_w),
            10.5,
            UiFont::Regular,
            palette.text,
            lbl,
            s,
        );
    }
    let dims = "617 × 83";
    let dw = measure_logical(12.5, UiFont::MonoMedium, dims, s);
    let inner_y = oy.saturating_add(step_y * 3);
    let inner_h = outer_h.saturating_sub(step_y * 6);
    let dy = vertical_center_text_y(inner_y, inner_h, 12.5, UiFont::MonoMedium);
    let _ = draw_span(
        canvas.buf,
        canvas.cw,
        canvas.ch,
        cx.saturating_sub(dw / 2),
        dy,
        ox.saturating_add(outer_w),
        12.5,
        UiFont::MonoMedium,
        palette.text,
        dims,
        s,
    );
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
    draw_styles_subtabs(
        &mut canvas,
        pane,
        sub_h,
        devtools.styles_subtab,
        palette,
        accent,
    );
    let sel_tag = devtools
        .snapshot
        .dom
        .last()
        .map_or("h1", |n| n.tag.as_str());
    let top_y = pane.y.saturating_add(sub_h);
    match devtools.styles_subtab {
        1 => {
            draw_styles_computed_table(&mut canvas, pane, top_y, sel_tag, palette, syn);
            return;
        }
        2 => {
            draw_styles_box_model(&mut canvas, pane, top_y, palette, syn);
            return;
        }
        _ => {}
    }

    let max_x = pane.x.saturating_add(pane.width).saturating_sub(10);
    let selector = if sel_tag == "h1" {
        "h1.hero-title"
    } else {
        sel_tag
    };
    let ry = top_y.saturating_add(8);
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
pub(crate) fn draw_device_emulation_banner(
    buf: &mut [u8],
    cw: u32,
    ch: u32,
    content_above_dock: PixelRect,
    palette: &ShellPalette,
    accent: [u8; 4],
    syn: &SyntaxColors,
    s: f32,
) {
    if content_above_dock.width < 140 || content_above_dock.height < 64 {
        return;
    }
    let frame_w = 390u32.min(content_above_dock.width.saturating_sub(16));
    let frame_x = content_above_dock
        .x
        .saturating_add(content_above_dock.width.saturating_sub(frame_w) / 2);
    let right_end = content_above_dock
        .x
        .saturating_add(content_above_dock.width);
    let frame_right = frame_x.saturating_add(frame_w);
    let bar_h = 24u32;
    let bar_y = content_above_dock.y.saturating_add(8);
    let label = "Mobile · 390 × 844 · 3×";
    let label_w = measure_logical(11.5, UiFont::Medium, label, s);
    let pill_w = label_w
        .saturating_add(34)
        .min(content_above_dock.width.saturating_sub(16));
    let pill_x = content_above_dock
        .x
        .saturating_add(content_above_dock.width.saturating_sub(pill_w) / 2);
    let pill_rect = PixelRect {
        x: pill_x,
        y: bar_y,
        width: pill_w,
        height: bar_h,
    };
    let veil_alpha = if syn.is_dark { 96 } else { 42 };
    let veil = [0, 0, 0, veil_alpha];

    let mut vp = VectorPainter::new(cw, ch);
    vp.set_scale(s);
    draw_device_curtains(
        &mut vp,
        content_above_dock,
        frame_x,
        frame_right,
        right_end,
        veil,
    );
    let frame_top = bar_y.saturating_add(bar_h).saturating_add(6);
    let frame_h = content_above_dock
        .y
        .saturating_add(content_above_dock.height)
        .saturating_sub(frame_top)
        .saturating_sub(6);
    let frame_rect = PixelRect {
        x: frame_x,
        y: frame_top,
        width: frame_w,
        height: frame_h,
    };
    if frame_h >= 24 {
        let opaque_bg = [
            palette.content_bg[0],
            palette.content_bg[1],
            palette.content_bg[2],
            255,
        ];
        vp.draw_shadow_stack(frame_rect, 12.0, 0.5);
        vp.fill_rounded_rect(frame_rect, 12.0, opaque_bg);
        let ring = [
            accent[0],
            accent[1],
            accent[2],
            if syn.is_dark { 150 } else { 175 },
        ];
        vp.stroke_rounded_rect(frame_rect, 12.0, 1.5, ring);
        vp.stroke_rounded_rect(frame_rect, 12.5, 1.0, palette.border_hairline);
    }
    vp.draw_shadow_stack(pill_rect, f64::from(bar_h) * 0.5, 0.25);
    let pill_bg = [syn.head_bg[0], syn.head_bg[1], syn.head_bg[2], 255];
    vp.fill_rounded_rect(pill_rect, f64::from(bar_h) * 0.5, pill_bg);
    vp.stroke_rounded_rect(
        pill_rect,
        f64::from(bar_h) * 0.5,
        1.0,
        palette.border_hairline,
    );
    let dot_cx = f64::from(pill_x.saturating_add(12));
    let dot_cy = f64::from(bar_y) + f64::from(bar_h) * 0.5;
    vp.fill_circle(dot_cx, dot_cy, 3.0, accent);
    vp.render_into_rgba(buf, cw, ch);

    if frame_h >= 72 {
        draw_mobile_reflow_surface(buf, cw, ch, frame_rect, palette, accent, syn, s);
    }

    let ty = vertical_center_text_y(bar_y, bar_h, 11.5, UiFont::Medium);
    let _ = draw_span(
        buf,
        cw,
        ch,
        pill_x.saturating_add(21),
        ty,
        pill_x.saturating_add(pill_w).saturating_sub(8),
        11.5,
        UiFont::Medium,
        palette.text,
        label,
        s,
    );
}

fn draw_device_curtains(
    vp: &mut VectorPainter,
    content: PixelRect,
    frame_x: u32,
    frame_right: u32,
    right_end: u32,
    veil: [u8; 4],
) {
    if frame_x > content.x {
        vp.fill_rect_alpha(
            PixelRect {
                x: content.x,
                y: content.y,
                width: frame_x.saturating_sub(content.x),
                height: content.height,
            },
            veil,
        );
    }
    if right_end > frame_right {
        vp.fill_rect_alpha(
            PixelRect {
                x: frame_right,
                y: content.y,
                width: right_end.saturating_sub(frame_right),
                height: content.height,
            },
            veil,
        );
    }
}

fn draw_mobile_lines(
    buf: &mut [u8],
    cw: u32,
    ch: u32,
    bounds: (u32, u32, u32, u32),
    style: (f32, u32, UiFont, [u8; 4]),
    lines: &[&str],
    s: f32,
) -> Option<u32> {
    let (inner_x, max_x, mut y, bottom) = bounds;
    let (px, step, font, color) = style;
    for line in lines {
        if y.saturating_add(step) > bottom {
            return None;
        }
        let _ = draw_span(buf, cw, ch, inner_x, y, max_x, px, font, color, line, s);
        y = y.saturating_add(step);
    }
    Some(y)
}

#[allow(clippy::too_many_arguments)]
fn draw_mobile_reflow_surface(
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
    let bottom = frame.y.saturating_add(frame.height).saturating_sub(12);
    if inner_w < 80 {
        return;
    }

    let header_h = 34u32;
    let hdr_div_y = frame.y.saturating_add(header_h);
    hline(
        buf,
        cw,
        ch,
        PixelRect {
            x: frame.x.saturating_add(1),
            y: hdr_div_y,
            width: frame.width.saturating_sub(2),
            height: 1,
        },
        palette.divider,
        s,
    );
    let hdr_ty = vertical_center_text_y(frame.y, header_h, 11.5, UiFont::Bold);
    let _ = draw_span(
        buf,
        cw,
        ch,
        inner_x,
        hdr_ty,
        max_x.saturating_sub(64),
        11.5,
        UiFont::Bold,
        palette.text,
        "docs.browsr.dev",
        s,
    );
    let badge_lbl = "AXP 1.0";
    let bw = measure_logical(10.0, UiFont::Medium, badge_lbl, s);
    let badge_ty = vertical_center_text_y(frame.y, header_h, 10.0, UiFont::Medium);
    let _ = draw_span(
        buf,
        cw,
        ch,
        max_x.saturating_sub(bw),
        badge_ty,
        max_x,
        10.0,
        UiFont::Medium,
        accent,
        badge_lbl,
        s,
    );

    let mut y = hdr_div_y.saturating_add(18);
    if y.saturating_add(16) <= bottom {
        let _ = draw_span(
            buf,
            cw,
            ch,
            inner_x,
            y,
            max_x,
            10.0,
            UiFont::Bold,
            accent,
            "ARCHITECTURE · MOBILE REFLOW",
            s,
        );
        y = y.saturating_add(20);
    }
    let Some(next_y) = draw_mobile_lines(
        buf,
        cw,
        ch,
        (inner_x, max_x, y, bottom),
        (24.0, 28, UiFont::Bold, palette.text),
        &["Process-isolated", "rendering"],
        s,
    ) else {
        return;
    };
    let Some(y) = draw_mobile_lines(
        buf,
        cw,
        ch,
        (inner_x, max_x, next_y.saturating_add(8), bottom),
        (12.0, 18, UiFont::Regular, palette.text_muted),
        &[
            "Each tab runs in a sandboxed process with a",
            "deterministic layout and paint pipeline that",
            "reflows cleanly to a 390 px mobile viewport.",
        ],
        s,
    ) else {
        return;
    };

    let card_y = y.saturating_add(16);
    if card_y.saturating_add(54) <= bottom {
        draw_mobile_metric_tiles(buf, cw, ch, inner_x, inner_w, card_y, palette, syn, s);
    }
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
    let card_h = 54u32;
    let gap = 8u32;
    let metrics = [
        ("VIEWPORT", "390 px"),
        ("SCALE", "3× DPR"),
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
        vp.fill_rounded_rect(tile, 8.0, syn.low_bg);
        vp.stroke_rounded_rect(tile, 8.0, 1.0, palette.border_hairline);
    }
    vp.render_into_rgba(buf, cw, ch);

    for (idx, (k, v)) in metrics.iter().enumerate() {
        let tx = inner_x.saturating_add((idx as u32).saturating_mul(tile_w + gap));
        let tmax = tx.saturating_add(tile_w).saturating_sub(8);
        let _ = draw_span(
            buf,
            cw,
            ch,
            tx.saturating_add(10),
            card_y.saturating_add(10),
            tmax,
            9.5,
            UiFont::Bold,
            palette.text_muted,
            k,
            s,
        );
        let _ = draw_span(
            buf,
            cw,
            ch,
            tx.saturating_add(10),
            card_y.saturating_add(28),
            tmax,
            13.0,
            UiFont::MonoMedium,
            palette.text,
            v,
            s,
        );
    }
}
