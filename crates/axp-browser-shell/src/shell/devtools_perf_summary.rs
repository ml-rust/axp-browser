//! DevTools Performance profiler summary donut chart, legend, and selected task details.

use std::f64::consts::{FRAC_PI_2, TAU};

use vello_cpu::kurbo::{Arc, BezPath, Point, Shape};

use crate::shell::devtools_paint::{SyntaxColors, measure_logical, vline};
use crate::shell::devtools_perf::{PerfCat, PerfColors, TOTAL_MS};
use crate::shell::font_vector::{UiFont, draw_text_styled, vertical_center_text_y};
use crate::shell::layout::PixelRect;
use crate::shell::paint::ShellPalette;
use crate::shell::vector::{VectorPainter, scale_u32};

const SUMMARY_W: u32 = 260;

const SUMMARY_SLICES: [(f32, &str, PerfCat); 5] = [
    (214.0, "Loading", PerfCat::Loading),
    (280.0, "Scripting", PerfCat::Scripting),
    (120.0, "Rendering", PerfCat::Rendering),
    (65.0, "Painting", PerfCat::Painting),
    (121.0, "Idle", PerfCat::Idle),
];

/// Paint the vector donut chart and category legend swatches for the summary pane.
pub(crate) fn draw_summary_vectors(
    vp: &mut VectorPainter,
    area_x: u32,
    summary_y: u32,
    palette: &ShellPalette,
    colors: &PerfColors,
) {
    let cx = f64::from(area_x + 36);
    let cy = f64::from(summary_y + 56);
    let r = 28.0;
    let stroke_w = 10.0;
    let mut angle = -FRAC_PI_2;
    let mut boundaries = [0.0f64; 5];
    for (idx, (ms, _name, cat)) in SUMMARY_SLICES.iter().enumerate() {
        boundaries[idx] = angle;
        let sweep = (f64::from(*ms) / f64::from(TOTAL_MS)) * TAU;
        let arc = Arc::new(Point::new(cx, cy), (r, r), angle, sweep, 0.0);
        vp.stroke_path(&arc.to_path(0.1), stroke_w, colors.cat_bg(*cat));
        angle += sweep;
    }
    for b in boundaries {
        let (sin_a, cos_a) = b.sin_cos();
        let mut sep = BezPath::new();
        sep.move_to(Point::new(cx + (r - 6.0) * cos_a, cy + (r - 6.0) * sin_a));
        sep.line_to(Point::new(cx + (r + 6.0) * cos_a, cy + (r + 6.0) * sin_a));
        vp.stroke_path(&sep, 1.5, palette.content_bg);
    }
    let legend_x = area_x + 84;
    let legend_y0 = summary_y + 24;
    for (idx, (_ms, _name, cat)) in SUMMARY_SLICES.iter().enumerate() {
        let sw = PixelRect {
            x: legend_x,
            y: legend_y0 + idx as u32 * 14 + 3,
            width: 8,
            height: 8,
        };
        vp.fill_rounded_rect(sw, 1.5, colors.cat_bg(*cat));
    }
}

