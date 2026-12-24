//! DevTools Performance flamegraph and memory snapshot panel painter.

use crate::devtools::DevToolsState;
use crate::shell::devtools_paint::{SyntaxColors, hline, measure_logical, vline};
use crate::shell::font_vector::{UiFont, draw_text_styled, vertical_center_text_y};
use crate::shell::layout::PixelRect;
use crate::shell::paint::ShellPalette;
use crate::shell::vector::{VectorPainter, scale_u32};

const PERF_LANES: [(u32, u32, &str); 4] = [
    (0, 214, "Parse HTML"),
    (222, 156, "Layout"),
    (389, 185, "Script"),
    (591, 186, "Paint"),
];

const PERF_TOTAL_MS: f32 = 800.0;

fn draw_perf_sparkline(
    vp: &mut VectorPainter,
    area_x: u32,
    area_w: u32,
    spark_base_y: u32,
    accent: [u8; 4],
    syn: &SyntaxColors,
) {
    let bar_count = 90u32;
    let step = area_w as f32 / bar_count as f32;
    for i in 0..bar_count {
        let phase = (i as f32 * 8.0).sin().powi(2);
        let burst = if i % 15 < 10 { 1.0 } else { 0.36 };
        let h = ((0.35 + phase) * 34.0 * burst).round().clamp(3.0, 46.0) as u32;
        let bx = area_x + (i as f32 * step).round() as u32;
        let bw = (step.floor().max(1.0) as u32).saturating_sub(1).max(1);
        let color = if i % 6 == 0 { syn.vio } else { accent };
        vp.fill_rounded_rect(
            PixelRect {
                x: bx,
                y: spark_base_y.saturating_sub(h),
                width: bw,
                height: h,
            },
            1.0,
            color,
        );
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_perf_lanes(
    vp: &mut VectorPainter,
    area_x: u32,
    area_w: u32,
    lane_y: u32,
    selected_lane: usize,
    palette: &ShellPalette,
    accent: [u8; 4],
    syn: &SyntaxColors,
) {
    let lane_colors = [palette.text_muted, syn.vio, syn.blue, accent];
    let lane_h = 26u32;
    for (idx, (start_ms, dur_ms, _name)) in PERF_LANES.iter().enumerate() {
        let lx = area_x + ((*start_ms as f32 / PERF_TOTAL_MS) * area_w as f32).round() as u32;
        let lw = ((*dur_ms as f32 / PERF_TOTAL_MS) * area_w as f32)
            .round()
            .max(12.0) as u32;
        let col = lane_colors[idx];
        if idx == selected_lane {
            vp.fill_rounded_rect(
                PixelRect {
                    x: lx,
                    y: lane_y.saturating_sub(4),
                    width: lw,
                    height: 3,
                },
                1.0,
                col,
            );
        }
        vp.fill_rounded_rect(
            PixelRect {
                x: lx,
                y: lane_y,
                width: lw,
                height: lane_h,
            },
            4.0,
            col,
        );
        for tier in 0..3u32 {
            let alpha = ((0.68 - tier as f32 * 0.14) * 255.0).round() as u8;
            let segs = tier + 2;
            let seg_w = lw / segs;
            let sy = lane_y + lane_h + 4 + tier * 20;
            for z in 0..segs {
                vp.fill_rounded_rect(
                    PixelRect {
                        x: lx + z * seg_w,
                        y: sy,
                        width: seg_w.saturating_sub(2).max(2),
                        height: 16,
                    },
                    2.5,
                    [col[0], col[1], col[2], alpha],
                );
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_perf_ruler(
    buf: &mut [u8],
    cw: u32,
    ch: u32,
    area_x: u32,
    area_w: u32,
    ruler_y: u32,
    grid_h: u32,
    palette: &ShellPalette,
    s: f32,
) {
    for j in 0..=8u32 {
        let gx = area_x + (area_w * j) / 8;
        vline(
            buf,
            cw,
            ch,
            PixelRect {
                x: gx,
                y: ruler_y + 14,
                width: 1,
                height: grid_h,
            },
            palette.divider,
            s,
        );
        let label = format!("{} ms", j * 100);
        let lw = measure_logical(10.0, UiFont::Mono, &label, s);
        let lx = if j == 8 { gx.saturating_sub(lw) } else { gx };
        draw_text_styled(
            buf,
            cw,
            ch,
            scale_u32(lx, s),
            scale_u32(ruler_y, s),
            scale_u32(lw + 4, s),
            10.0 * s,
            UiFont::Mono,
            palette.text_muted,
            &label,
        );
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_perf_memory_snapshot(
    buf: &mut [u8],
    cw: u32,
    ch: u32,
    right_x: u32,
    right_w: u32,
    strip_y: u32,
    devtools: &DevToolsState,
    palette: &ShellPalette,
    syn: &SyntaxColors,
    s: f32,
) {
    let p = &devtools.snapshot.perf;
    draw_text_styled(
        buf,
        cw,
        ch,
        scale_u32(right_x, s),
        scale_u32(strip_y + 10, s),
        scale_u32(right_w, s),
        10.0 * s,
        UiFont::Bold,
        palette.text_muted,
        "MEMORY SNAPSHOT",
    );
    let line1 = format!("layout {} us   ·   paint {} us", p.layout_us, p.paint_us);
    let line2 = format!(
        "script {} us   ·   frame {} KB",
        p.script_us,
        p.frame_bytes / 1024
    );
    draw_text_styled(
        buf,
        cw,
        ch,
        scale_u32(right_x, s),
        scale_u32(strip_y + 29, s),
        scale_u32(right_w, s),
        11.5 * s,
        UiFont::Mono,
        syn.blue,
        &line1,
    );
    draw_text_styled(
        buf,
        cw,
        ch,
        scale_u32(right_x, s),
        scale_u32(strip_y + 49, s),
        scale_u32(right_w, s),
        11.5 * s,
        UiFont::Mono,
        palette.text,
        &line2,
    );
}

#[allow(clippy::too_many_arguments)]
fn draw_perf_summary_strip(
    buf: &mut [u8],
    cw: u32,
    ch: u32,
    area_x: u32,
    area_w: u32,
    strip_y: u32,
    selected_lane: usize,
    devtools: &DevToolsState,
    palette: &ShellPalette,
    accent: [u8; 4],
    syn: &SyntaxColors,
    s: f32,
) {
    hline(
        buf,
        cw,
        ch,
        PixelRect {
            x: area_x,
            y: strip_y,
            width: area_w,
            height: 1,
        },
        palette.divider,
        s,
    );
    let left_w = area_w / 2;
    let right_x = area_x + left_w + 16;
    let right_w = area_w.saturating_sub(left_w + 16);
    let (st, dur, name) = PERF_LANES[selected_lane];

    draw_text_styled(
        buf,
        cw,
        ch,
        scale_u32(area_x, s),
        scale_u32(strip_y + 10, s),
        scale_u32(left_w, s),
        10.0 * s,
        UiFont::Bold,
        palette.text_muted,
        "SELECTED TASK",
    );
    draw_text_styled(
        buf,
        cw,
        ch,
        scale_u32(area_x, s),
        scale_u32(strip_y + 26, s),
        scale_u32(left_w, s),
        15.0 * s,
        UiFont::Bold,
        palette.text,
        name,
    );
    let timing = format!("Start {st} ms  ·  Duration {dur} ms");
    draw_text_styled(
        buf,
        cw,
        ch,
        scale_u32(area_x, s),
        scale_u32(strip_y + 49, s),
        scale_u32(left_w, s),
        11.5 * s,
        UiFont::Mono,
        accent,
        &timing,
    );

    if right_w > 100 {
        draw_perf_memory_snapshot(
            buf, cw, ch, right_x, right_w, strip_y, devtools, palette, syn, s,
        );
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_perf_header(
    buf: &mut [u8],
    cw: u32,
    ch: u32,
    area_x: u32,
    area_w: u32,
    hdr_y: u32,
    devtools: &DevToolsState,
    palette: &ShellPalette,
    s: f32,
) {
    let p = &devtools.snapshot.perf;
    let meta = format!(
        "800 ms · Main frame · {} DOM nodes · {} KB",
        p.dom_nodes,
        p.frame_bytes / 1024
    );
    let meta_w = measure_logical(11.5, UiFont::Mono, &meta, s);
    let title_ty = vertical_center_text_y(hdr_y, 24, 15.0, UiFont::Bold);
    draw_text_styled(
        buf,
        cw,
        ch,
        scale_u32(area_x, s),
        scale_u32(title_ty, s),
        scale_u32(area_w.saturating_sub(meta_w + 16), s),
        15.0 * s,
        UiFont::Bold,
        palette.text,
        "Page load",
    );
    if area_w > meta_w + 110 {
        let meta_ty = vertical_center_text_y(hdr_y, 24, 11.5, UiFont::Mono);
        draw_text_styled(
            buf,
            cw,
            ch,
            scale_u32((area_x + area_w).saturating_sub(meta_w), s),
            scale_u32(meta_ty, s),
            scale_u32(meta_w + 4, s),
            11.5 * s,
            UiFont::Mono,
            palette.text_muted,
            &meta,
        );
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_perf_lane_labels(
    buf: &mut [u8],
    cw: u32,
    ch: u32,
    area_x: u32,
    area_w: u32,
    lane_y: u32,
    syn: &SyntaxColors,
    s: f32,
) {
    let label_fg = if syn.is_dark {
        [17, 25, 34, 255]
    } else {
        [255, 255, 255, 255]
    };
    for (start_ms, dur_ms, name) in PERF_LANES {
        let lx = area_x + ((start_ms as f32 / PERF_TOTAL_MS) * area_w as f32).round() as u32;
        let lw = ((dur_ms as f32 / PERF_TOTAL_MS) * area_w as f32)
            .round()
            .max(12.0) as u32;
        let ty = vertical_center_text_y(lane_y, 26, 11.5, UiFont::Bold);
        draw_text_styled(
            buf,
            cw,
            ch,
            scale_u32(lx + 8, s),
            scale_u32(ty, s),
            scale_u32(lw.saturating_sub(12), s),
            11.5 * s,
            UiFont::Bold,
            label_fg,
            name,
        );
    }
}

/// Paint the DevTools Performance trace & Memory snapshot pane.
#[allow(clippy::too_many_arguments)]
pub(crate) fn draw_performance_pane(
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
    if pane.width < 120 || pane.height < 120 {
        return;
    }
    let pad_x = if pane.width >= 600 { 24 } else { 14 };
    let area_x = pane.x + pad_x;
    let area_w = pane.width.saturating_sub(pad_x * 2);
    let hdr_y = pane.y + 12;

    draw_perf_header(buf, cw, ch, area_x, area_w, hdr_y, devtools, palette, s);

    let ruler_y = hdr_y + 38;
    let grid_h = 166u32.min(pane.height.saturating_sub(140));
    draw_perf_ruler(buf, cw, ch, area_x, area_w, ruler_y, grid_h, palette, s);

    let selected_lane = devtools.selected_perf_lane.min(PERF_LANES.len() - 1);
    let spark_base_y = ruler_y + 60;
    let lane_y = spark_base_y + 14;
    let mut vp = VectorPainter::new(cw, ch);
    vp.set_scale(s);
    draw_perf_sparkline(&mut vp, area_x, area_w, spark_base_y, accent, syn);
    draw_perf_lanes(
        &mut vp,
        area_x,
        area_w,
        lane_y,
        selected_lane,
        palette,
        accent,
        syn,
    );
    vp.render_into_rgba(buf, cw, ch);

    draw_perf_lane_labels(buf, cw, ch, area_x, area_w, lane_y, syn, s);

    let strip_y = (ruler_y + 178).min((pane.y + pane.height).saturating_sub(74));
    if strip_y + 62 <= pane.y + pane.height {
        draw_perf_summary_strip(
            buf,
            cw,
            ch,
            area_x,
            area_w,
            strip_y,
            selected_lane,
            devtools,
            palette,
            accent,
            syn,
            s,
        );
    }
}
