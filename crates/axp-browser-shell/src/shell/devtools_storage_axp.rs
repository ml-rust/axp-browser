//! DevTools Application Storage/Security and AXP Semantic Inspector painters.

use crate::devtools::DevToolsState;
use crate::shell::devtools_paint::{SyntaxColors, hline, measure_logical, vline};
use crate::shell::font_vector::{UiFont, draw_text_styled, vertical_center_text_y};
use crate::shell::icons::{UiIcon, draw_icon};
use crate::shell::layout::PixelRect;
use crate::shell::paint::ShellPalette;
use crate::shell::vector::{VectorPainter, scale_u32};

const STORAGE_SUBTABS: [(&str, &str); 3] = [
    ("Cookies", "cookie"),
    ("Local storage", "local"),
    ("Session storage", "session"),
];

const AXP_EVENT_COUNT: usize = 4;

fn active_page_label(devtools: &DevToolsState) -> &str {
    let title = devtools.snapshot.title.trim();
    if !title.is_empty() {
        return title;
    }
    let origin = extract_origin(&devtools.snapshot.url);
    if !origin.is_empty() {
        origin
    } else {
        "Active page"
    }
}

fn axp_event_rows(
    devtools: &DevToolsState,
) -> [(&'static str, String, &'static str); AXP_EVENT_COUNT] {
    let page_label = active_page_label(devtools);
    let node_count = devtools.snapshot.axp_summary.len();
    let observe_summary = if node_count > 0 {
        format!("{node_count} semantic nodes in snapshot")
    } else {
        "Awaiting snapshot".to_owned()
    };
    let find_summary = if devtools.snapshot.title.trim().is_empty() {
        "Awaiting document title".to_owned()
    } else {
        format!("Active title \"{page_label}\"")
    };
    let query_summary = if devtools.snapshot.url.trim().is_empty() {
        "No active URL".to_owned()
    } else {
        extract_origin(&devtools.snapshot.url).to_owned()
    };
    let capture_summary = if node_count > 0 {
        "Snapshot active · redacted".to_owned()
    } else {
        "Not captured".to_owned()
    };
    let status = if node_count > 0 { "live" } else { "—" };
    [
        ("browser.observe", observe_summary, status),
        ("browser.find", find_summary, status),
        ("browser.query", query_summary, status),
        ("browser.capture", capture_summary, "—"),
    ]
}

fn extract_origin(url: &str) -> &str {
    let trimmed = url.trim();
    if trimmed.is_empty() {
        return "docs.browsr.dev";
    }
    let after_scheme = trimmed.split_once("://").map_or(trimmed, |(_s, rest)| rest);
    after_scheme
        .split('/')
        .next()
        .filter(|h| !h.is_empty())
        .unwrap_or("docs.browsr.dev")
}

fn default_storage_rows(subtab: u8) -> Vec<(&'static str, &'static str)> {
    match subtab {
        0 => vec![("session", "[HttpOnly · hidden]"), ("locale", "en-MY")],
        1 => vec![("story", "18"), ("reading-mode", "system")],
        _ => vec![("page", "fuji"), ("scroll-y", "312")],
    }
}

