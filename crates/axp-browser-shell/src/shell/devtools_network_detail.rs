//! DevTools Network detail and console drawer painters.

use axp_browser_proto::{DevToolsConsoleEntry, DevToolsNetworkEntry};

use crate::devtools::DevToolsState;
use crate::shell::devtools_network::{NetCtx, TextPos, TextStyle};
use crate::shell::font_vector::UiFont;
use crate::shell::icons::{UiIcon, draw_icon};
use crate::shell::layout::PixelRect;

const DETAIL_HEADER_H: u32 = 34;
const DETAIL_SUBTAB_H: u32 = 32;
const DETAIL_TABS: [&str; 4] = ["Headers", "Response", "Timing", "Initiator"];

/// Draw the request detail drawer on the right side of the Network pane.
pub(crate) fn draw_detail_drawer(
    ctx: &mut NetCtx<'_>,
    rect: PixelRect,
    entry: &DevToolsNetworkEntry,
    devtools: &DevToolsState,
) {
    ctx.fill(rect, ctx.palette.panel);
    ctx.vrule(rect.x, rect.y, rect.height);
    let hdr = PixelRect {
        height: DETAIL_HEADER_H,
        ..rect
    };
    let sub_y = rect.y.saturating_add(DETAIL_HEADER_H);
    let sub = PixelRect {
        x: rect.x,
        y: sub_y,
        width: rect.width,
        height: DETAIL_SUBTAB_H,
    };
    draw_detail_header(ctx, hdr, entry);
    draw_detail_subtabs(ctx, sub, devtools.network_detail_tab);

    let body = PixelRect {
        x: rect.x,
        y: sub_y + DETAIL_SUBTAB_H,
        width: rect.width,
        height: rect
            .height
            .saturating_sub(DETAIL_HEADER_H + DETAIL_SUBTAB_H),
    };
    match devtools.network_detail_tab {
        1 => draw_detail_response(ctx, body, entry),
        2 => draw_detail_timing(ctx, body, entry),
        3 => draw_detail_initiator(ctx, body, entry),
        _ => draw_detail_headers(ctx, body, entry),
    }
}

fn draw_detail_header(ctx: &mut NetCtx<'_>, hdr: PixelRect, entry: &DevToolsNetworkEntry) {
    let is_err = entry.status >= 400 || entry.status == 0;
    let status_col = if is_err { ctx.syn.red } else { ctx.accent };
    ctx.fill(hdr, ctx.syn.head_bg);
    ctx.hrule(hdr.x, hdr.y, hdr.width);

    let mut vp = ctx.painter();
    let hcy = f64::from(hdr.y) + f64::from(DETAIL_HEADER_H) * 0.5;
    vp.fill_circle(f64::from(hdr.x + 16), hcy, 4.5, status_col);
    draw_icon(
        &mut vp,
        UiIcon::Close,
        f64::from(hdr.x + hdr.width.saturating_sub(18)),
        hcy,
        13.0,
        1.8,
        ctx.palette.text_muted,
    );
    ctx.flush(&mut vp);

    let title_col = if is_err {
        ctx.syn.red
    } else {
        ctx.palette.text
    };
    ctx.text_mid(
        TextPos::new(hdr.x + 28, hdr.y, hdr.width.saturating_sub(100)),
        DETAIL_HEADER_H,
        TextStyle::new(11.5, UiFont::Bold, title_col),
        short_request_name(&entry.url),
    );
    let code = entry.status.to_string();
    ctx.text_mid(
        TextPos::new(hdr.x + hdr.width.saturating_sub(62), hdr.y, 34),
        DETAIL_HEADER_H,
        TextStyle::new(10.5, UiFont::Mono, status_col),
        &code,
    );
}

