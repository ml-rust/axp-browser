//! DevTools Sources debugger panel painter (and re-export of Performance pane).

pub(crate) use crate::shell::devtools_perf::draw_performance_pane;

use crate::devtools::DevToolsState;
use crate::shell::devtools_paint::{SyntaxColors, hline, measure_logical, vline};
use crate::shell::font_vector::{UiFont, draw_text_styled, vertical_center_text_y};
use crate::shell::icons::{UiIcon, draw_icon};
use crate::shell::layout::PixelRect;
use crate::shell::paint::ShellPalette;
use crate::shell::vector::{VectorPainter, fill_rect, scale_rect, scale_u32};

const SOURCE_LINES: [&str; 14] = [
    "async function loadRoute(id) {",
    "  const endpoint = \"/api/maps/route\";",
    "  const trace = performance.now();",
    "",
    "  try {",
    "    const res = await fetch(endpoint);",
    "    if (!res.ok) {",
    "      return showCachedTrail(id);",
    "    }",
    "    return await res.json();",
    "  } finally {",
    "    markDuration(trace);",
    "  }",
    "}",
];

const FALLBACK_FILES: [&str; 5] = [
    "docs.browsr.dev",
    "index.html",
    "styles.css",
    "reader.js",
    "map.js",
];

const SIDEBAR_MIN_PANE_W: u32 = 720;
const SOURCES_SIDEBAR_W: u32 = 180;
const SOURCES_DEBUGGER_W: u32 = 220;
const SOURCES_HEADER_H: u32 = 36;
const SOURCES_ROW_H: u32 = 23;
const PAUSED_LINE_IDX: usize = 5;

struct SourcesLayout {
    show_sides: bool,
    sidebar: PixelRect,
    center: PixelRect,
    debugger: PixelRect,
}

impl SourcesLayout {
    fn compute(pane: PixelRect) -> Self {
        if pane.width < SIDEBAR_MIN_PANE_W {
            return Self {
                show_sides: false,
                sidebar: PixelRect::default(),
                center: pane,
                debugger: PixelRect::default(),
            };
        }
        let sidebar_w = SOURCES_SIDEBAR_W.min(pane.width / 4);
        let debug_w = SOURCES_DEBUGGER_W.min(pane.width / 3);
        let center_w = pane.width.saturating_sub(sidebar_w + debug_w);
        Self {
            show_sides: true,
            sidebar: PixelRect {
                x: pane.x,
                y: pane.y,
                width: sidebar_w,
                height: pane.height,
            },
            center: PixelRect {
                x: pane.x + sidebar_w,
                y: pane.y,
                width: center_w,
                height: pane.height,
            },
            debugger: PixelRect {
                x: pane.x + sidebar_w + center_w,
                y: pane.y,
                width: debug_w,
                height: pane.height,
            },
        }
    }
}

fn short_source_name(url: &str) -> &str {
    url.trim_end_matches('/')
        .rsplit('/')
        .next()
        .filter(|s| !s.is_empty())
        .unwrap_or(url)
}

fn resolve_source_labels(devtools: &DevToolsState) -> Vec<String> {
    if devtools.snapshot.sources.is_empty() {
        return FALLBACK_FILES.iter().map(|s| (*s).to_string()).collect();
    }
    devtools
        .snapshot
        .sources
        .iter()
        .take(9)
        .map(|entry| short_source_name(&entry.url).to_string())
        .collect()
}

fn active_source_index(labels: &[String]) -> usize {
    labels
        .iter()
        .position(|l| l == "reader.js")
        .unwrap_or_else(|| {
            labels
                .len()
                .saturating_sub(2)
                .min(labels.len().saturating_sub(1))
        })
}

