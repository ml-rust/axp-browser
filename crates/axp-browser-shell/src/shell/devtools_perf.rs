//! DevTools Performance profiler flame chart, overview, milestones, and summary pane.

use vello_cpu::kurbo::{BezPath, Point};

use crate::devtools::DevToolsState;
use crate::shell::devtools_paint::{SyntaxColors, hline, measure_logical, vline};
use crate::shell::devtools_perf_summary::{draw_summary_and_details, draw_summary_vectors};
use crate::shell::font_vector::{UiFont, draw_text_styled, vertical_center_text_y};
use crate::shell::layout::PixelRect;
use crate::shell::paint::ShellPalette;
use crate::shell::vector::{VectorPainter, scale_u32};

pub(crate) const TOTAL_MS: f32 = 800.0;
const PADDING_X: u32 = 14;
const RULER_H: u32 = 18;
const OVERVIEW_H: u32 = 34;
const MILESTONE_H: u32 = 18;
const MAIN_HDR_H: u32 = 16;
const BAR_H: u32 = 18;
const BAR_GAP: u32 = 2;
const MAIN_ROWS: u32 = 4;
const GPU_H: u32 = 22;

#[derive(Clone, Copy)]
pub(crate) enum PerfCat {
    Task,
    Loading,
    Scripting,
    Rendering,
    Painting,
    Idle,
}

#[derive(Clone, Copy)]
enum MilestoneKind {
    Green,
    Blue,
    Red,
}

struct PerfBar {
    row: u32,
    start_ms: f32,
    end_ms: f32,
    cat: PerfCat,
    label: &'static str,
    selected: bool,
    long_task: bool,
}

struct PerfLayout {
    area_x: u32,
    area_w: u32,
    ruler_y: u32,
    overview_y: u32,
    milestone_y: u32,
    main_y: u32,
    rows_y: u32,
    gpu_y: u32,
    summary_y: u32,
    pane_bottom: u32,
}

impl PerfLayout {
    fn from_pane(pane: PixelRect) -> Self {
        let ruler_y = pane.y;
        let overview_y = ruler_y + RULER_H;
        let milestone_y = overview_y + OVERVIEW_H + 1;
        let main_y = milestone_y + MILESTONE_H + 1;
        let rows_y = main_y + MAIN_HDR_H + 4;
        let bars_h = MAIN_ROWS * BAR_H + (MAIN_ROWS - 1) * BAR_GAP;
        let gpu_y = rows_y + bars_h + 6;
        Self {
            area_x: pane.x + PADDING_X,
            area_w: pane.width.saturating_sub(PADDING_X * 2),
            ruler_y,
            overview_y,
            milestone_y,
            main_y,
            rows_y,
            gpu_y,
            summary_y: gpu_y + GPU_H + 1,
            pane_bottom: pane.y + pane.height,
        }
    }
}

const fn bar(row: u32, start_ms: f32, end_ms: f32, cat: PerfCat, label: &'static str) -> PerfBar {
    PerfBar {
        row,
        start_ms,
        end_ms,
        cat,
        label,
        selected: false,
        long_task: false,
    }
}

pub(crate) struct PerfColors {
    loading: [u8; 4],
    loading_fg: [u8; 4],
    scripting: [u8; 4],
    scripting_fg: [u8; 4],
    rendering: [u8; 4],
    rendering_fg: [u8; 4],
    painting: [u8; 4],
    painting_fg: [u8; 4],
    idle: [u8; 4],
    task_bg: [u8; 4],
    task_border: [u8; 4],
    task_fg: [u8; 4],
    selected_border: [u8; 4],
    sel_band: [u8; 4],
    sel_edge: [u8; 4],
    ms_green: [u8; 4],
    ms_blue: [u8; 4],
    ms_red: [u8; 4],
}

const MILESTONES: [(f32, &str, MilestoneKind); 4] = [
    (32.0, "FP", MilestoneKind::Green),
    (108.0, "FCP", MilestoneKind::Green),
    (386.0, "DCL", MilestoneKind::Blue),
    (722.0, "L", MilestoneKind::Red),
];