fn resolve_storage_rows(devtools: &DevToolsState, subtab: u8) -> Vec<(String, String)> {
    let scope_key = STORAGE_SUBTABS[usize::from(subtab).min(2)].1;
    let filtered: Vec<(String, String)> = devtools
        .snapshot
        .storage
        .iter()
        .filter(|e| e.scope.eq_ignore_ascii_case(scope_key))
        .take(12)
        .map(|e| (e.key.clone(), e.value_preview.clone()))
        .collect();
    if filtered.is_empty() {
        default_storage_rows(subtab)
            .into_iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect()
    } else {
        filtered
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_storage_header(
    buf: &mut [u8],
    cw: u32,
    ch: u32,
    area_x: u32,
    area_w: u32,
    y: u32,
    devtools: &DevToolsState,
    palette: &ShellPalette,
    accent: [u8; 4],
    s: f32,
) {
    let eyebrow = format!("PERSONAL · {}", extract_origin(&devtools.snapshot.url));
    let ey_y = vertical_center_text_y(y, 24, 10.5, UiFont::Bold);
    draw_text_styled(
        buf,
        cw,
        ch,
        scale_u32(area_x, s),
        scale_u32(ey_y, s),
        scale_u32(area_w / 2, s),
        10.5 * s,
        UiFont::Bold,
        palette.text_muted,
        &eyebrow,
    );

    let badge_txt = "TLS 1.3 · Sandboxed · Secrets hidden";
    let bw = measure_logical(10.5, UiFont::Medium, badge_txt, s) + 32;
    if area_w > bw + 160 {
        let bx = (area_x + area_w).saturating_sub(bw);
        let badge = PixelRect {
            x: bx,
            y,
            width: bw,
            height: 24,
        };
        let mut vp = VectorPainter::new(cw, ch);
        vp.set_scale(s);
        vp.fill_rounded_rect(badge, 12.0, palette.tint);
        vp.stroke_rounded_rect(badge, 12.0, 1.0, [accent[0], accent[1], accent[2], 100]);
        draw_icon(
            &mut vp,
            UiIcon::Lock,
            f64::from(bx + 12),
            f64::from(y) + 12.0,
            12.0,
            1.7,
            accent,
        );
        vp.render_into_rgba(buf, cw, ch);

        let bty = vertical_center_text_y(badge.y, badge.height, 10.5, UiFont::Medium);
        draw_text_styled(
            buf,
            cw,
            ch,
            scale_u32(bx + 23, s),
            scale_u32(bty, s),
            scale_u32(bw.saturating_sub(28), s),
            10.5 * s,
            UiFont::Medium,
            accent,
            badge_txt,
        );
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_storage_chips(
    buf: &mut [u8],
    cw: u32,
    ch: u32,
    area_x: u32,
    chip_y: u32,
    active: u8,
    palette: &ShellPalette,
    accent: [u8; 4],
    syn: &SyntaxColors,
    s: f32,
) {
    let chip_h = 28u32;
    let mut cx = area_x;
    let mut rects = [PixelRect::default(); 3];
    let mut vp = VectorPainter::new(cw, ch);
    vp.set_scale(s);
    for (idx, (label, _scope)) in STORAGE_SUBTABS.iter().enumerate() {
        let w = (measure_logical(11.5, UiFont::Medium, label, s) + 28).max(108);
        let rect = PixelRect {
            x: cx,
            y: chip_y,
            width: w,
            height: chip_h,
        };
        rects[idx] = rect;
        if idx == usize::from(active) {
            vp.fill_rounded_rect(rect, 7.0, palette.tint);
            vp.stroke_rounded_rect(rect, 7.0, 1.0, [accent[0], accent[1], accent[2], 140]);
        } else {
            vp.fill_rounded_rect(rect, 7.0, syn.low_bg);
            vp.stroke_rounded_rect(rect, 7.0, 1.0, palette.border_hairline);
        }
        cx += w + 8;
    }
    vp.render_into_rgba(buf, cw, ch);

    for (idx, (label, _scope)) in STORAGE_SUBTABS.iter().enumerate() {
        let rect = rects[idx];
        let fg = if idx == usize::from(active) {
            accent
        } else {
            palette.text_muted
        };
        let ty = vertical_center_text_y(rect.y, rect.height, 11.5, UiFont::Medium);
        draw_text_styled(
            buf,
            cw,
            ch,
            scale_u32(rect.x + 14, s),
            scale_u32(ty, s),
            scale_u32(rect.width.saturating_sub(20), s),
            11.5 * s,
            UiFont::Medium,
            fg,
            label,
        );
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_storage_table(
    buf: &mut [u8],
    cw: u32,
    ch: u32,
    tbl: PixelRect,
    rows: &[(String, String)],
    palette: &ShellPalette,
    syn: &SyntaxColors,
    s: f32,
) {
    let key_w = 210u32.min(tbl.width / 2);
    let val_x = tbl.x + key_w + 16;
    let val_w = tbl.width.saturating_sub(key_w + 16);
    let cell = |buf: &mut [u8], x, y, w, sz, font, col, txt: &str| {
        draw_text_styled(
            buf,
            cw,
            ch,
            scale_u32(x, s),
            scale_u32(y, s),
            scale_u32(w, s),
            sz * s,
            font,
            col,
            txt,
        );
    };
    let sep = |buf: &mut [u8], y: u32| {
        let r = PixelRect {
            x: tbl.x,
            y,
            width: tbl.width,
            height: 1,
        };
        hline(buf, cw, ch, r, palette.divider, s);
    };
    cell(
        buf,
        tbl.x + 4,
        tbl.y,
        key_w,
        10.0,
        UiFont::Bold,
        palette.text_muted,
        "KEY",
    );
    cell(
        buf,
        val_x,
        tbl.y,
        val_w,
        10.0,
        UiFont::Bold,
        palette.text_muted,
        "VALUE",
    );
    sep(buf, tbl.y + 18);
    let row_h = 34u32;
    for (idx, (key, val)) in rows.iter().enumerate() {
        let ry = tbl.y + 20 + (idx as u32) * row_h;
        if ry + row_h > tbl.y + tbl.height {
            break;
        }
        let ty = vertical_center_text_y(ry, row_h, 12.0, UiFont::Mono);
        let kw = key_w.saturating_sub(8);
        cell(buf, tbl.x + 4, ty, kw, 12.0, UiFont::Mono, syn.blue, key);
        cell(buf, val_x, ty, val_w, 12.0, UiFont::Mono, palette.text, val);
        sep(buf, ry + row_h.saturating_sub(1));
    }
}

/// Paint the DevTools Application Storage & Security pane.
#[allow(clippy::too_many_arguments)]
pub(crate) fn draw_storage_pane(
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
    if pane.width < 120 || pane.height < 90 {
        return;
    }
    let area_x = pane.x + 20;
    let area_w = pane.width.saturating_sub(40);
    let active = devtools.storage_subtab.min(2);
    draw_storage_header(
        buf,
        cw,
        ch,
        area_x,
        area_w,
        pane.y + 14,
        devtools,
        palette,
        accent,
        s,
    );
    let chip_y = pane.y + 48;
    draw_storage_chips(buf, cw, ch, area_x, chip_y, active, palette, accent, syn, s);
    let rows = resolve_storage_rows(devtools, active);
    let tbl_y = chip_y + 52;
    let tbl = PixelRect {
        x: area_x,
        y: tbl_y,
        width: area_w,
        height: (pane.y + pane.height).saturating_sub(tbl_y),
    };
    draw_storage_table(buf, cw, ch, tbl, &rows, palette, syn, s);
}

#[allow(clippy::too_many_arguments)]
fn draw_axp_timeline_col(
    buf: &mut [u8],
    cw: u32,
    ch: u32,
    col: PixelRect,
    events: &[(&'static str, String, &'static str); AXP_EVENT_COUNT],
    selected: usize,
    palette: &ShellPalette,
    accent: [u8; 4],
    syn: &SyntaxColors,
    s: f32,
) {
    let card_h = 52u32;
    let gap = 8u32;
    let mut vp = VectorPainter::new(cw, ch);
    vp.set_scale(s);
    for (idx, _) in events.iter().enumerate() {
        let cy = col.y + (idx as u32) * (card_h + gap);
        if cy + card_h > col.y + col.height {
            break;
        }
        let card = PixelRect {
            x: col.x,
            y: cy,
            width: col.width,
            height: card_h,
        };
        let is_sel = idx == selected;
        vp.fill_rounded_rect(card, 8.0, if is_sel { palette.tint } else { syn.low_bg });
        if is_sel {
            vp.stroke_rounded_rect(card, 8.0, 1.0, [accent[0], accent[1], accent[2], 140]);
        }
        vp.fill_circle(
            f64::from(card.x + 15),
            f64::from(card.y + 19),
            3.5,
            if is_sel { accent } else { palette.text_muted },
        );
    }
    vp.render_into_rgba(buf, cw, ch);

    for (idx, (op, summary, ms)) in events.iter().enumerate() {
        let cy = col.y + (idx as u32) * (card_h + gap);
        if cy + card_h > col.y + col.height {
            break;
        }
        let ms_w = measure_logical(11.0, UiFont::Mono, ms, s);
        draw_text_styled(
            buf,
            cw,
            ch,
            scale_u32(col.x + 28, s),
            scale_u32(cy + 11, s),
            scale_u32(col.width.saturating_sub(ms_w + 42), s),
            12.0 * s,
            UiFont::MonoMedium,
            palette.text,
            op,
        );
        draw_text_styled(
            buf,
            cw,
            ch,
            scale_u32(col.x + 28, s),
            scale_u32(cy + 30, s),
            scale_u32(col.width.saturating_sub(40), s),
            11.0 * s,
            UiFont::Regular,
            palette.text_muted,
            summary,
        );
        draw_text_styled(
            buf,
            cw,
            ch,
            scale_u32((col.x + col.width).saturating_sub(ms_w + 12), s),
            scale_u32(cy + 12, s),
            scale_u32(ms_w + 4, s),
            11.0 * s,
            UiFont::Mono,
            accent,
            ms,
        );
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_axp_receipt_col(
    buf: &mut [u8],
    cw: u32,
    ch: u32,
    col: PixelRect,
    event: &(&'static str, String, &'static str),
    palette: &ShellPalette,
    accent: [u8; 4],
    syn: &SyntaxColors,
    s: f32,
) {
    draw_text_styled(
        buf,
        cw,
        ch,
        scale_u32(col.x, s),
        scale_u32(col.y, s),
        scale_u32(col.width, s),
        10.0 * s,
        UiFont::Bold,
        palette.text_muted,
        "OPERATION RECEIPT",
    );
    let (op, summary, status) = event;
    let lines: [(String, [u8; 4]); 5] = [
        ("{".to_string(), syn.bracket),
        (format!("  \"operation\": \"{op}\","), syn.blue),
        (format!("  \"status\": \"{status}\","), accent),
        (format!("  \"result\": \"{summary}\""), syn.blue),
        ("}".to_string(), syn.bracket),
    ];
    let start_y = col.y + 24;
    for (i, (text, color)) in lines.iter().enumerate() {
        let ry = start_y + (i as u32) * 22;
        if ry + 18 > col.y + col.height {
            break;
        }
        draw_text_styled(
            buf,
            cw,
            ch,
            scale_u32(col.x, s),
            scale_u32(ry, s),
            scale_u32(col.width, s),
            12.0 * s,
            UiFont::Mono,
            *color,
            text,
        );
    }
    let note_y = start_y + 5 * 22 + 12;
    if note_y + 18 <= col.y + col.height {
        draw_text_styled(
            buf,
            cw,
            ch,
            scale_u32(col.x, s),
            scale_u32(note_y, s),
            scale_u32(col.width, s),
            11.0 * s,
            UiFont::Regular,
            palette.text_muted,
            "No write, upload or navigation grants.",
        );
    }
}

fn resolve_axp_projection_cards(devtools: &DevToolsState) -> Vec<(String, String)> {
    let page_label = active_page_label(devtools);
    if !devtools.snapshot.axp_summary.is_empty() {
        devtools
            .snapshot
            .axp_summary
            .iter()
            .take(3)
            .enumerate()
            .map(|(i, line)| {
                if let Some((head, body)) = line.split_once(" · ") {
                    let badge = match head.trim().split_once(' ') {
                        Some((ref_id, role)) => format!("{ref_id}  {}", role.trim()),
                        None => head.trim().to_owned(),
                    };
                    (badge, body.trim().to_owned())
                } else {
                    (format!("r{:02}  node", i + 1), line.trim().to_owned())
                }
            })
            .collect()
    } else {
        vec![
            ("r18  heading".to_owned(), page_label.to_owned()),
            ("r19  main".to_owned(), "Primary content".to_owned()),
            ("r04  button".to_owned(), "Menu".to_owned()),
        ]
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_axp_projection_cards(
    buf: &mut [u8],
    cw: u32,
    ch: u32,
    col: PixelRect,
    inner_x: u32,
    inner_w: u32,
    start_y: u32,
    cards: &[(String, String)],
    palette: &ShellPalette,
    accent: [u8; 4],
    syn: &SyntaxColors,
    s: f32,
) {
    let card_h = 52u32;
    let mut vp = VectorPainter::new(cw, ch);
    vp.set_scale(s);
    for (idx, _) in cards.iter().enumerate() {
        let cy = start_y + (idx as u32) * (card_h + 8);
        if cy + card_h > col.y + col.height {
            break;
        }
        let card = PixelRect {
            x: inner_x,
            y: cy,
            width: inner_w,
            height: card_h,
        };
        vp.fill_rounded_rect(card, 8.0, if idx == 0 { palette.tint } else { syn.low_bg });
        draw_icon(
            &mut vp,
            UiIcon::ChevronRight,
            f64::from(card.x + card.width.saturating_sub(16)),
            f64::from(card.y) + f64::from(card_h) * 0.5,
            13.0,
            1.6,
            palette.text_muted,
        );
    }
    vp.render_into_rgba(buf, cw, ch);

    for (idx, (head, label)) in cards.iter().enumerate() {
        let cy = start_y + (idx as u32) * (card_h + 8);
        if cy + card_h > col.y + col.height {
            break;
        }
        let fg = if idx == 0 { accent } else { syn.blue };
        draw_text_styled(
            buf,
            cw,
            ch,
            scale_u32(inner_x + 12, s),
            scale_u32(cy + 10, s),
            scale_u32(inner_w.saturating_sub(34), s),
            11.5 * s,
            UiFont::MonoMedium,
            fg,
            head,
        );
        draw_text_styled(
            buf,
            cw,
            ch,
            scale_u32(inner_x + 12, s),
            scale_u32(cy + 29, s),
            scale_u32(inner_w.saturating_sub(34), s),
            12.0 * s,
            UiFont::Regular,
            palette.text,
            label,
        );
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_axp_projection_col(
    buf: &mut [u8],
    cw: u32,
    ch: u32,
    col: PixelRect,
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
            x: col.x,
            y: col.y,
            width: 1,
            height: col.height,
        },
        palette.divider,
        s,
    );
    let inner_x = col.x + 16;
    let inner_w = col.width.saturating_sub(24);
    draw_text_styled(
        buf,
        cw,
        ch,
        scale_u32(inner_x, s),
        scale_u32(col.y, s),
        scale_u32(inner_w, s),
        10.0 * s,
        UiFont::Bold,
        palette.text_muted,
        "SEMANTIC PROJECTION",
    );
    let cards = resolve_axp_projection_cards(devtools);
    draw_axp_projection_cards(
        buf,
        cw,
        ch,
        col,
        inner_x,
        inner_w,
        col.y + 24,
        &cards,
        palette,
        accent,
        syn,
        s,
    );
}

#[allow(clippy::too_many_arguments)]
fn draw_axp_header(
    buf: &mut [u8],
    cw: u32,
    ch: u32,
    area_x: u32,
    area_w: u32,
    hdr_y: u32,
    palette: &ShellPalette,
    accent: [u8; 4],
    s: f32,
) {
    draw_text_styled(
        buf,
        cw,
        ch,
        scale_u32(area_x, s),
        scale_u32(hdr_y, s),
        scale_u32(area_w / 2, s),
        15.0 * s,
        UiFont::Bold,
        palette.text,
        "AXP session",
    );
    draw_text_styled(
        buf,
        cw,
        ch,
        scale_u32(area_x, s),
        scale_u32(hdr_y + 22, s),
        scale_u32(area_w / 2, s),
        11.5 * s,
        UiFont::Mono,
        palette.text_muted,
        "tab 01 · doc 7 · rev 42",
    );
    let badge = "Read only · Personal";
    let bw = measure_logical(12.0, UiFont::Bold, badge, s);
    if area_w > bw + 180 {
        draw_text_styled(
            buf,
            cw,
            ch,
            scale_u32((area_x + area_w).saturating_sub(bw), s),
            scale_u32(hdr_y + 4, s),
            scale_u32(bw + 4, s),
            12.0 * s,
            UiFont::Bold,
            accent,
            badge,
        );
    }
}

/// Paint the DevTools AXP Semantic Inspector & Timeline pane.
#[allow(clippy::too_many_arguments)]
pub(crate) fn draw_axp_pane(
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
    if pane.width < 160 || pane.height < 120 {
        return;
    }
    let area_x = pane.x + 18;
    let area_w = pane.width.saturating_sub(36);
    let hdr_y = pane.y + 12;
    draw_axp_header(buf, cw, ch, area_x, area_w, hdr_y, palette, accent, s);

    let body_y = hdr_y + 48;
    let body_h = (pane.y + pane.height).saturating_sub(body_y + 10);
    let events = axp_event_rows(devtools);
    let selected = devtools.selected_axp_idx.min(events.len() - 1);
    let col = |x, width| PixelRect {
        x,
        y: body_y,
        width,
        height: body_h,
    };

    let (left_col, center_col, right_col) = if pane.width >= 760 {
        let lw = (area_w * 38) / 100;
        let cw_col = (area_w * 32) / 100;
        let rw = area_w.saturating_sub(lw + cw_col + 16);
        (
            col(area_x, lw.saturating_sub(8)),
            col(area_x + lw + 8, cw_col.saturating_sub(8)),
            Some(col(area_x + lw + cw_col + 16, rw)),
        )
    } else {
        let lw = (area_w * 50) / 100;
        (
            col(area_x, lw),
            col(area_x + lw + 16, area_w.saturating_sub(lw + 16)),
            None,
        )
    };
    draw_axp_timeline_col(
        buf, cw, ch, left_col, &events, selected, palette, accent, syn, s,
    );
    draw_axp_receipt_col(
        buf,
        cw,
        ch,
        center_col,
        &events[selected],
        palette,
        accent,
        syn,
        s,
    );
    if let Some(rc) = right_col {
        draw_axp_projection_col(buf, cw, ch, rc, devtools, palette, accent, syn, s);
    }
}
