//! DevTools Network studio panel painter.

use axp_browser_proto::DevToolsNetworkEntry;

use crate::devtools::DevToolsState;
use crate::shell::devtools_network_detail::{
    draw_console_drawer, draw_detail_drawer, draw_empty_state, infer_initiator, infer_type,
    short_request_name, timing_phases,
};
use crate::shell::devtools_paint::{SyntaxColors, hline, measure_logical, vline};
use crate::shell::font_vector::{UiFont, draw_text_styled, vertical_center_text_y};
use crate::shell::icons::{UiIcon, draw_icon};
use crate::shell::layout::PixelRect;
use crate::shell::paint::ShellPalette;
use crate::shell::vector::{VectorPainter, fill_rect, scale_rect, scale_u32};

const TOOLBAR_H: u32 = 38;
const HEADER_H: u32 = 28;
const ROW_H: u32 = 28;
const CONSOLE_DRAWER_H: u32 = 128;
const DETAIL_MIN_PANE_W: u32 = 680;
const WATERFALL_TOTAL_MS: f32 = 800.0;
const FILTER_CHIPS: [&str; 8] = ["All", "Doc", "Fetch", "JS", "CSS", "Img", "Font", "Errors"];

#[derive(Clone, Copy)]
pub(crate) struct TextPos {
    pub x: u32,
    pub y: u32,
    pub max_w: u32,
}

impl TextPos {
    pub(crate) const fn new(x: u32, y: u32, max_w: u32) -> Self {
        Self { x, y, max_w }
    }
}

#[derive(Clone, Copy)]
pub(crate) struct TextStyle {
    pub px: f32,
    pub font: UiFont,
    pub col: [u8; 4],
}

impl TextStyle {
    pub(crate) const fn new(px: f32, font: UiFont, col: [u8; 4]) -> Self {
        Self { px, font, col }
    }
}

pub(crate) struct NetCtx<'a> {
    pub buf: &'a mut [u8],
    pub cw: u32,
    pub ch: u32,
    pub palette: &'a ShellPalette,
    pub accent: [u8; 4],
    pub syn: &'a SyntaxColors,
    pub s: f32,
}

impl NetCtx<'_> {
    pub(crate) fn text(&mut self, pos: TextPos, style: TextStyle, txt: &str) {
        draw_text_styled(
            self.buf,
            self.cw,
            self.ch,
            scale_u32(pos.x, self.s),
            scale_u32(pos.y, self.s),
            scale_u32(pos.max_w, self.s),
            style.px * self.s,
            style.font,
            style.col,
            txt,
        );
    }

    pub(crate) fn text_mid(&mut self, pos: TextPos, rh: u32, style: TextStyle, txt: &str) {
        let y = vertical_center_text_y(pos.y, rh, style.px, style.font);
        self.text(TextPos { y, ..pos }, style, txt);
    }

    pub(crate) fn fill(&mut self, r: PixelRect, col: [u8; 4]) {
        fill_rect(self.buf, self.cw, self.ch, scale_rect(r, self.s), col);
    }

    pub(crate) fn hrule(&mut self, x: u32, y: u32, w: u32) {
        let r = PixelRect {
            x,
            y,
            width: w,
            height: 1,
        };
        hline(self.buf, self.cw, self.ch, r, self.palette.divider, self.s);
    }

    pub(crate) fn vrule(&mut self, x: u32, y: u32, h: u32) {
        let r = PixelRect {
            x,
            y,
            width: 1,
            height: h,
        };
        vline(self.buf, self.cw, self.ch, r, self.palette.divider, self.s);
    }

    pub(crate) fn painter(&self) -> VectorPainter {
        let mut vp = VectorPainter::new(self.cw, self.ch);
        vp.set_scale(self.s);
        vp
    }

    pub(crate) fn flush(&mut self, vp: &mut VectorPainter) {
        vp.render_into_rgba(self.buf, self.cw, self.ch);
    }

    pub(crate) fn measure(&self, px: f32, font: UiFont, txt: &str) -> u32 {
        measure_logical(px, font, txt, self.s)
    }
}