const PERF_BARS: [PerfBar; 20] = [
    PerfBar {
        row: 0,
        start_ms: 0.0,
        end_ms: 214.0,
        cat: PerfCat::Task,
        label: "Task",
        selected: true,
        long_task: true,
    },
    bar(0, 220.0, 414.0, PerfCat::Task, "Task"),
    bar(0, 420.0, 594.0, PerfCat::Task, "Task"),
    bar(0, 600.0, 718.0, PerfCat::Task, "Task"),
    PerfBar {
        row: 1,
        start_ms: 0.0,
        end_ms: 214.0,
        cat: PerfCat::Loading,
        label: "Parse HTML",
        selected: true,
        long_task: false,
    },
    bar(1, 220.0, 414.0, PerfCat::Scripting, "Evaluate Script"),
    bar(1, 420.0, 488.0, PerfCat::Rendering, "Recalculate Style"),
    bar(1, 490.0, 594.0, PerfCat::Rendering, "Layout"),
    bar(1, 600.0, 642.0, PerfCat::Painting, "Pre-Paint"),
    bar(1, 644.0, 718.0, PerfCat::Painting, "Paint"),
    bar(2, 4.0, 64.0, PerfCat::Scripting, "Evaluate Script"),
    bar(2, 66.0, 136.0, PerfCat::Rendering, "Parse Stylesheet"),
    bar(2, 138.0, 210.0, PerfCat::Scripting, "Execute script.js"),
    bar(2, 220.0, 410.0, PerfCat::Scripting, "reader.js"),
    bar(2, 490.0, 548.0, PerfCat::Rendering, "Layout"),
    bar(2, 550.0, 594.0, PerfCat::Rendering, "Layout"),
    bar(2, 644.0, 718.0, PerfCat::Painting, "Composite Layers"),
    bar(3, 36.0, 64.0, PerfCat::Rendering, "12 ms"),
    bar(3, 228.0, 388.0, PerfCat::Scripting, "initApp"),
    bar(3, 390.0, 406.0, PerfCat::Scripting, "renderDom"),
];

const GPU_SPANS: [(f32, f32); 3] = [(618.0, 642.0), (646.0, 654.0), (658.0, 698.0)];

impl PerfColors {
    fn from_theme(palette: &ShellPalette, syn: &SyntaxColors) -> Self {
        if syn.is_dark {
            Self {
                loading: [0x3b, 0x6e, 0xa5, 255],
                loading_fg: [0xf1, 0xf6, 0xf8, 255],
                scripting: [0xa6, 0x7c, 0x2e, 255],
                scripting_fg: [0xf1, 0xf6, 0xf8, 255],
                rendering: [0x6e, 0x52, 0xa3, 255],
                rendering_fg: [0xf1, 0xf6, 0xf8, 255],
                painting: [0x1f, 0x7a, 0x5c, 255],
                painting_fg: [0xf1, 0xf6, 0xf8, 255],
                idle: [72, 86, 98, 255],
                task_bg: syn.head_bg,
                task_border: [76, 92, 108, 255],
                task_fg: palette.text,
                selected_border: syn.blue,
                sel_band: [96, 165, 250, 38],
                sel_edge: [96, 165, 250, 128],
                ms_green: [78, 204, 150, 255],
                ms_blue: [112, 174, 255, 255],
                ms_red: [245, 118, 112, 255],
            }
        } else {
            Self {
                loading: [0x8c, 0xb8, 0xf0, 255],
                loading_fg: [0x14, 0x21, 0x2b, 255],
                scripting: [0xf5, 0xd3, 0x76, 255],
                scripting_fg: [0x14, 0x21, 0x2b, 255],
                rendering: [0xb9, 0x9e, 0xf2, 255],
                rendering_fg: [0x14, 0x21, 0x2b, 255],
                painting: [0x39, 0x94, 0x74, 255],
                painting_fg: [255, 255, 255, 255],
                idle: [196, 206, 214, 255],
                task_bg: syn.head_bg,
                task_border: palette.divider,
                task_fg: palette.text,
                selected_border: syn.blue,
                sel_band: [59, 130, 246, 36],
                sel_edge: [39, 93, 188, 120],
                ms_green: [28, 152, 102, 255],
                ms_blue: [39, 93, 188, 255],
                ms_red: [194, 52, 54, 255],
            }
        }
    }

    pub(crate) fn cat_bg(&self, cat: PerfCat) -> [u8; 4] {
        match cat {
            PerfCat::Task => self.task_bg,
            PerfCat::Loading => self.loading,
            PerfCat::Scripting => self.scripting,
            PerfCat::Rendering => self.rendering,
            PerfCat::Painting => self.painting,
            PerfCat::Idle => self.idle,
        }
    }

