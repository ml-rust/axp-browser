//! DevTools Device Emulation toolbar, neutral backdrop, and bezel-free frame.

use crate::devtools::DevToolsState;
use crate::shell::devtools_emulation_content::draw_mobile_reflow_surface;
use crate::shell::devtools_paint::{SyntaxColors, draw_span, hline, measure_logical, vline};
use crate::shell::font_vector::{UiFont, vertical_center_text_y};
use crate::shell::icons::{UiIcon, draw_icon};
use crate::shell::layout::PixelRect;
use crate::shell::paint::ShellPalette;
use crate::shell::vector::{VectorPainter, fill_rect, scale_rect};

const TOOLBAR_H: u32 = 36;
const RESIZE_HANDLE_W: u32 = 14;
const MOBILE_VIEWPORT_W: u32 = 390;

/// Paint the DevTools Device Emulation mode over `content_above_dock`.
///
/// When `devtools.compare_split` is `false` (the default), a solid neutral
/// backdrop with subtle dashed viewport guides replaces the desktop web pane
/// beneath a slim 36 px Device Toolbar and centered bezel-free mobile canvas.
/// When `true`, the left side preserves the desktop pane and the right side
/// shows the mobile comparison viewport.
#[allow(clippy::too_many_arguments)]
pub(crate) fn draw_device_emulation_banner(
    buf: &mut [u8],
    cw: u32,
    ch: u32,
    content_above_dock: PixelRect,
    devtools: &DevToolsState,
    palette: &ShellPalette,
    accent: [u8; 4],
    syn: &SyntaxColors,
    s: f32,
) {
    if content_above_dock.width < 160 || content_above_dock.height < 80 {
        return;
    }
    let toolbar_rect = PixelRect {
        height: TOOLBAR_H.min(content_above_dock.height),
        ..content_above_dock
    };
    let stage_y = toolbar_rect.y.saturating_add(toolbar_rect.height);
    let stage_h = content_above_dock
        .y
        .saturating_add(content_above_dock.height)
        .saturating_sub(stage_y);
    let stage = PixelRect {
        y: stage_y,
        height: stage_h,
        ..content_above_dock
    };
    let (backdrop, frame) = resolve_stage_rects(stage, devtools.compare_split);

    draw_backdrop_and_guides(buf, cw, ch, backdrop, frame, syn, s);
    if devtools.compare_split && backdrop.x > stage.x {
        let div = PixelRect {
            x: backdrop.x,
            width: 1,
            ..backdrop
        };
        vline(buf, cw, ch, div, palette.divider, s);
    }
    draw_device_toolbar(buf, cw, ch, toolbar_rect, devtools, palette, accent, syn, s);
    if frame.height >= 28 {
        draw_bezel_free_frame(buf, cw, ch, frame, palette, syn, s);
    }
    if frame.height >= 72 {
        draw_mobile_reflow_surface(buf, cw, ch, frame, palette, accent, syn, s);
    }
}

fn resolve_stage_rects(stage: PixelRect, compare_split: bool) -> (PixelRect, PixelRect) {
    let backdrop = if compare_split && stage.width >= 600 {
        let right_w = (MOBILE_VIEWPORT_W + RESIZE_HANDLE_W + 48).min(stage.width / 2);
        PixelRect {
            x: stage.x.saturating_add(stage.width - right_w),
            width: right_w,
            ..stage
        }
    } else {
        stage
    };
    let fw = MOBILE_VIEWPORT_W.min(backdrop.width.saturating_sub(RESIZE_HANDLE_W + 24));
    let fx = backdrop
        .x
        .saturating_add(backdrop.width.saturating_sub(fw + RESIZE_HANDLE_W) / 2);
    let frame_y = backdrop.y.saturating_add(14);
    let frame_h = backdrop
        .y
        .saturating_add(backdrop.height)
        .saturating_sub(frame_y)
        .saturating_sub(10);
    let frame = PixelRect {
        x: fx,
        y: frame_y,
        width: fw,
        height: frame_h,
    };
    (backdrop, frame)
}