#[derive(Clone, Copy)]
struct NetworkCols {
    name_x: u32,
    status_x: u32,
    type_x: u32,
    init_x: u32,
    size_x: u32,
    time_x: u32,
    wf_x: u32,
    wf_w: u32,
    slim: bool,
}

#[derive(Clone, Copy)]
struct ToolbarLayout {
    bar: PixelRect,
    rec_x: u32,
    save_x: u32,
    save_w: u32,
    filter_x: u32,
    filter_w: u32,
    show_filter: bool,
    chip_start: u32,
}

/// Draw the full Network studio panel inside `pane`.
#[allow(clippy::too_many_arguments)]
pub(crate) fn draw_network_pane(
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
    let mut ctx = NetCtx {
        buf,
        cw,
        ch,
        palette,
        accent,
        syn,
        s,
    };
    ctx.fill(pane, palette.panel);
    draw_toolbar(&mut ctx, pane, devtools);

    let body_y = pane.y.saturating_add(TOOLBAR_H);
    let body_h = pane.height.saturating_sub(TOOLBAR_H);
    if body_h == 0 {
        return;
    }
    let detail = devtools
        .selected_network_idx
        .filter(|_| pane.width >= DETAIL_MIN_PANE_W)
        .and_then(|i| devtools.snapshot.network.get(i));
    let detail_w = if detail.is_some() {
        380.min(pane.width.saturating_mul(45) / 100)
    } else {
        0
    };
    let table_w = pane.width.saturating_sub(detail_w);
    let show_drawer = devtools.console_drawer_open && detail.is_none() && pane.height >= 240;
    let drawer_h = if show_drawer { CONSOLE_DRAWER_H } else { 0 };
    let table_h = body_h.saturating_sub(drawer_h);

    let table = PixelRect {
        x: pane.x,
        y: body_y,
        width: table_w,
        height: table_h,
    };
    let cols = compute_columns(table.x, table.width, table_w < 680 || detail.is_some());
    draw_table_header(&mut ctx, table, cols);
    draw_request_rows(&mut ctx, table, cols, devtools);

    if let Some(entry) = detail {
        let dr = PixelRect {
            x: pane.x.saturating_add(table_w),
            y: body_y,
            width: detail_w,
            height: body_h,
        };
        draw_detail_drawer(&mut ctx, dr, entry, devtools);
    } else if show_drawer {
        let dr = PixelRect {
            x: pane.x,
            y: body_y.saturating_add(table_h),
            width: pane.width,
            height: drawer_h,
        };
        draw_console_drawer(&mut ctx, dr, devtools);
    }
}

fn compute_columns(base_x: u32, width: u32, slim: bool) -> NetworkCols {
    let name_x = base_x.saturating_add(12);
    let status_x = base_x.saturating_add(if slim {
        (width * 36 / 100).max(120)
    } else {
        (width * 24 / 100).max(160)
    });
    let type_x = status_x.saturating_add(if slim { 52 } else { 58 });
    let (init_x, size_x, time_x) = if slim {
        (0, 0, type_x.saturating_add(52))
    } else {
        let init = type_x.saturating_add(56);
        let size = init.saturating_add(112);
        (init, size, size.saturating_add(68))
    };
    let wf_x = time_x.saturating_add(if slim { 62 } else { 68 });
    let wf_w = base_x
        .saturating_add(width)
        .saturating_sub(wf_x.saturating_add(14));
    NetworkCols {
        name_x,
        status_x,
        type_x,
        init_x,
        size_x,
        time_x,
        wf_x,
        wf_w,
        slim,
    }
}