#[allow(clippy::too_many_arguments)]
fn draw_sources_sidebar_labels(
    buf: &mut [u8],
    cw: u32,
    ch: u32,
    area: PixelRect,
    labels: &[String],
    active_idx: usize,
    row_h: u32,
    start_y: u32,
    palette: &ShellPalette,
    accent: [u8; 4],
    s: f32,
) {
    for (i, label) in labels.iter().enumerate() {
        let ry = start_y + (i as u32) * row_h;
        if ry + row_h > area.y + area.height {
            break;
        }
        let is_active = i == active_idx;
        let tx = area.x + if i == 0 { 30 } else { 40 };
        let font = if is_active {
            UiFont::Medium
        } else {
            UiFont::Regular
        };
        let ty = vertical_center_text_y(ry, row_h, 11.5, font);
        let color = if is_active { accent } else { palette.text };
        draw_text_styled(
            buf,
            cw,
            ch,
            scale_u32(tx, s),
            scale_u32(ty, s),
            scale_u32((area.x + area.width).saturating_sub(tx + 10), s),
            11.5 * s,
            font,
            color,
            label,
        );
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_sources_sidebar(
    buf: &mut [u8],
    cw: u32,
    ch: u32,
    area: PixelRect,
    devtools: &DevToolsState,
    palette: &ShellPalette,
    accent: [u8; 4],
    syn: &SyntaxColors,
    s: f32,
) {
    fill_rect(buf, cw, ch, scale_rect(area, s), syn.low_bg);
    vline(
        buf,
        cw,
        ch,
        PixelRect {
            x: area.x + area.width.saturating_sub(1),
            y: area.y,
            width: 1,
            height: area.height,
        },
        palette.divider,
        s,
    );

    let eye_y = vertical_center_text_y(area.y + 8, 18, 10.0, UiFont::Bold);
    draw_text_styled(
        buf,
        cw,
        ch,
        scale_u32(area.x + 12, s),
        scale_u32(eye_y, s),
        scale_u32(area.width.saturating_sub(20), s),
        10.0 * s,
        UiFont::Bold,
        palette.text_muted,
        "PAGE",
    );

    let labels = resolve_source_labels(devtools);
    let active_idx = active_source_index(&labels);
    let row_h = 26u32;
    let start_y = area.y + 32;

    let mut painter = VectorPainter::new(cw, ch);
    painter.set_scale(s);
    for (i, _label) in labels.iter().enumerate() {
        let ry = start_y + (i as u32) * row_h;
        if ry + row_h > area.y + area.height {
            break;
        }
        let is_active = i == active_idx;
        if is_active {
            painter.fill_rounded_rect(
                PixelRect {
                    x: area.x + 6,
                    y: ry + 1,
                    width: area.width.saturating_sub(12),
                    height: row_h - 2,
                },
                5.0,
                palette.tint,
            );
        }
        let icon = if i == 0 { UiIcon::Globe } else { UiIcon::Code };
        let icon_x = f64::from(area.x + if i == 0 { 18 } else { 28 });
        let icon_y = f64::from(ry) + f64::from(row_h) * 0.5;
        let icon_fg = if is_active {
            accent
        } else {
            palette.text_muted
        };
        draw_icon(&mut painter, icon, icon_x, icon_y, 13.0, 1.6, icon_fg);
    }
    painter.render_into_rgba(buf, cw, ch);

    draw_sources_sidebar_labels(
        buf, cw, ch, area, &labels, active_idx, row_h, start_y, palette, accent, s,
    );
}

#[allow(clippy::too_many_arguments)]
fn draw_sources_header(
    buf: &mut [u8],
    cw: u32,
    ch: u32,
    hdr: PixelRect,
    paused: bool,
    palette: &ShellPalette,
    accent: [u8; 4],
    syn: &SyntaxColors,
    s: f32,
) {
    fill_rect(buf, cw, ch, scale_rect(hdr, s), syn.head_bg);
    hline(
        buf,
        cw,
        ch,
        PixelRect {
            x: hdr.x,
            y: hdr.y + hdr.height.saturating_sub(1),
            width: hdr.width,
            height: 1,
        },
        palette.divider,
        s,
    );

    let file_y = vertical_center_text_y(hdr.y, hdr.height, 12.0, UiFont::Bold);
    draw_text_styled(
        buf,
        cw,
        ch,
        scale_u32(hdr.x + 14, s),
        scale_u32(file_y, s),
        scale_u32(hdr.width / 2, s),
        12.0 * s,
        UiFont::Bold,
        accent,
        "reader.js",
    );

    let (badge_txt, badge_fg, badge_bg) = if paused {
        ("Paused on line 48", syn.amber, syn.warn_bg)
    } else {
        ("Running", accent, palette.tint)
    };
    let bw = measure_logical(10.5, UiFont::Bold, badge_txt, s) + 18;
    let badge = PixelRect {
        x: (hdr.x + hdr.width).saturating_sub(bw + 12),
        y: hdr.y + 7,
        width: bw,
        height: hdr.height.saturating_sub(14),
    };
    let mut vp = VectorPainter::new(cw, ch);
    vp.set_scale(s);
    vp.fill_rounded_rect(badge, 11.0, badge_bg);
    vp.stroke_rounded_rect(
        badge,
        11.0,
        1.0,
        [badge_fg[0], badge_fg[1], badge_fg[2], 96],
    );
    vp.render_into_rgba(buf, cw, ch);

    let bty = vertical_center_text_y(badge.y, badge.height, 10.5, UiFont::Bold);
    draw_text_styled(
        buf,
        cw,
        ch,
        scale_u32(badge.x + 9, s),
        scale_u32(bty, s),
        scale_u32(badge.width.saturating_sub(14), s),
        10.5 * s,
        UiFont::Bold,
        badge_fg,
        badge_txt,
    );
}

#[allow(clippy::too_many_arguments)]
fn draw_source_code_rows(
    buf: &mut [u8],
    cw: u32,
    ch: u32,
    area: PixelRect,
    body_y: u32,
    paused: bool,
    palette: &ShellPalette,
    accent: [u8; 4],
    syn: &SyntaxColors,
    s: f32,
) {
    for (idx, line) in SOURCE_LINES.iter().enumerate() {
        let ry = body_y + (idx as u32) * SOURCES_ROW_H;
        if ry + SOURCES_ROW_H > area.y + area.height {
            break;
        }
        let num_str = (43 + idx).to_string();
        let num_y = vertical_center_text_y(ry, SOURCES_ROW_H, 11.0, UiFont::Mono);
        draw_text_styled(
            buf,
            cw,
            ch,
            scale_u32(area.x + 24, s),
            scale_u32(num_y, s),
            scale_u32(28, s),
            11.0 * s,
            UiFont::Mono,
            palette.text_muted,
            &num_str,
        );

        let code_color = if idx == PAUSED_LINE_IDX && paused {
            accent
        } else if idx % 3 == 1 {
            syn.blue
        } else {
            palette.text
        };
        let code_x = area.x + 58;
        let code_y = vertical_center_text_y(ry, SOURCES_ROW_H, 11.5, UiFont::Mono);
        draw_text_styled(
            buf,
            cw,
            ch,
            scale_u32(code_x, s),
            scale_u32(code_y, s),
            scale_u32((area.x + area.width).saturating_sub(code_x + 12), s),
            11.5 * s,
            UiFont::Mono,
            code_color,
            line,
        );
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_sources_code_viewer(
    buf: &mut [u8],
    cw: u32,
    ch: u32,
    area: PixelRect,
    devtools: &DevToolsState,
    palette: &ShellPalette,
    accent: [u8; 4],
    syn: &SyntaxColors,
    s: f32,
) {
    let hdr = PixelRect {
        x: area.x,
        y: area.y,
        width: area.width,
        height: SOURCES_HEADER_H.min(area.height),
    };
    draw_sources_header(
        buf,
        cw,
        ch,
        hdr,
        devtools.breakpoint_active,
        palette,
        accent,
        syn,
        s,
    );

    let body_y = hdr.y + hdr.height + 8;
    let paused = devtools.breakpoint_active;
    if paused {
        let ry = body_y + (PAUSED_LINE_IDX as u32) * SOURCES_ROW_H;
        if ry + SOURCES_ROW_H <= area.y + area.height {
            let mut vp = VectorPainter::new(cw, ch);
            vp.set_scale(s);
            vp.fill_rect_alpha(
                PixelRect {
                    x: area.x,
                    y: ry,
                    width: area.width,
                    height: SOURCES_ROW_H,
                },
                palette.tint,
            );
            vp.fill_circle(
                f64::from(area.x + 12),
                f64::from(ry) + f64::from(SOURCES_ROW_H) * 0.5,
                4.0,
                syn.red,
            );
            vp.render_into_rgba(buf, cw, ch);
        }
    }

    draw_source_code_rows(buf, cw, ch, area, body_y, paused, palette, accent, syn, s);
}

#[allow(clippy::too_many_arguments)]
fn draw_debugger_rows(
    buf: &mut [u8],
    cw: u32,
    ch: u32,
    area: PixelRect,
    x: u32,
    breakpoint_active: bool,
    palette: &ShellPalette,
    accent: [u8; 4],
    syn: &SyntaxColors,
    s: f32,
) {
    let bp_label = if breakpoint_active {
        "reader.js:48"
    } else {
        "No active breakpoint"
    };
    let rows: [(&str, bool, u32); 8] = [
        ("Call stack", true, 76),
        ("loadRoute  reader.js:48", false, 98),
        ("openStory  reader.js:21", false, 118),
        ("Scope", true, 146),
        ("id: 18", false, 168),
        ("endpoint: \"/api/maps/route\"", false, 188),
        ("Breakpoints", true, 214),
        (bp_label, false, 236),
    ];
    for (idx, (label, is_hdr, dy)) in rows.iter().enumerate() {
        let ry = area.y + dy;
        if ry + 18 > area.y + area.height {
            break;
        }
        let tx = if idx == 7 && breakpoint_active {
            x + 14
        } else {
            x
        };
        let font = if *is_hdr {
            UiFont::MonoMedium
        } else {
            UiFont::Mono
        };
        let ty = vertical_center_text_y(ry, 18, 11.0, font);
        let color = if *is_hdr {
            accent
        } else if idx == 5 {
            syn.blue
        } else {
            palette.text
        };
        draw_text_styled(
            buf,
            cw,
            ch,
            scale_u32(tx, s),
            scale_u32(ty, s),
            scale_u32((area.x + area.width).saturating_sub(tx + 8), s),
            11.0 * s,
            font,
            color,
            label,
        );
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_sources_debugger(
    buf: &mut [u8],
    cw: u32,
    ch: u32,
    area: PixelRect,
    devtools: &DevToolsState,
    palette: &ShellPalette,
    accent: [u8; 4],
    syn: &SyntaxColors,
    s: f32,
) {
    vline(
        buf,
        cw,
        ch,
        PixelRect {
            x: area.x,
            y: area.y,
            width: 1,
            height: area.height,
        },
        palette.divider,
        s,
    );
    let x = area.x + 14;
    let max_w = area.width.saturating_sub(24);
    let title_y = vertical_center_text_y(area.y + 8, 18, 10.0, UiFont::Bold);
    draw_text_styled(
        buf,
        cw,
        ch,
        scale_u32(x, s),
        scale_u32(title_y, s),
        scale_u32(max_w, s),
        10.0 * s,
        UiFont::Bold,
        palette.text_muted,
        "DEBUGGER",
    );

    let chip_txt = if devtools.breakpoint_active {
        "Resume"
    } else {
        "Pause on line 48"
    };
    let chip_w = (measure_logical(11.0, UiFont::Medium, chip_txt, s) + 24).min(max_w);
    let chip = PixelRect {
        x,
        y: area.y + 32,
        width: chip_w,
        height: 26,
    };
    let mut vp = VectorPainter::new(cw, ch);
    vp.set_scale(s);
    vp.fill_rounded_rect(chip, 6.0, palette.tint);
    vp.stroke_rounded_rect(chip, 6.0, 1.0, [accent[0], accent[1], accent[2], 140]);
    let bp_row_y = area.y + 236;
    if devtools.breakpoint_active && bp_row_y + 18 <= area.y + area.height {
        vp.fill_circle(f64::from(x + 4), f64::from(bp_row_y + 9), 3.5, syn.red);
    }
    vp.render_into_rgba(buf, cw, ch);

    let cty = vertical_center_text_y(chip.y, chip.height, 11.0, UiFont::Medium);
    draw_text_styled(
        buf,
        cw,
        ch,
        scale_u32(chip.x + 12, s),
        scale_u32(cty, s),
        scale_u32(chip.width.saturating_sub(18), s),
        11.0 * s,
        UiFont::Medium,
        accent,
        chip_txt,
    );

    draw_debugger_rows(
        buf,
        cw,
        ch,
        area,
        x,
        devtools.breakpoint_active,
        palette,
        accent,
        syn,
        s,
    );
}

/// Paint the DevTools Sources & Debugger pane.
#[allow(clippy::too_many_arguments)]
pub(crate) fn draw_sources_pane(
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
    let layout = SourcesLayout::compute(pane);
    if layout.show_sides {
        draw_sources_sidebar(
            buf,
            cw,
            ch,
            layout.sidebar,
            devtools,
            palette,
            accent,
            syn,
            s,
        );
    }
    draw_sources_code_viewer(
        buf,
        cw,
        ch,
        layout.center,
        devtools,
        palette,
        accent,
        syn,
        s,
    );
    if layout.show_sides {
        draw_sources_debugger(
            buf,
            cw,
            ch,
            layout.debugger,
            devtools,
            palette,
            accent,
            syn,
            s,
        );
    }
}