fn draw_detail_subtabs(ctx: &mut NetCtx<'_>, sub: PixelRect, active_tab: u8) {
    ctx.fill(sub, ctx.syn.low_bg);
    ctx.hrule(sub.x, sub.y.saturating_add(DETAIL_SUBTAB_H - 1), sub.width);

    let mut vp = ctx.painter();
    let mut tx = sub.x + 10;
    for (ti, label) in DETAIL_TABS.iter().enumerate() {
        let tw = ctx.measure(10.5, UiFont::Medium, label).saturating_add(16);
        if usize::from(active_tab) == ti {
            let r = PixelRect {
                x: tx,
                y: sub.y + 5,
                width: tw,
                height: 22,
            };
            vp.fill_rounded_rect(r, 5.0, ctx.palette.tint);
            vp.stroke_rounded_rect(r, 5.0, 1.0, ctx.accent);
        }
        tx += tw + 6;
    }
    ctx.flush(&mut vp);

    let mut lx = sub.x + 10;
    for (ti, label) in DETAIL_TABS.iter().enumerate() {
        let tw = ctx.measure(10.5, UiFont::Medium, label).saturating_add(16);
        let col = if usize::from(active_tab) == ti {
            ctx.accent
        } else {
            ctx.palette.text_muted
        };
        ctx.text_mid(
            TextPos::new(lx + 8, sub.y, tw.saturating_sub(8)),
            DETAIL_SUBTAB_H,
            TextStyle::new(10.5, UiFont::Medium, col),
            label,
        );
        lx += tw + 6;
    }
}

fn draw_detail_headers(ctx: &mut NetCtx<'_>, area: PixelRect, entry: &DevToolsNetworkEntry) {
    let is_err = entry.status >= 400 || entry.status == 0;
    let status_line = if is_err {
        format!("{} Service Unavailable", entry.status)
    } else if entry.status == 204 {
        "204 No Content".to_owned()
    } else {
        format!("{} OK", entry.status)
    };
    let cache = if is_err {
        "no-store"
    } else {
        "private, max-age=60"
    };
    let rows: [(&str, &str); 10] = [
        ("GENERAL", ""),
        ("Method", &entry.method),
        ("Status", &status_line),
        ("Protocol", "h2"),
        ("RESPONSE HEADERS", ""),
        ("content-type", mime_for_type(infer_type(&entry.url))),
        ("cache-control", cache),
        ("REQUEST HEADERS", ""),
        ("accept", "*/*"),
        ("cookie", "[redacted]"),
    ];
    let mut y = area.y;
    for (k, v) in rows {
        if y + 24 > area.y + area.height {
            break;
        }
        y = draw_header_row(ctx, area, y, k, v, is_err);
    }
    if y + 24 <= area.y + area.height {
        ctx.text(
            TextPos::new(area.x + 14, y + 8, area.width.saturating_sub(24)),
            TextStyle::new(10.5, UiFont::Mono, ctx.syn.blue),
            &entry.url,
        );
    }
}

fn draw_header_row(
    ctx: &mut NetCtx<'_>,
    area: PixelRect,
    y: u32,
    k: &str,
    v: &str,
    is_err: bool,
) -> u32 {
    if v.is_empty() {
        let band = PixelRect {
            x: area.x + 1,
            y,
            width: area.width.saturating_sub(1),
            height: 22,
        };
        ctx.fill(band, ctx.syn.low_bg);
        ctx.text_mid(
            TextPos::new(area.x + 14, y, area.width.saturating_sub(24)),
            22,
            TextStyle::new(9.5, UiFont::Medium, ctx.palette.text_muted),
            k,
        );
        return y + 24;
    }
    let vcol = if k == "Status" {
        if is_err { ctx.syn.red } else { ctx.accent }
    } else {
        ctx.palette.text
    };
    ctx.text_mid(
        TextPos::new(area.x + 14, y, 106),
        22,
        TextStyle::new(10.5, UiFont::Regular, ctx.palette.text_muted),
        k,
    );
    ctx.text_mid(
        TextPos::new(area.x + 122, y, area.width.saturating_sub(132)),
        22,
        TextStyle::new(10.5, UiFont::Mono, vcol),
        v,
    );
    y + 23
}