fn draw_toolbar(ctx: &mut NetCtx<'_>, pane: PixelRect, devtools: &DevToolsState) {
    let bar = PixelRect {
        x: pane.x,
        y: pane.y,
        width: pane.width,
        height: TOOLBAR_H.min(pane.height),
    };
    ctx.fill(bar, ctx.syn.low_bg);
    ctx.hrule(
        bar.x,
        bar.y.saturating_add(bar.height.saturating_sub(1)),
        bar.width,
    );
    let save_w = 78u32;
    let save_x = bar.x.saturating_add(bar.width).saturating_sub(save_w + 10);
    let filter_x = bar.x.saturating_add(148);
    let filter_w = if pane.width >= 780 { 164u32 } else { 118u32 };
    let tl = ToolbarLayout {
        bar,
        rec_x: bar.x.saturating_add(18),
        save_x,
        save_w,
        filter_x,
        filter_w,
        show_filter: filter_x.saturating_add(filter_w + 12) < save_x,
        chip_start: filter_x.saturating_add(filter_w + 10),
    };
    draw_toolbar_shapes(ctx, tl, devtools);
    draw_toolbar_labels(ctx, tl, devtools);
}

fn draw_toolbar_shapes(ctx: &mut NetCtx<'_>, tl: ToolbarLayout, devtools: &DevToolsState) {
    let bar = tl.bar;
    let cy = f64::from(bar.y) + f64::from(bar.height) * 0.5;
    let rec_col = if devtools.network_recording {
        ctx.syn.red
    } else {
        ctx.palette.text_muted
    };
    let mut vp = ctx.painter();
    vp.fill_circle(f64::from(tl.rec_x), cy, 5.5, rec_col);
    if devtools.network_recording {
        let dot = PixelRect {
            x: tl.rec_x - 2,
            y: bar.y + bar.height / 2 - 2,
            width: 4,
            height: 4,
        };
        vp.fill_rounded_rect(dot, 1.0, ctx.syn.low_bg);
    } else {
        vp.fill_circle(f64::from(tl.rec_x), cy, 2.5, ctx.syn.low_bg);
    }
    let muted = ctx.palette.text_muted;
    draw_icon(
        &mut vp,
        UiIcon::Reload,
        f64::from(bar.x + 102),
        cy,
        13.0,
        1.8,
        muted,
    );
    draw_icon(
        &mut vp,
        UiIcon::Trash,
        f64::from(bar.x + 128),
        cy,
        13.0,
        1.7,
        muted,
    );
    if tl.show_filter {
        let fr = PixelRect {
            x: tl.filter_x,
            y: bar.y + 7,
            width: tl.filter_w,
            height: 24,
        };
        vp.fill_rounded_rect(fr, 6.0, ctx.palette.content_bg);
        vp.stroke_rounded_rect(fr, 6.0, 1.0, ctx.palette.border_hairline);
        draw_icon(
            &mut vp,
            UiIcon::Search,
            f64::from(tl.filter_x + 12),
            cy,
            12.0,
            1.7,
            muted,
        );
    }
    draw_filter_chips_bg(
        ctx,
        &mut vp,
        tl.chip_start,
        bar.y + 8,
        tl.save_x,
        &devtools.network_filter,
    );
    if tl.save_x > bar.x + 140 {
        let col = ctx.palette.text;
        draw_icon(
            &mut vp,
            UiIcon::Download,
            f64::from(tl.save_x + 10),
            cy,
            13.0,
            1.8,
            col,
        );
    }
    ctx.flush(&mut vp);
}

fn draw_toolbar_labels(ctx: &mut NetCtx<'_>, tl: ToolbarLayout, devtools: &DevToolsState) {
    let bar = tl.bar;
    let (rec_txt, rec_col) = if devtools.network_recording {
        ("Recording", ctx.syn.red)
    } else {
        ("Record", ctx.palette.text)
    };
    ctx.text_mid(
        TextPos::new(bar.x + 29, bar.y, 66),
        bar.height,
        TextStyle::new(11.0, UiFont::Bold, rec_col),
        rec_txt,
    );
    if tl.show_filter {
        ctx.text_mid(
            TextPos::new(tl.filter_x + 24, bar.y, tl.filter_w.saturating_sub(30)),
            bar.height,
            TextStyle::new(10.5, UiFont::Regular, ctx.palette.text_muted),
            "Filter URL or status",
        );
    }
    draw_filter_chips_text(
        ctx,
        tl.chip_start,
        bar.y + 8,
        tl.save_x,
        &devtools.network_filter,
    );
    if tl.save_x > bar.x + 140 {
        ctx.text_mid(
            TextPos::new(tl.save_x + 22, bar.y, tl.save_w.saturating_sub(22)),
            bar.height,
            TextStyle::new(11.0, UiFont::Bold, ctx.palette.text),
            "Save HAR",
        );
    }
}