    fn cat_fg(&self, cat: PerfCat) -> [u8; 4] {
        match cat {
            PerfCat::Task => self.task_fg,
            PerfCat::Loading => self.loading_fg,
            PerfCat::Scripting => self.scripting_fg,
            PerfCat::Rendering => self.rendering_fg,
            PerfCat::Painting => self.painting_fg,
            PerfCat::Idle => self.task_fg,
        }
    }

    fn milestone(&self, kind: MilestoneKind) -> [u8; 4] {
        match kind {
            MilestoneKind::Green => self.ms_green,
            MilestoneKind::Blue => self.ms_blue,
            MilestoneKind::Red => self.ms_red,
        }
    }
}

fn ms_to_x(area_x: u32, area_w: u32, ms: f32) -> u32 {
    area_x + ((ms / TOTAL_MS) * area_w as f32).round().max(0.0) as u32
}

fn ms_span_rect(area_x: u32, area_w: u32, y: u32, h: u32, start_ms: f32, end_ms: f32) -> PixelRect {
    let x0 = ms_to_x(area_x, area_w, start_ms);
    let x1 = ms_to_x(area_x, area_w, end_ms);
    PixelRect {
        x: x0,
        y,
        width: x1.saturating_sub(x0).max(2),
        height: h,
    }
}

fn with_alpha(c: [u8; 4], alpha: u8) -> [u8; 4] {
    [c[0], c[1], c[2], alpha]
}

fn draw_dashed_vline(vp: &mut VectorPainter, x: f64, y0: f64, y1: f64, rgba: [u8; 4]) {
    let mut path = BezPath::new();
    let mut y = y0;
    while y < y1 {
        let seg_end = (y + 3.0).min(y1);
        path.move_to(Point::new(x, y));
        path.line_to(Point::new(x, seg_end));
        y += 6.0;
    }
    vp.stroke_path(&path, 1.0, rgba);
}

#[allow(clippy::too_many_arguments)]
fn draw_label(
    buf: &mut [u8],
    cw: u32,
    ch: u32,
    x: u32,
    y: u32,
    w: u32,
    size: f32,
    font: UiFont,
    color: [u8; 4],
    text: &str,
    s: f32,
) {
    draw_text_styled(
        buf,
        cw,
        ch,
        scale_u32(x, s),
        scale_u32(y, s),
        scale_u32(w, s),
        size * s,
        font,
        color,
        text,
    );
}

fn draw_cpu_overview(vp: &mut VectorPainter, lay: &PerfLayout, colors: &PerfColors) {
    let base_y = lay.overview_y + OVERVIEW_H;
    let bar_count = 100u32;
    let step = lay.area_w as f32 / bar_count as f32;
    for i in 0..bar_count {
        let ms = (i as f32 + 0.5) * (TOTAL_MS / bar_count as f32);
        let wave =
            ((i as f32 * 0.7).sin().abs() * 0.45 + (i as f32 * 1.9).cos().abs() * 0.35).min(1.0);
        let (frac, color) = if ms < 105.0 {
            (0.42 + wave * 0.44, colors.loading)
        } else if ms < 215.0 {
            let c = if i % 3 == 0 {
                colors.loading
            } else {
                colors.scripting
            };
            (0.55 + wave * 0.38, c)
        } else if ms < 415.0 {
            (0.28 + wave * 0.46, colors.scripting)
        } else if ms < 595.0 {
            (0.36 + wave * 0.42, colors.rendering)
        } else if ms < 720.0 {
            (0.22 + wave * 0.38, colors.painting)
        } else {
            (0.08, colors.idle)
        };
        let bh = (frac * (OVERVIEW_H as f32 - 8.0)).round().clamp(2.0, 26.0) as u32;
        let bx = lay.area_x + (i as f32 * step).round() as u32;
        let bw = (step.floor() as u32).saturating_sub(1).max(1);
        let r = PixelRect {
            x: bx,
            y: base_y.saturating_sub(bh + 2),
            width: bw,
            height: bh,
        };
        vp.fill_rounded_rect(r, 0.5, color);
    }
    let sel = ms_span_rect(
        lay.area_x,
        lay.area_w,
        lay.overview_y,
        OVERVIEW_H,
        95.0,
        215.0,
    );
    vp.fill_rect_alpha(sel, colors.sel_band);
    vp.fill_rect_alpha(
        PixelRect {
            x: sel.x,
            y: sel.y,
            width: 1,
            height: sel.height,
        },
        colors.sel_edge,
    );
    vp.fill_rect_alpha(
        PixelRect {
            x: sel.x + sel.width,
            y: sel.y,
            width: 1,
            height: sel.height,
        },
        colors.sel_edge,
    );
}