/// Paint the summary donut labels, legend rows, divider, and selected task detail pane.
#[allow(clippy::too_many_arguments)]
pub(crate) fn draw_summary_and_details(
    buf: &mut [u8],
    cw: u32,
    ch: u32,
    area_x: u32,
    area_w: u32,
    summary_y: u32,
    pane_bottom: u32,
    palette: &ShellPalette,
    syn: &SyntaxColors,
    s: f32,
) {
    let summary_h = pane_bottom.saturating_sub(summary_y);
    draw_text_styled(
        buf,
        cw,
        ch,
        scale_u32(area_x, s),
        scale_u32(summary_y + 8, s),
        scale_u32(SUMMARY_W, s),
        11.0 * s,
        UiFont::Medium,
        palette.text_muted,
        "Summary",
    );
    let total_label = "800 ms";
    let tw = measure_logical(11.5, UiFont::Bold, total_label, s);
    let cx = area_x + 36;
    let cy = summary_y + 56;
    draw_text_styled(
        buf,
        cw,
        ch,
        scale_u32(cx.saturating_sub(tw / 2), s),
        scale_u32(
            vertical_center_text_y(cy.saturating_sub(8), 16, 11.5, UiFont::Bold),
            s,
        ),
        scale_u32(tw + 4, s),
        11.5 * s,
        UiFont::Bold,
        palette.text,
        total_label,
    );
    let legend_x = area_x + 84;
    for (idx, (ms, name, _cat)) in SUMMARY_SLICES.iter().enumerate() {
        let ly = summary_y + 24 + idx as u32 * 14;
        let ms_text = format!("{} ms", *ms as u32);
        let ty = vertical_center_text_y(ly, 14, 10.5, UiFont::Mono);
        draw_text_styled(
            buf,
            cw,
            ch,
            scale_u32(legend_x + 14, s),
            scale_u32(ty, s),
            scale_u32(48, s),
            10.5 * s,
            UiFont::Mono,
            palette.text,
            &ms_text,
        );
        draw_text_styled(
            buf,
            cw,
            ch,
            scale_u32(legend_x + 64, s),
            scale_u32(vertical_center_text_y(ly, 14, 10.5, UiFont::Regular), s),
            scale_u32(104, s),
            10.5 * s,
            UiFont::Regular,
            palette.text_muted,
            name,
        );
    }
    let div_x = area_x + SUMMARY_W;
    if area_w <= SUMMARY_W + 40 {
        return;
    }
    let div_r = PixelRect {
        x: div_x,
        y: summary_y,
        width: 1,
        height: summary_h,
    };
    vline(buf, cw, ch, div_r, palette.divider, s);
    draw_selected_task(
        buf,
        cw,
        ch,
        div_x + 18,
        area_w.saturating_sub(SUMMARY_W + 18),
        summary_y,
        palette,
        syn,
        s,
    );
}

#[allow(clippy::too_many_arguments)]
fn draw_selected_task(
    buf: &mut [u8],
    cw: u32,
    ch: u32,
    dx: u32,
    dw: u32,
    summary_y: u32,
    palette: &ShellPalette,
    syn: &SyntaxColors,
    s: f32,
) {
    draw_text_styled(
        buf,
        cw,
        ch,
        scale_u32(dx, s),
        scale_u32(summary_y + 8, s),
        scale_u32(dw, s),
        11.0 * s,
        UiFont::Medium,
        palette.text_muted,
        "Selected Task",
    );
    let title = "Parse HTML";
    let title_w = measure_logical(14.0, UiFont::Bold, title, s);
    draw_text_styled(
        buf,
        cw,
        ch,
        scale_u32(dx, s),
        scale_u32(summary_y + 24, s),
        scale_u32(title_w + 4, s),
        14.0 * s,
        UiFont::Bold,
        palette.text,
        title,
    );
    draw_text_styled(
        buf,
        cw,
        ch,
        scale_u32(dx + title_w + 10, s),
        scale_u32(summary_y + 27, s),
        scale_u32(dw.saturating_sub(title_w + 10), s),
        11.0 * s,
        UiFont::Regular,
        palette.text_muted,
        "0 ms to 214 ms",
    );
    draw_text_styled(
        buf,
        cw,
        ch,
        scale_u32(dx, s),
        scale_u32(summary_y + 44, s),
        scale_u32(dw, s),
        11.0 * s,
        UiFont::Mono,
        palette.text,
        "Duration: 214.2 ms (Self: 48.6 ms)  \u{00b7}  Start: 0.1 ms  \u{00b7}  End: 214.3 ms",
    );
    draw_text_styled(
        buf,
        cw,
        ch,
        scale_u32(dx, s),
        scale_u32(summary_y + 61, s),
        scale_u32(dw, s),
        11.0 * s,
        UiFont::Mono,
        syn.blue,
        "docs.browsr.dev/architecture:12",
    );
    draw_text_styled(
        buf,
        cw,
        ch,
        scale_u32(dx, s),
        scale_u32(summary_y + 78, s),
        scale_u32(dw, s),
        11.0 * s,
        UiFont::Regular,
        syn.red,
        "Long task took 214.2 ms (exceeded budget of 50 ms)",
    );
}