fn draw_filter_chips_bg(
    ctx: &NetCtx<'_>,
    vp: &mut VectorPainter,
    mut x: u32,
    y: u32,
    limit_x: u32,
    active_filter: &str,
) {
    for label in FILTER_CHIPS {
        let w = ctx.measure(10.5, UiFont::Medium, label).saturating_add(14);
        if x.saturating_add(w + 8) >= limit_x {
            break;
        }
        let r = PixelRect {
            x,
            y,
            width: w,
            height: 22,
        };
        if active_filter.eq_ignore_ascii_case(label) {
            vp.fill_rounded_rect(r, 5.0, ctx.palette.tint);
            vp.stroke_rounded_rect(r, 5.0, 1.0, ctx.accent);
        } else {
            vp.stroke_rounded_rect(r, 5.0, 1.0, ctx.palette.border_hairline);
        }
        x = x.saturating_add(w + 5);
    }
}

fn draw_filter_chips_text(
    ctx: &mut NetCtx<'_>,
    mut x: u32,
    y: u32,
    limit_x: u32,
    active_filter: &str,
) {
    for label in FILTER_CHIPS {
        let w = ctx.measure(10.5, UiFont::Medium, label).saturating_add(14);
        if x.saturating_add(w + 8) >= limit_x {
            break;
        }
        let col = if active_filter.eq_ignore_ascii_case(label) {
            ctx.accent
        } else {
            ctx.palette.text_muted
        };
        ctx.text_mid(
            TextPos::new(x + 7, y, w.saturating_sub(10)),
            22,
            TextStyle::new(10.5, UiFont::Medium, col),
            label,
        );
        x = x.saturating_add(w + 5);
    }
}

fn draw_table_header(ctx: &mut NetCtx<'_>, table: PixelRect, cols: NetworkCols) {
    if table.height < HEADER_H || table.width == 0 {
        return;
    }
    ctx.fill(
        PixelRect {
            height: HEADER_H,
            ..table
        },
        ctx.syn.head_bg,
    );
    ctx.hrule(table.x, table.y, table.width);
    ctx.hrule(table.x, table.y.saturating_add(HEADER_H - 1), table.width);
    let st = TextStyle::new(10.0, UiFont::Medium, ctx.palette.text_muted);
    ctx.text_mid(
        TextPos::new(cols.name_x, table.y, 100),
        HEADER_H,
        st,
        "NAME",
    );
    ctx.text_mid(
        TextPos::new(cols.status_x, table.y, 60),
        HEADER_H,
        st,
        "STATUS",
    );
    ctx.text_mid(TextPos::new(cols.type_x, table.y, 52), HEADER_H, st, "TYPE");
    if !cols.slim {
        ctx.text_mid(
            TextPos::new(cols.init_x, table.y, 100),
            HEADER_H,
            st,
            "INITIATOR",
        );
        ctx.text_mid(TextPos::new(cols.size_x, table.y, 60), HEADER_H, st, "SIZE");
    }
    ctx.text_mid(TextPos::new(cols.time_x, table.y, 60), HEADER_H, st, "TIME");
    draw_waterfall_header(ctx, table, cols);
}

fn draw_waterfall_header(ctx: &mut NetCtx<'_>, table: PixelRect, cols: NetworkCols) {
    if cols.wf_w < 64 {
        return;
    }
    let m = ctx.palette.text_muted;
    ctx.text_mid(
        TextPos::new(cols.wf_x, table.y, 80),
        HEADER_H,
        TextStyle::new(10.0, UiFont::Medium, m),
        "WATERFALL",
    );
    let mw = ctx.measure(9.5, UiFont::Mono, "800 ms");
    let rx = table.x.saturating_add(table.width).saturating_sub(mw + 14);
    if rx > cols.wf_x.saturating_add(68) {
        ctx.text_mid(
            TextPos::new(rx, table.y, mw + 6),
            HEADER_H,
            TextStyle::new(9.5, UiFont::Mono, m),
            "800 ms",
        );
    }
}

