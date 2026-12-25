//! DevTools Console studio panel painter.

use axp_browser_proto::DevToolsConsoleEntry;

use crate::devtools::DevToolsState;
use crate::shell::devtools_paint::{SyntaxColors, hline, measure_logical};
use crate::shell::font_vector::{UiFont, draw_text_styled, vertical_center_text_y};
use crate::shell::icons::{UiIcon, draw_icon};
use crate::shell::layout::PixelRect;
use crate::shell::paint::ShellPalette;
use crate::shell::vector::{VectorPainter, fill_rect, scale_rect, scale_u32};

const TOOLBAR_H: u32 = 36;
const ROW_H: u32 = 34;
const REPL_H: u32 = 68;

/// Draw the full Console studio panel inside `pane`.
#[allow(clippy::too_many_arguments)]
pub(crate) fn draw_console_pane(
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
    if pane.width == 0 || pane.height == 0 {
        return;
    }
    fill_rect(buf, cw, ch, scale_rect(pane, s), palette.panel);
    draw_console_toolbar(buf, cw, ch, pane, devtools, palette, accent, syn, s);

    let body_y = pane.y.saturating_add(TOOLBAR_H);
    let repl_h = REPL_H.min(pane.height.saturating_sub(TOOLBAR_H));
    let body_h = pane.height.saturating_sub(TOOLBAR_H + repl_h);

    let body = PixelRect {
        x: pane.x,
        y: body_y,
        width: pane.width,
        height: body_h,
    };
    draw_console_rows(buf, cw, ch, body, devtools, palette, accent, syn, s);

    if repl_h >= 40 {
        let repl = PixelRect {
            x: pane.x,
            y: body_y.saturating_add(body_h),
            width: pane.width,
            height: repl_h,
        };
        draw_repl_footer(buf, cw, ch, repl, palette, accent, s);
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_console_toolbar(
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
    let bar = PixelRect {
        x: pane.x,
        y: pane.y,
        width: pane.width,
        height: TOOLBAR_H.min(pane.height),
    };
    fill_rect(buf, cw, ch, scale_rect(bar, s), syn.low_bg);
    hline(
        buf,
        cw,
        ch,
        PixelRect {
            x: bar.x,
            y: bar.y + bar.height.saturating_sub(1),
            width: bar.width,
            height: 1,
        },
        palette.divider,
        s,
    );

    let chips = ["All", "Info", "Warnings", "Errors"];
    let right_end = bar.x.saturating_add(bar.width);
    draw_toolbar_chips_and_icons(buf, cw, ch, bar, &chips, devtools, palette, accent, s);
    draw_toolbar_labels(
        buf, cw, ch, bar, &chips, right_end, devtools, palette, accent, s,
    );
}

#[allow(clippy::too_many_arguments)]
fn draw_toolbar_chips_and_icons(
    buf: &mut [u8],
    cw: u32,
    ch: u32,
    bar: PixelRect,
    chips: &[&str],
    devtools: &DevToolsState,
    palette: &ShellPalette,
    accent: [u8; 4],
    s: f32,
) {
    let mut vp = VectorPainter::new(cw, ch);
    vp.set_scale(s);
    let mut cx = bar.x.saturating_add(12);
    for label in chips {
        let w = measure_logical(10.5, UiFont::Medium, label, s).saturating_add(16);
        let crect = PixelRect {
            x: cx,
            y: bar.y.saturating_add(7),
            width: w,
            height: 22,
        };
        if devtools.console_filter.eq_ignore_ascii_case(label) {
            vp.fill_rounded_rect(crect, 5.0, palette.tint);
            vp.stroke_rounded_rect(crect, 5.0, 1.0, accent);
        } else {
            vp.stroke_rounded_rect(crect, 5.0, 1.0, palette.border_hairline);
        }
        cx = cx.saturating_add(w + 6);
    }
    let cy = f64::from(bar.y) + f64::from(bar.height) * 0.5;
    let right_end = bar.x.saturating_add(bar.width);
    draw_icon(
        &mut vp,
        UiIcon::Trash,
        f64::from(right_end.saturating_sub(20)),
        cy,
        13.0,
        1.7,
        palette.text_muted,
    );
    draw_icon(
        &mut vp,
        UiIcon::RotateCcw,
        f64::from(right_end.saturating_sub(48)),
        cy,
        13.0,
        1.7,
        palette.text_muted,
    );
    vp.render_into_rgba(buf, cw, ch);
}

#[allow(clippy::too_many_arguments)]
fn draw_toolbar_labels(
    buf: &mut [u8],
    cw: u32,
    ch: u32,
    bar: PixelRect,
    chips: &[&str],
    right_end: u32,
    devtools: &DevToolsState,
    palette: &ShellPalette,
    accent: [u8; 4],
    s: f32,
) {
    let mut tx = bar.x.saturating_add(12);
    let ty = vertical_center_text_y(bar.y, bar.height, 10.5, UiFont::Medium);
    for label in chips {
        let w = measure_logical(10.5, UiFont::Medium, label, s).saturating_add(16);
        let col = if devtools.console_filter.eq_ignore_ascii_case(label) {
            accent
        } else {
            palette.text_muted
        };
        draw_text_styled(
            buf,
            cw,
            ch,
            scale_u32(tx + 8, s),
            scale_u32(ty, s),
            scale_u32(w.saturating_sub(10), s),
            10.5 * s,
            UiFont::Medium,
            col,
            label,
        );
        tx = tx.saturating_add(w + 6);
    }
    if bar.width >= 360 {
        let fw = measure_logical(10.5, UiFont::Regular, "Main frame", s);
        let fx = right_end.saturating_sub(fw + 68);
        if fx > tx.saturating_add(8) {
            let fy = vertical_center_text_y(bar.y, bar.height, 10.5, UiFont::Regular);
            draw_text_styled(
                buf,
                cw,
                ch,
                scale_u32(fx, s),
                scale_u32(fy, s),
                scale_u32(fw + 8, s),
                10.5 * s,
                UiFont::Regular,
                palette.text_muted,
                "Main frame",
            );
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_console_rows(
    buf: &mut [u8],
    cw: u32,
    ch: u32,
    body: PixelRect,
    devtools: &DevToolsState,
    palette: &ShellPalette,
    accent: [u8; 4],
    syn: &SyntaxColors,
    s: f32,
) {
    if body.height == 0 || body.width == 0 {
        return;
    }
    let filtered: Vec<&DevToolsConsoleEntry> = devtools
        .snapshot
        .console
        .iter()
        .filter(|e| matches_console_filter(&e.level, &devtools.console_filter))
        .collect();

    if filtered.is_empty() {
        let y = body.y.saturating_add(18);
        draw_text_styled(
            buf,
            cw,
            ch,
            scale_u32(body.x.saturating_add(20), s),
            scale_u32(y, s),
            scale_u32(body.width.saturating_sub(32), s),
            12.0 * s,
            UiFont::Regular,
            palette.text_muted,
            "No matching messages",
        );
        return;
    }

    let max_rows = (body.height / ROW_H) as usize;
    let start = filtered.len().saturating_sub(max_rows);
    for (vis_idx, entry) in filtered[start..].iter().enumerate() {
        let ry = body
            .y
            .saturating_add((vis_idx as u32).saturating_mul(ROW_H));
        draw_one_console_row(
            buf,
            cw,
            ch,
            PixelRect {
                x: body.x,
                y: ry,
                width: body.width,
                height: ROW_H,
            },
            entry,
            palette,
            accent,
            syn,
            s,
        );
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_one_console_row(
    buf: &mut [u8],
    cw: u32,
    ch: u32,
    row: PixelRect,
    entry: &DevToolsConsoleEntry,
    palette: &ShellPalette,
    accent: [u8; 4],
    syn: &SyntaxColors,
    s: f32,
) {
    let (bg, icon, icon_col, msg_col) = level_visuals(&entry.level, palette, accent, syn);
    fill_rect(buf, cw, ch, scale_rect(row, s), bg);
    hline(buf, cw, ch, row, palette.divider, s);

    let mut vp = VectorPainter::new(cw, ch);
    vp.set_scale(s);
    draw_icon(
        &mut vp,
        icon,
        f64::from(row.x.saturating_add(18)),
        f64::from(row.y) + f64::from(ROW_H) * 0.5,
        14.0,
        1.8,
        icon_col,
    );
    vp.render_into_rgba(buf, cw, ch);

    let src_w = entry.source.as_deref().map_or(0, |src| {
        measure_logical(11.0, UiFont::Mono, src, s).saturating_add(24)
    });
    let msg_x = row.x.saturating_add(36);
    let msg_max = row.width.saturating_sub(48).saturating_sub(src_w);
    let my = vertical_center_text_y(row.y, ROW_H, 12.0, UiFont::Mono);
    draw_text_styled(
        buf,
        cw,
        ch,
        scale_u32(msg_x, s),
        scale_u32(my, s),
        scale_u32(msg_max, s),
        12.0 * s,
        UiFont::Mono,
        msg_col,
        &entry.message,
    );

    if let Some(src) = entry.source.as_deref() {
        let sx = row
            .x
            .saturating_add(row.width)
            .saturating_sub(src_w.saturating_sub(6));
        let sy = vertical_center_text_y(row.y, ROW_H, 11.0, UiFont::Mono);
        draw_text_styled(
            buf,
            cw,
            ch,
            scale_u32(sx, s),
            scale_u32(sy, s),
            scale_u32(src_w, s),
            11.0 * s,
            UiFont::Mono,
            syn.blue,
            src,
        );
    }
}

fn draw_repl_footer(
    buf: &mut [u8],
    cw: u32,
    ch: u32,
    repl: PixelRect,
    palette: &ShellPalette,
    accent: [u8; 4],
    s: f32,
) {
    fill_rect(buf, cw, ch, scale_rect(repl, s), palette.panel);
    hline(buf, cw, ch, repl, palette.divider, s);

    let input_h = 34u32.min(repl.height);
    let mut vp = VectorPainter::new(cw, ch);
    vp.set_scale(s);
    draw_icon(
        &mut vp,
        UiIcon::ChevronRight,
        f64::from(repl.x.saturating_add(18)),
        f64::from(repl.y) + f64::from(input_h) * 0.5,
        15.0,
        2.0,
        accent,
    );

    let pills_y = repl.y.saturating_add(input_h);
    let pills = ["document.title", "location.host", "$0"];
    if repl.height >= 58 {
        let mut px = repl.x.saturating_add(14);
        for label in pills {
            let pw = measure_logical(11.0, UiFont::MonoMedium, label, s).saturating_add(18);
            if px.saturating_add(pw + 10) > repl.x.saturating_add(repl.width) {
                break;
            }
            let prect = PixelRect {
                x: px,
                y: pills_y.saturating_add(2),
                width: pw,
                height: 24,
            };
            vp.fill_rounded_rect(prect, 6.0, palette.tint);
            vp.stroke_rounded_rect(prect, 6.0, 1.0, accent);
            px = px.saturating_add(pw + 8);
        }
    }
    vp.render_into_rgba(buf, cw, ch);

    let py = vertical_center_text_y(repl.y, input_h, 12.0, UiFont::Mono);
    draw_text_styled(
        buf,
        cw,
        ch,
        scale_u32(repl.x.saturating_add(36), s),
        scale_u32(py, s),
        scale_u32(repl.width.saturating_sub(48), s),
        12.0 * s,
        UiFont::Mono,
        palette.text_muted,
        "Enter expression…",
    );

    if repl.height >= 58 {
        let mut tx = repl.x.saturating_add(14);
        let pty = vertical_center_text_y(pills_y.saturating_add(2), 24, 11.0, UiFont::MonoMedium);
        for label in pills {
            let pw = measure_logical(11.0, UiFont::MonoMedium, label, s).saturating_add(18);
            if tx.saturating_add(pw + 10) > repl.x.saturating_add(repl.width) {
                break;
            }
            draw_text_styled(
                buf,
                cw,
                ch,
                scale_u32(tx.saturating_add(9), s),
                scale_u32(pty, s),
                scale_u32(pw.saturating_sub(12), s),
                11.0 * s,
                UiFont::MonoMedium,
                accent,
                label,
            );
            tx = tx.saturating_add(pw + 8);
        }
    }
}

fn matches_console_filter(level: &str, filter: &str) -> bool {
    if filter.is_empty() || filter.eq_ignore_ascii_case("All") {
        return true;
    }
    if filter.eq_ignore_ascii_case("Info") {
        return level.eq_ignore_ascii_case("info")
            || level.eq_ignore_ascii_case("log")
            || level.eq_ignore_ascii_case("cmd")
            || level.eq_ignore_ascii_case("result");
    }
    if filter.eq_ignore_ascii_case("Warnings") {
        return level.eq_ignore_ascii_case("warn") || level.eq_ignore_ascii_case("warning");
    }
    if filter.eq_ignore_ascii_case("Errors") {
        return level.eq_ignore_ascii_case("error");
    }
    true
}

fn level_visuals(
    level: &str,
    palette: &ShellPalette,
    accent: [u8; 4],
    syn: &SyntaxColors,
) -> ([u8; 4], UiIcon, [u8; 4], [u8; 4]) {
    if level.eq_ignore_ascii_case("error") {
        (syn.bad_bg, UiIcon::Close, syn.red, syn.red)
    } else if level.eq_ignore_ascii_case("warn") || level.eq_ignore_ascii_case("warning") {
        (syn.warn_bg, UiIcon::AlertTriangle, syn.amber, syn.amber)
    } else if level.eq_ignore_ascii_case("cmd") {
        (palette.panel, UiIcon::ChevronRight, syn.blue, syn.blue)
    } else if level.eq_ignore_ascii_case("result") {
        (palette.panel, UiIcon::ChevronLeft, accent, accent)
    } else {
        (
            palette.panel,
            UiIcon::Code,
            palette.text_muted,
            palette.text,
        )
    }
}