fn draw_milestone_badges_and_lines(vp: &mut VectorPainter, lay: &PerfLayout, colors: &PerfColors) {
    let badge_y = lay.milestone_y + 2;
    let line_y0 = f64::from(lay.milestone_y + MILESTONE_H);
    let line_y1 = f64::from(lay.gpu_y + GPU_H);
    for (ms, label, kind) in MILESTONES {
        let mx = ms_to_x(lay.area_x, lay.area_w, ms);
        let col = colors.milestone(kind);
        let bw = match label.len() {
            1 => 14,
            2 => 20,
            _ => 26,
        };
        let bx = mx.min((lay.area_x + lay.area_w).saturating_sub(bw));
        vp.fill_rounded_rect(
            PixelRect {
                x: bx,
                y: badge_y,
                width: bw,
                height: 14,
            },
            2.0,
            col,
        );
        draw_dashed_vline(
            vp,
            f64::from(mx) + 0.5,
            line_y0,
            line_y1,
            with_alpha(col, 115),
        );
    }
}

fn draw_flame_and_gpu_shapes(vp: &mut VectorPainter, lay: &PerfLayout, colors: &PerfColors) {
    for bar in PERF_BARS {
        let y = lay.rows_y + bar.row * (BAR_H + BAR_GAP);
        let rect = ms_span_rect(lay.area_x, lay.area_w, y, BAR_H, bar.start_ms, bar.end_ms);
        vp.fill_rounded_rect(rect, 2.0, colors.cat_bg(bar.cat));
        if matches!(bar.cat, PerfCat::Task) && !bar.selected {
            vp.stroke_rounded_rect(rect, 2.0, 1.0, colors.task_border);
        }
        if bar.selected {
            vp.stroke_rounded_rect(rect, 2.0, 1.0, colors.selected_border);
        }
        if bar.long_task {
            let corner_w = 10u32.min(rect.width);
            let corner = PixelRect {
                x: rect.x + rect.width.saturating_sub(corner_w),
                y: rect.y,
                width: corner_w,
                height: 3,
            };
            vp.fill_rounded_rect_radii(corner, (0.0, 2.0, 0.0, 0.0), colors.ms_red);
        }
    }
    for (start_ms, end_ms) in GPU_SPANS {
        let rect = ms_span_rect(lay.area_x, lay.area_w, lay.gpu_y + 4, 14, start_ms, end_ms);
        vp.fill_rounded_rect(rect, 2.0, colors.painting);
    }
}

fn draw_ruler_and_grid(
    buf: &mut [u8],
    cw: u32,
    ch: u32,
    lay: &PerfLayout,
    palette: &ShellPalette,
    s: f32,
) {
    let grid_h = (lay.gpu_y + GPU_H).saturating_sub(lay.ruler_y + RULER_H);
    for j in 0..=8u32 {
        let gx = lay.area_x + (lay.area_w * j) / 8;
        let line = PixelRect {
            x: gx,
            y: lay.ruler_y + RULER_H,
            width: 1,
            height: grid_h,
        };
        vline(buf, cw, ch, line, palette.divider, s);
        let label = format!("{} ms", j * 100);
        let lw = measure_logical(9.5, UiFont::Mono, &label, s);
        let lx = if j == 8 {
            gx.saturating_sub(lw)
        } else if j == 0 {
            gx
        } else {
            gx.saturating_sub(lw / 2)
        };
        let ty = vertical_center_text_y(lay.ruler_y, RULER_H, 9.5, UiFont::Mono);
        draw_label(
            buf,
            cw,
            ch,
            lx,
            ty,
            lw + 4,
            9.5,
            UiFont::Mono,
            palette.text_muted,
            &label,
            s,
        );
    }
}