fn draw_request_rows(
    ctx: &mut NetCtx<'_>,
    table: PixelRect,
    cols: NetworkCols,
    devtools: &DevToolsState,
) {
    let rows_y = table.y.saturating_add(HEADER_H);
    let rows_h = table.height.saturating_sub(HEADER_H);
    if rows_h == 0 || table.width == 0 {
        return;
    }

    let filtered: Vec<(usize, &DevToolsNetworkEntry)> = if devtools.network_filter == "Cleared" {
        Vec::new()
    } else {
        devtools
            .snapshot
            .network
            .iter()
            .enumerate()
            .filter(|(_, e)| matches_network_filter(e, &devtools.network_filter))
            .collect()
    };
    if filtered.is_empty() {
        let cleared = devtools.snapshot.network.is_empty() || devtools.network_filter == "Cleared";
        let area = PixelRect {
            x: table.x,
            y: rows_y,
            width: table.width,
            height: rows_h,
        };
        let (msg, btn) = if cleared {
            ("No requests recorded", "Record a reload")
        } else {
            ("No matching requests", "Reset filters")
        };
        draw_empty_state(ctx, area, msg, btn);
        return;
    }
    for (vis, (orig, entry)) in filtered.iter().take((rows_h / ROW_H) as usize).enumerate() {
        let row = PixelRect {
            x: table.x,
            y: rows_y.saturating_add((vis as u32) * ROW_H),
            width: table.width,
            height: ROW_H,
        };
        let sel = devtools.selected_network_idx == Some(*orig);
        draw_one_request_row(ctx, row, cols, *orig, vis, entry, sel);
    }
}

fn draw_one_request_row(
    ctx: &mut NetCtx<'_>,
    row: PixelRect,
    cols: NetworkCols,
    orig: usize,
    vis: usize,
    entry: &DevToolsNetworkEntry,
    sel: bool,
) {
    let is_err = entry.status >= 400 || entry.status == 0;
    let bg = if sel {
        ctx.palette.tint
    } else if is_err {
        ctx.syn.bad_bg
    } else if vis % 2 == 1 {
        ctx.syn.low_bg
    } else {
        ctx.palette.panel
    };
    ctx.fill(row, bg);
    if sel {
        ctx.fill(PixelRect { width: 3, ..row }, ctx.accent);
    }
    ctx.hrule(row.x, row.y.saturating_add(ROW_H - 1), row.width);
    if cols.wf_w >= 48 {
        for z in 0..=4u32 {
            ctx.vrule(cols.wf_x.saturating_add(cols.wf_w * z / 4), row.y, ROW_H);
        }
    }

    let kind = infer_type(&entry.url);
    let (icon, icon_col) = type_icon_and_color(kind, is_err, ctx.accent, ctx.syn);
    let mut vp = ctx.painter();
    draw_icon(
        &mut vp,
        icon,
        f64::from(cols.name_x + 7),
        f64::from(row.y) + 14.0,
        13.0,
        1.7,
        icon_col,
    );
    if cols.wf_w >= 48 {
        draw_waterfall_bar(ctx, &mut vp, cols, row.y, orig, entry.duration_ms, is_err);
    }
    ctx.flush(&mut vp);
    draw_row_cells(ctx, row, cols, entry, kind, sel, is_err);
}