fn draw_detail_response(ctx: &mut NetCtx<'_>, area: PixelRect, entry: &DevToolsNetworkEntry) {
    let is_err = entry.status >= 400 || entry.status == 0;
    let lines: &[&str] = if is_err {
        &[
            "{",
            "  \"status\": 503,",
            "  \"error\": \"Route unavailable\",",
            "  \"retryable\": true",
            "}",
        ]
    } else {
        &[
            "{",
            "  \"status\": 200,",
            "  \"ok\": true,",
            "  \"protocol\": \"h2\",",
            "  \"cached\": false",
            "}",
        ]
    };
    for (i, line) in lines.iter().enumerate() {
        let y = area.y + 12 + (i as u32) * 22;
        let num = (i + 1).to_string();
        ctx.text(
            TextPos::new(area.x + 16, y, 20),
            TextStyle::new(11.0, UiFont::Mono, ctx.palette.text_muted),
            &num,
        );
        let col = if i % 2 == 1 {
            if is_err { ctx.syn.red } else { ctx.accent }
        } else {
            ctx.palette.text
        };
        ctx.text(
            TextPos::new(area.x + 40, y, area.width.saturating_sub(52)),
            TextStyle::new(11.0, UiFont::Mono, col),
            line,
        );
    }
}

fn draw_detail_timing(ctx: &mut NetCtx<'_>, area: PixelRect, entry: &DevToolsNetworkEntry) {
    let total = entry.duration_ms.max(1);
    let phases = timing_phases(total);
    let names = ["Queue", "Connect", "Wait for server", "Download"];
    let cols = [
        ctx.palette.text_muted,
        ctx.syn.vio,
        ctx.syn.blue,
        ctx.accent,
    ];
    let avail = area.width.saturating_sub(36) as f64;
    let mut start_ms = 0u32;
    let mut vp = ctx.painter();
    for (i, val) in phases.into_iter().enumerate() {
        let by = f64::from(area.y + 30 + (i as u32) * 40);
        vp.fill_rounded_rect_f64(f64::from(area.x + 16), by, avail, 7.0, 3.0, ctx.syn.head_bg);
        let sx = f64::from(area.x + 16) + (f64::from(start_ms) / f64::from(total)) * avail;
        let bar_w = ((f64::from(val) / f64::from(total)) * avail).max(4.0);
        vp.fill_rounded_rect_f64(sx, by, bar_w, 7.0, 3.0, cols[i]);
        start_ms = start_ms.saturating_add(val);
    }
    ctx.flush(&mut vp);

    for (i, val) in phases.into_iter().enumerate() {
        let ly = area.y + 12 + (i as u32) * 40;
        ctx.text(
            TextPos::new(area.x + 16, ly, 150),
            TextStyle::new(11.0, UiFont::Regular, ctx.palette.text),
            names[i],
        );
        let ms = format!("{val} ms");
        let mw = ctx.measure(11.0, UiFont::Mono, &ms);
        let mx = area.x + area.width.saturating_sub(mw + 18);
        ctx.text(
            TextPos::new(mx, ly, mw + 6),
            TextStyle::new(11.0, UiFont::Mono, ctx.palette.text),
            &ms,
        );
    }
    let total_txt = format!("Total   {} ms", entry.duration_ms);
    ctx.text(
        TextPos::new(area.x + 16, area.y + 178, area.width.saturating_sub(32)),
        TextStyle::new(13.0, UiFont::Bold, ctx.palette.text),
        &total_txt,
    );
}

fn draw_detail_initiator(ctx: &mut NetCtx<'_>, area: PixelRect, entry: &DevToolsNetworkEntry) {
    ctx.text(
        TextPos::new(area.x + 16, area.y + 14, 160),
        TextStyle::new(10.0, UiFont::Medium, ctx.palette.text_muted),
        "REQUEST CHAIN",
    );
    let chain = [
        "document",
        infer_initiator(infer_type(&entry.url)),
        short_request_name(&entry.url),
    ];
    let mut vp = ctx.painter();
    for i in 0..chain.len() {
        vp.fill_circle(
            f64::from(area.x + 24 + (i as u32) * 16),
            f64::from(area.y + 48 + (i as u32) * 34),
            3.5,
            ctx.syn.blue,
        );
    }
    ctx.flush(&mut vp);
    for (i, label) in chain.iter().enumerate() {
        let lx = area.x + 38 + (i as u32) * 16;
        let ly = area.y + 42 + (i as u32) * 34;
        ctx.text(
            TextPos::new(lx, ly, (area.x + area.width).saturating_sub(lx + 12)),
            TextStyle::new(11.0, UiFont::Mono, ctx.palette.text),
            label,
        );
    }
}