fn draw_backdrop_and_guides(
    buf: &mut [u8],
    cw: u32,
    ch: u32,
    backdrop: PixelRect,
    frame: PixelRect,
    syn: &SyntaxColors,
    s: f32,
) {
    let bg = if syn.is_dark {
        [0x18, 0x1A, 0x1F, 255]
    } else {
        [0xE2, 0xE7, 0xEE, 255]
    };
    fill_rect(buf, cw, ch, scale_rect(backdrop, s), bg);
    let guide = if syn.is_dark {
        [255, 255, 255, 22]
    } else {
        [15, 23, 42, 24]
    };
    let mut vp = VectorPainter::new(cw, ch);
    vp.set_scale(s);
    let bd_bottom = backdrop.y.saturating_add(backdrop.height);
    let bd_right = backdrop.x.saturating_add(backdrop.width);
    let guide_xs = [
        frame.x,
        frame.x.saturating_add(frame.width),
        frame.x.saturating_add(frame.width + RESIZE_HANDLE_W),
    ];
    for gx in guide_xs {
        if gx <= backdrop.x || gx >= bd_right {
            continue;
        }
        let mut gy = backdrop.y;
        while gy < bd_bottom {
            let seg = PixelRect {
                x: gx,
                y: gy,
                width: 1,
                height: 4u32.min(bd_bottom - gy),
            };
            vp.fill_rect_alpha(seg, guide);
            gy = gy.saturating_add(8);
        }
    }
    let mut hy = frame.y;
    while hy < bd_bottom {
        let mut hx = backdrop.x;
        while hx < bd_right {
            let seg = PixelRect {
                x: hx,
                y: hy,
                width: 4u32.min(bd_right - hx),
                height: 1,
            };
            vp.fill_rect_alpha(seg, guide);
            hx = hx.saturating_add(10);
        }
        hy = hy.saturating_add(120);
    }
    vp.render_into_rgba(buf, cw, ch);
}

struct ToolbarCursor<'a> {
    buf: &'a mut [u8],
    cw: u32,
    ch: u32,
    bar: PixelRect,
    cx: u32,
    max_x: u32,
    ty: u32,
    s: f32,
}