fn draw_row_cells(
    ctx: &mut NetCtx<'_>,
    row: PixelRect,
    cols: NetworkCols,
    entry: &DevToolsNetworkEntry,
    kind: &str,
    sel: bool,
    is_err: bool,
) {
    let name_font = if sel { UiFont::Bold } else { UiFont::Regular };
    let name_col = if is_err {
        ctx.syn.red
    } else {
        ctx.palette.text
    };
    let name_max = cols.status_x.saturating_sub(cols.name_x.saturating_add(24));
    ctx.text_mid(
        TextPos::new(cols.name_x + 20, row.y, name_max),
        ROW_H,
        TextStyle::new(11.0, name_font, name_col),
        short_request_name(&entry.url),
    );
    let st = entry.status.to_string();
    let st_col = if is_err { ctx.syn.red } else { ctx.accent };
    ctx.text_mid(
        TextPos::new(cols.status_x, row.y, 46),
        ROW_H,
        TextStyle::new(10.5, UiFont::Mono, st_col),
        &st,
    );
    ctx.text_mid(
        TextPos::new(cols.type_x, row.y, 48),
        ROW_H,
        TextStyle::new(10.5, UiFont::Regular, ctx.palette.text_muted),
        kind,
    );
    if !cols.slim {
        let m_st = TextStyle::new(10.5, UiFont::Mono, ctx.palette.text_muted);
        ctx.text_mid(
            TextPos::new(cols.init_x, row.y, 104),
            ROW_H,
            m_st,
            infer_initiator(kind),
        );
        let kb = format_kb(entry.bytes);
        ctx.text_mid(TextPos::new(cols.size_x, row.y, 60), ROW_H, m_st, &kb);
    }
    let dur = format!("{} ms", entry.duration_ms);
    ctx.text_mid(
        TextPos::new(cols.time_x, row.y, 58),
        ROW_H,
        TextStyle::new(10.5, UiFont::Mono, ctx.palette.text),
        &dur,
    );
}

fn draw_waterfall_bar(
    ctx: &NetCtx<'_>,
    vp: &mut VectorPainter,
    cols: NetworkCols,
    row_y: u32,
    idx: usize,
    duration_ms: u32,
    is_err: bool,
) {
    let start_ms = ((idx as f32) * 58.0).min(WATERFALL_TOTAL_MS - 40.0);
    let dur_ms = (duration_ms.max(8) as f32).min(WATERFALL_TOTAL_MS - start_ms);
    let cols_phase = [
        ctx.palette.text_muted,
        ctx.syn.vio,
        if is_err { ctx.syn.red } else { ctx.syn.blue },
        ctx.accent,
    ];
    let mut cur_ms = start_ms;
    let bar_y = f64::from(row_y.saturating_add(ROW_H / 2 - 4));
    for (p, col) in timing_phases(dur_ms as u32).into_iter().zip(cols_phase) {
        let px0 =
            f64::from(cols.wf_x) + f64::from(cur_ms / WATERFALL_TOTAL_MS) * f64::from(cols.wf_w);
        let pw = (f64::from(p as f32 / WATERFALL_TOTAL_MS) * f64::from(cols.wf_w)).max(2.0);
        vp.fill_rounded_rect_f64(px0, bar_y, pw, 8.0, 1.5, col);
        cur_ms += p as f32;
    }
}

fn type_icon_and_color(
    kind: &str,
    is_err: bool,
    accent: [u8; 4],
    syn: &SyntaxColors,
) -> (UiIcon, [u8; 4]) {
    if is_err {
        return (UiIcon::Close, syn.red);
    }
    match kind {
        "Img" => (UiIcon::Eye, accent),
        "Doc" => (UiIcon::Globe, syn.blue),
        "Font" => (UiIcon::Sliders, syn.vio),
        "JS" => (UiIcon::Code, syn.amber),
        "CSS" => (UiIcon::Sliders, syn.blue),
        _ => (UiIcon::Network, syn.blue),
    }
}

fn matches_network_filter(entry: &DevToolsNetworkEntry, filter: &str) -> bool {
    if filter.is_empty() || filter.eq_ignore_ascii_case("All") {
        return true;
    }
    if filter.eq_ignore_ascii_case("Errors") {
        return entry.status >= 400 || entry.status == 0;
    }
    infer_type(&entry.url).eq_ignore_ascii_case(filter)
}

fn format_kb(bytes: u64) -> String {
    if bytes < 1024 {
        format!("{bytes} B")
    } else {
        format!("{:.1} KB", bytes as f64 / 1024.0)
    }
}