/// Draw the collapsible Console drawer beneath the Network table.
pub(crate) fn draw_console_drawer(ctx: &mut NetCtx<'_>, rect: PixelRect, devtools: &DevToolsState) {
    ctx.fill(rect, ctx.palette.panel);
    let hdr = PixelRect { height: 30, ..rect };
    ctx.fill(hdr, ctx.syn.head_bg);
    ctx.hrule(hdr.x, hdr.y, hdr.width);

    let picked = pick_drawer_entries(devtools);
    draw_console_drawer_bg(ctx, rect, hdr, &picked);
    draw_console_drawer_text(ctx, rect, &picked);

    ctx.text_mid(
        TextPos::new(hdr.x + 14, hdr.y, 64),
        30,
        TextStyle::new(11.5, UiFont::Bold, ctx.accent),
        "Console",
    );
    ctx.text_mid(
        TextPos::new(hdr.x + 82, hdr.y, 96),
        30,
        TextStyle::new(10.5, UiFont::Mono, ctx.palette.text_muted),
        "Main frame",
    );
    let py = rect.y + rect.height.saturating_sub(36);
    ctx.hrule(rect.x, py, rect.width);
    ctx.text_mid(
        TextPos::new(rect.x + 14, py, rect.width.saturating_sub(28)),
        36,
        TextStyle::new(11.5, UiFont::Mono, ctx.accent),
        ">  Enter expression…",
    );
}

fn pick_drawer_entries(devtools: &DevToolsState) -> Vec<&DevToolsConsoleEntry> {
    let mut picked: Vec<_> = devtools
        .snapshot
        .console
        .iter()
        .filter(|e| e.level == "error" || e.level == "warn")
        .take(2)
        .collect();
    for e in &devtools.snapshot.console {
        if picked.len() >= 2 {
            break;
        }
        if e.level != "error" && e.level != "warn" {
            picked.push(e);
        }
    }
    picked
}

fn draw_console_drawer_bg(
    ctx: &mut NetCtx<'_>,
    rect: PixelRect,
    hdr: PixelRect,
    picked: &[&DevToolsConsoleEntry],
) {
    let mut vp = ctx.painter();
    let close_x = f64::from(hdr.x + hdr.width.saturating_sub(18));
    let close_y = f64::from(hdr.y) + 15.0;
    draw_icon(
        &mut vp,
        UiIcon::Close,
        close_x,
        close_y,
        13.0,
        1.8,
        ctx.palette.text_muted,
    );
    let mut ry = rect.y + 30;
    for e in picked {
        let (rbg, ico, col) = if e.level == "error" {
            (ctx.syn.bad_bg, UiIcon::Close, ctx.syn.red)
        } else if e.level == "warn" {
            (ctx.syn.warn_bg, UiIcon::AlertTriangle, ctx.syn.amber)
        } else {
            (ctx.palette.panel, UiIcon::Code, ctx.palette.text_muted)
        };
        let row = PixelRect {
            x: rect.x,
            y: ry,
            width: rect.width,
            height: 31,
        };
        ctx.fill(row, rbg);
        draw_icon(
            &mut vp,
            ico,
            f64::from(rect.x + 16),
            f64::from(ry) + 15.5,
            13.0,
            1.7,
            col,
        );
        ry += 31;
    }
    ctx.flush(&mut vp);
}