impl ToolbarCursor<'_> {
    fn dropdown(
        &mut self,
        vp: &mut VectorPainter,
        label: &str,
        text_col: [u8; 4],
        icon_col: [u8; 4],
    ) {
        let tw = measure_logical(11.0, UiFont::Medium, label, self.s);
        let total = tw.saturating_add(20);
        if self.cx.saturating_add(total) > self.max_x {
            return;
        }
        let _ = draw_span(
            self.buf,
            self.cw,
            self.ch,
            self.cx,
            self.ty,
            self.max_x,
            11.0,
            UiFont::Medium,
            text_col,
            label,
            self.s,
        );
        let icx = f64::from(self.cx.saturating_add(tw + 7));
        let icy = f64::from(self.bar.y) + f64::from(self.bar.height) * 0.5;
        draw_icon(vp, UiIcon::ChevronDown, icx, icy, 11.0, 1.5, icon_col);
        self.cx = self.cx.saturating_add(total);
    }

    fn sep(&mut self, vp: &mut VectorPainter, color: [u8; 4]) {
        if self.cx.saturating_add(12) >= self.max_x {
            return;
        }
        let line = PixelRect {
            x: self.cx.saturating_add(2),
            y: self
                .bar
                .y
                .saturating_add(self.bar.height.saturating_sub(16) / 2),
            width: 1,
            height: 16,
        };
        vp.fill_rect_alpha(line, color);
        self.cx = self.cx.saturating_add(11);
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_device_toolbar(
    buf: &mut [u8],
    cw: u32,
    ch: u32,
    bar: PixelRect,
    devtools: &DevToolsState,
    palette: &ShellPalette,
    accent: [u8; 4],
    syn: &SyntaxColors,
    s: f32,
) {
    let bar_bg = [palette.panel[0], palette.panel[1], palette.panel[2], 255];
    fill_rect(buf, cw, ch, scale_rect(bar, s), bar_bg);
    let div = PixelRect {
        y: bar.y.saturating_add(bar.height.saturating_sub(1)),
        height: 1,
        ..bar
    };
    hline(buf, cw, ch, div, palette.divider, s);

    let mut vp = VectorPainter::new(cw, ch);
    vp.set_scale(s);
    let start_x =
        draw_toolbar_chrome_icons(&mut vp, bar, devtools.compare_split, palette, accent, syn);
    let right_start_x = bar.x.saturating_add(bar.width).saturating_sub(94);
    let ty = vertical_center_text_y(bar.y, bar.height, 11.0, UiFont::Medium);
    let ty_mono = vertical_center_text_y(bar.y, bar.height, 10.5, UiFont::Mono);

    let mut tc = ToolbarCursor {
        buf,
        cw,
        ch,
        bar,
        cx: start_x,
        max_x: right_start_x.saturating_sub(10),
        ty,
        s,
    };
    tc.dropdown(
        &mut vp,
        "Dimensions: Mobile — 390 × 844",
        palette.text,
        palette.text_muted,
    );
    tc.sep(&mut vp, palette.divider);
    vp.render_into_rgba(tc.buf, cw, ch);
    draw_toolbar_dims(&mut tc, ty_mono, palette);

    let mut vp2 = VectorPainter::new(cw, ch);
    vp2.set_scale(s);
    tc.sep(&mut vp2, palette.divider);
    let zoom_lbl = format!("{}% (Fit to window)", devtools.zoom_percent);
    tc.dropdown(&mut vp2, &zoom_lbl, palette.text, palette.text_muted);
    tc.sep(&mut vp2, palette.divider);

    let dpr_w = measure_logical(10.5, UiFont::Mono, "3.0×", s);
    if tc.cx.saturating_add(dpr_w + 8) < tc.max_x {
        let _ = draw_span(
            tc.buf,
            cw,
            ch,
            tc.cx,
            ty_mono,
            tc.max_x,
            10.5,
            UiFont::Mono,
            palette.text_muted,
            "3.0×",
            s,
        );
        tc.cx = tc.cx.saturating_add(dpr_w + 8);
    }
    tc.sep(&mut vp2, palette.divider);
    tc.dropdown(
        &mut vp2,
        &devtools.throttling,
        palette.text,
        palette.text_muted,
    );
    tc.sep(&mut vp2, palette.divider);
    draw_online_status(&mut tc, &mut vp2, palette.text, syn.is_dark);
    vp2.render_into_rgba(tc.buf, cw, ch);
}

fn draw_toolbar_chrome_icons(
    vp: &mut VectorPainter,
    bar: PixelRect,
    compare_split: bool,
    palette: &ShellPalette,
    accent: [u8; 4],
    syn: &SyntaxColors,
) -> u32 {
    let split_pill = PixelRect {
        x: bar.x.saturating_add(10),
        y: bar.y.saturating_add(bar.height.saturating_sub(24) / 2),
        width: 26,
        height: 24,
    };
    let pill_bg = if compare_split {
        [accent[0], accent[1], accent[2], 38]
    } else {
        syn.low_bg
    };
    let pill_border = if compare_split {
        accent
    } else {
        palette.border_hairline
    };
    vp.fill_rounded_rect(split_pill, 5.0, pill_bg);
    vp.stroke_rounded_rect(split_pill, 5.0, 1.0, pill_border);
    let icon_col = if compare_split {
        accent
    } else {
        palette.text_muted
    };
    let split_cx = f64::from(split_pill.x) + f64::from(split_pill.width) * 0.5;
    let split_cy = f64::from(split_pill.y) + f64::from(split_pill.height) * 0.5;
    draw_icon(
        vp,
        UiIcon::SplitPane,
        split_cx,
        split_cy,
        14.0,
        1.5,
        icon_col,
    );

    let right_start_x = bar.x.saturating_add(bar.width).saturating_sub(94);
    let icy = f64::from(bar.y) + f64::from(bar.height) * 0.5;
    for (idx, icon) in [UiIcon::RotateCcw, UiIcon::Crosshair, UiIcon::Close]
        .iter()
        .enumerate()
    {
        let icx = f64::from(right_start_x.saturating_add((idx as u32) * 28)) + 7.0;
        draw_icon(vp, *icon, icx, icy, 14.0, 1.5, palette.text_muted);
    }
    split_pill.x.saturating_add(split_pill.width + 10)
}

fn draw_toolbar_dims(tc: &mut ToolbarCursor<'_>, ty_mono: u32, palette: &ShellPalette) {
    if tc.cx.saturating_add(92) >= tc.max_x {
        return;
    }
    let box_y = tc
        .bar
        .y
        .saturating_add(tc.bar.height.saturating_sub(22) / 2);
    let w_box = PixelRect {
        x: tc.cx,
        y: box_y,
        width: 36,
        height: 22,
    };
    let h_box = PixelRect {
        x: tc.cx.saturating_add(50),
        y: box_y,
        width: 36,
        height: 22,
    };
    let mut vp = VectorPainter::new(tc.cw, tc.ch);
    vp.set_scale(tc.s);
    for b in [w_box, h_box] {
        vp.fill_rounded_rect(b, 4.0, palette.input_bg);
        vp.stroke_rounded_rect(b, 4.0, 1.0, palette.border_hairline);
    }
    vp.render_into_rgba(tc.buf, tc.cw, tc.ch);
    draw_centered_text(
        tc.buf,
        tc.cw,
        tc.ch,
        w_box,
        ty_mono,
        palette.text,
        "390",
        tc.s,
    );
    let _ = draw_span(
        tc.buf,
        tc.cw,
        tc.ch,
        tc.cx.saturating_add(39),
        tc.ty,
        tc.max_x,
        10.5,
        UiFont::Regular,
        palette.text_muted,
        "×",
        tc.s,
    );
    draw_centered_text(
        tc.buf,
        tc.cw,
        tc.ch,
        h_box,
        ty_mono,
        palette.text,
        "844",
        tc.s,
    );
    tc.cx = h_box.x.saturating_add(h_box.width + 8);
}

fn draw_online_status(
    tc: &mut ToolbarCursor<'_>,
    vp: &mut VectorPainter,
    text_col: [u8; 4],
    is_dark: bool,
) {
    let w = measure_logical(11.0, UiFont::Medium, "Online", tc.s);
    if tc.cx.saturating_add(w + 14) > tc.max_x {
        return;
    }
    let dot = if is_dark {
        [46, 194, 126, 255]
    } else {
        [22, 163, 74, 255]
    };
    let dot_cy = f64::from(tc.bar.y) + f64::from(tc.bar.height) * 0.5;
    vp.fill_circle(f64::from(tc.cx.saturating_add(4)), dot_cy, 3.0, dot);
    let _ = draw_span(
        tc.buf,
        tc.cw,
        tc.ch,
        tc.cx.saturating_add(11),
        tc.ty,
        tc.max_x,
        11.0,
        UiFont::Medium,
        text_col,
        "Online",
        tc.s,
    );
}

#[allow(clippy::too_many_arguments)]
fn draw_centered_text(
    buf: &mut [u8],
    cw: u32,
    ch: u32,
    rect: PixelRect,
    ty: u32,
    color: [u8; 4],
    text: &str,
    s: f32,
) {
    let tw = measure_logical(10.5, UiFont::Mono, text, s);
    let tx = rect.x.saturating_add(rect.width.saturating_sub(tw) / 2);
    let _ = draw_span(
        buf,
        cw,
        ch,
        tx,
        ty,
        rect.x.saturating_add(rect.width),
        10.5,
        UiFont::Mono,
        color,
        text,
        s,
    );
}

fn draw_bezel_free_frame(
    buf: &mut [u8],
    cw: u32,
    ch: u32,
    frame: PixelRect,
    palette: &ShellPalette,
    syn: &SyntaxColors,
    s: f32,
) {
    let mut vp = VectorPainter::new(cw, ch);
    vp.set_scale(s);
    let shadow_rect = PixelRect {
        width: frame.width.saturating_add(RESIZE_HANDLE_W),
        ..frame
    };
    vp.draw_shadow_stack(shadow_rect, 2.0, if syn.is_dark { 0.30 } else { 0.18 });
    let opaque_bg = [
        palette.content_bg[0],
        palette.content_bg[1],
        palette.content_bg[2],
        255,
    ];
    let border = if syn.is_dark {
        [255, 255, 255, 36]
    } else {
        [15, 23, 42, 36]
    };
    vp.fill_rect_alpha(frame, opaque_bg);
    vp.stroke_rounded_rect(frame, 1.0, 1.0, border);

    let handle = PixelRect {
        x: frame.x.saturating_add(frame.width),
        y: frame.y,
        width: RESIZE_HANDLE_W,
        height: frame.height,
    };
    let handle_bg = if syn.is_dark {
        [0x22, 0x26, 0x2E, 255]
    } else {
        [0xD4, 0xDB, 0xE6, 255]
    };
    vp.fill_rect_alpha(handle, handle_bg);
    let edge = PixelRect {
        x: handle.x.saturating_add(handle.width - 1),
        width: 1,
        ..handle
    };
    vp.fill_rect_alpha(edge, border);

    let grip_col = if syn.is_dark {
        [160, 168, 182, 190]
    } else {
        [92, 104, 122, 190]
    };
    let grip_h = 26u32.min(handle.height.saturating_sub(12));
    let grip_y = handle
        .y
        .saturating_add(handle.height.saturating_sub(grip_h) / 2);
    for dx in [4u32, 8u32] {
        let g = PixelRect {
            x: handle.x.saturating_add(dx),
            y: grip_y,
            width: 2,
            height: grip_h,
        };
        vp.fill_rounded_rect(g, 1.0, grip_col);
    }
    vp.render_into_rgba(buf, cw, ch);
}