fn draw_labels_and_chrome(
    buf: &mut [u8],
    cw: u32,
    ch: u32,
    lay: &PerfLayout,
    palette: &ShellPalette,
    colors: &PerfColors,
    s: f32,
) {
    draw_label(
        buf,
        cw,
        ch,
        lay.area_x + 2,
        lay.overview_y + 2,
        36,
        9.5,
        UiFont::Medium,
        palette.text_muted,
        "CPU",
        s,
    );
    let badge_fg = [255, 255, 255, 255];
    for (ms, label, _kind) in MILESTONES {
        let mx = ms_to_x(lay.area_x, lay.area_w, ms);
        let bw = match label.len() {
            1 => 14,
            2 => 20,
            _ => 26,
        };
        let bx = mx.min((lay.area_x + lay.area_w).saturating_sub(bw));
        let ty = vertical_center_text_y(lay.milestone_y + 2, 14, 9.0, UiFont::Bold);
        let lw = measure_logical(9.0, UiFont::Bold, label, s);
        let tx = bx + bw.saturating_sub(lw) / 2;
        draw_label(
            buf,
            cw,
            ch,
            tx,
            ty,
            bw,
            9.0,
            UiFont::Bold,
            badge_fg,
            label,
            s,
        );
    }
    let hdr_ty = vertical_center_text_y(lay.main_y, MAIN_HDR_H, 10.5, UiFont::Medium);
    draw_label(
        buf,
        cw,
        ch,
        lay.area_x,
        hdr_ty,
        120,
        10.5,
        UiFont::Medium,
        palette.text_muted,
        "Main Thread",
        s,
    );
    for b in PERF_BARS {
        let y = lay.rows_y + b.row * (BAR_H + BAR_GAP);
        let rect = ms_span_rect(lay.area_x, lay.area_w, y, BAR_H, b.start_ms, b.end_ms);
        if rect.width < 38 {
            continue;
        }
        let ty = vertical_center_text_y(y, BAR_H, 10.0, UiFont::Medium);
        draw_label(
            buf,
            cw,
            ch,
            rect.x + 5,
            ty,
            rect.width.saturating_sub(8),
            10.0,
            UiFont::Medium,
            colors.cat_fg(b.cat),
            b.label,
            s,
        );
    }
    let gpu_ty = vertical_center_text_y(lay.gpu_y, GPU_H, 10.5, UiFont::Medium);
    draw_label(
        buf,
        cw,
        ch,
        lay.area_x,
        gpu_ty,
        48,
        10.5,
        UiFont::Medium,
        palette.text_muted,
        "GPU",
        s,
    );
}

fn draw_section_dividers(
    buf: &mut [u8],
    cw: u32,
    ch: u32,
    pane: PixelRect,
    lay: &PerfLayout,
    divider: [u8; 4],
    s: f32,
) {
    let ys = [
        lay.overview_y + OVERVIEW_H,
        lay.milestone_y + MILESTONE_H,
        lay.gpu_y - 1,
        lay.summary_y - 1,
    ];
    for y in ys {
        hline(
            buf,
            cw,
            ch,
            PixelRect {
                x: pane.x,
                y,
                width: pane.width,
                height: 1,
            },
            divider,
            s,
        );
    }
}

/// Paint the DevTools Performance profiler flame chart, overview, and summary pane.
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
    let _ = (devtools, accent);
    if pane.width < 120 || pane.height < 120 {
        return;
    }
    let lay = PerfLayout::from_pane(pane);
    let colors = PerfColors::from_theme(palette, syn);

    draw_ruler_and_grid(buf, cw, ch, &lay, palette, s);
    draw_section_dividers(buf, cw, ch, pane, &lay, palette.divider, s);

    let mut vp = VectorPainter::new(cw, ch);
    vp.set_scale(s);
    draw_cpu_overview(&mut vp, &lay, &colors);
    draw_milestone_badges_and_lines(&mut vp, &lay, &colors);
    draw_flame_and_gpu_shapes(&mut vp, &lay, &colors);
    let show_summary = lay.summary_y + 72 <= lay.pane_bottom;
    if show_summary {
        draw_summary_vectors(&mut vp, lay.area_x, lay.summary_y, palette, &colors);
    }
    vp.render_into_rgba(buf, cw, ch);

    draw_labels_and_chrome(buf, cw, ch, &lay, palette, &colors, s);
    if show_summary {
        draw_summary_and_details(
            buf,
            cw,
            ch,
            lay.area_x,
            lay.area_w,
            lay.summary_y,
            lay.pane_bottom,
            palette,
            syn,
            s,
        );
    }
}