fn draw_console_drawer_text(
    ctx: &mut NetCtx<'_>,
    rect: PixelRect,
    picked: &[&DevToolsConsoleEntry],
) {
    let mut ty = rect.y + 30;
    for e in picked {
        let col = if e.level == "error" {
            ctx.syn.red
        } else if e.level == "warn" {
            ctx.syn.amber
        } else {
            ctx.palette.text
        };
        let sw = e
            .source
            .as_deref()
            .map_or(0, |src| ctx.measure(10.5, UiFont::Mono, src) + 24);
        ctx.text_mid(
            TextPos::new(rect.x + 32, ty, rect.width.saturating_sub(44 + sw)),
            31,
            TextStyle::new(10.5, UiFont::Mono, col),
            &e.message,
        );
        if let Some(src) = e.source.as_deref() {
            let sx = rect.x + rect.width.saturating_sub(sw.saturating_sub(6));
            ctx.text_mid(
                TextPos::new(sx, ty, sw),
                31,
                TextStyle::new(10.5, UiFont::Mono, ctx.syn.blue),
                src,
            );
        }
        ty += 31;
    }
}

pub(crate) fn draw_empty_state(ctx: &mut NetCtx<'_>, area: PixelRect, msg: &str, btn: &str) {
    let mw = ctx.measure(14.0, UiFont::Bold, msg);
    let cy = area.y.saturating_add(area.height / 2).saturating_sub(18);
    let mx = area.x + area.width.saturating_sub(mw) / 2;
    ctx.text(
        TextPos::new(mx, cy, mw + 8),
        TextStyle::new(14.0, UiFont::Bold, ctx.palette.text),
        msg,
    );
    let (bw, bh) = (136u32, 28u32);
    let br = PixelRect {
        x: area.x + area.width.saturating_sub(bw) / 2,
        y: cy + 28,
        width: bw,
        height: bh,
    };
    let mut vp = ctx.painter();
    vp.fill_rounded_rect(br, 6.0, ctx.palette.tint);
    vp.stroke_rounded_rect(br, 6.0, 1.0, ctx.accent);
    ctx.flush(&mut vp);
    let lw = ctx.measure(11.0, UiFont::Medium, btn);
    let lx = br.x + bw.saturating_sub(lw) / 2;
    ctx.text_mid(
        TextPos::new(lx, br.y, lw + 8),
        bh,
        TextStyle::new(11.0, UiFont::Medium, ctx.accent),
        btn,
    );
}

pub(crate) fn infer_type(url: &str) -> &'static str {
    let lower = url
        .split(['?', '#'])
        .next()
        .unwrap_or(url)
        .to_ascii_lowercase();
    if lower.ends_with(".css") {
        "CSS"
    } else if lower.ends_with(".js") || lower.ends_with(".mjs") {
        "JS"
    } else if lower.ends_with(".woff2") || lower.ends_with(".woff") || lower.ends_with(".ttf") {
        "Font"
    } else if [".png", ".jpg", ".jpeg", ".avif", ".webp", ".svg"]
        .iter()
        .any(|e| lower.ends_with(e))
    {
        "Img"
    } else if lower.ends_with(".html") || lower.ends_with('/') {
        "Doc"
    } else {
        "Fetch"
    }
}

pub(crate) fn infer_initiator(kind: &str) -> &'static str {
    match kind {
        "CSS" | "JS" | "Img" => "index.html",
        "Font" => "journal.css",
        "Fetch" => "reader.js",
        _ => "document",
    }
}

pub(crate) fn mime_for_type(kind: &str) -> &'static str {
    match kind {
        "Doc" => "text/html",
        "CSS" => "text/css",
        "JS" => "text/javascript",
        "Font" => "font/woff2",
        "Img" => "image/avif",
        _ => "application/json",
    }
}

pub(crate) fn short_request_name(url: &str) -> &str {
    url.split(['?', '#'])
        .next()
        .unwrap_or(url)
        .rsplit('/')
        .find(|s| !s.is_empty())
        .unwrap_or(url)
}

pub(crate) fn timing_phases(total_ms: u32) -> [u32; 4] {
    let q = (total_ms / 10).max(1);
    let c = (total_ms * 2 / 10).max(1);
    let d = (total_ms * 2 / 10).max(1);
    [q, c, total_ms.saturating_sub(q + c + d).max(1), d]
}
