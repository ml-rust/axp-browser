//! Vector scene builders for `browsr://crashes` and `browsr://report`.

use axp_browser_proto::{
    BrokenSiteCategory, BrokenSiteReport, CrashKind, CrashReport, ShieldMode, sanitize_report_url,
};

use crate::model::ShellState;
use crate::shell::font_bitmap::GLYPH_H;
use crate::shell::layout::PixelRect;
use crate::shell::paint::ShellPalette;
use crate::shell::vector::VectorPainter;

use super::actions::InternalHitTarget;
use super::managers::{draw_empty_card, page_header};
use super::widgets::{PageScene, paint_option_card};

const ROW_GAP: u32 = 8;
const MAX_CRASH_ROWS: usize = 12;

const REPORT_CATEGORIES: &[(BrokenSiteCategory, &str)] = &[
    (BrokenSiteCategory::Layout, "Layout"),
    (BrokenSiteCategory::Crash, "Crash"),
    (BrokenSiteCategory::Media, "Media"),
    (BrokenSiteCategory::Login, "Login"),
    (BrokenSiteCategory::Slow, "Slow"),
    (BrokenSiteCategory::Other, "Other"),
];

/// Render `browsr://crashes` with recorded crash report rows, Delete, and Clear All actions.
pub(super) fn build_crashes_scene(
    mut painter: Option<&mut VectorPainter>,
    scene: &mut PageScene,
    state: &ShellState,
    rect: PixelRect,
    palette: &ShellPalette,
    accent: [u8; 4],
) {
    let (x, mut y, w) = page_header(
        painter.as_deref_mut(),
        scene,
        rect,
        palette,
        accent,
        "Crash Reports",
        "Local crash reports and diagnostic status.",
    );
    if state.crash_reports.is_empty() {
        draw_empty_card(
            painter,
            scene,
            PixelRect {
                x,
                y,
                width: w,
                height: 76,
            },
            palette,
            "No crash reports",
            "No renderer or host crashes have been recorded in this session.",
        );
        return;
    }

    let header_bar = PixelRect {
        x,
        y,
        width: w,
        height: 40,
    };
    paint_option_card(painter.as_deref_mut(), header_bar, false, palette, accent);
    let count_label = format!("{} recorded crash report(s)", state.crash_reports.len());
    scene.text(
        header_bar.x.saturating_add(14),
        header_bar.y.saturating_add(13),
        header_bar.width.saturating_sub(132),
        1,
        palette.text,
        &count_label,
    );
    let clear_w = 96u32.min(w.saturating_sub(24));
    let clear_rect = PixelRect {
        x: header_bar
            .x
            .saturating_add(header_bar.width.saturating_sub(clear_w + 10)),
        y: header_bar.y.saturating_add(6),
        width: clear_w,
        height: 28,
    };
    paint_option_card(painter.as_deref_mut(), clear_rect, false, palette, accent);
    scene.text(
        clear_rect.x.saturating_add(12),
        clear_rect.y.saturating_add(8),
        clear_rect.width.saturating_sub(24),
        1,
        palette.text,
        "Clear All",
    );
    scene.hit(clear_rect, InternalHitTarget::ClearCrashReports);
    y = y.saturating_add(48);

    for (idx, report) in state.crash_reports.iter().take(MAX_CRASH_ROWS).enumerate() {
        let row_rect = PixelRect {
            x,
            y,
            width: w,
            height: 54,
        };
        draw_crash_row(
            painter.as_deref_mut(),
            scene,
            row_rect,
            palette,
            accent,
            idx,
            report,
        );
        y = y.saturating_add(54 + ROW_GAP);
    }
}

fn draw_crash_row(
    mut painter: Option<&mut VectorPainter>,
    scene: &mut PageScene,
    row_rect: PixelRect,
    palette: &ShellPalette,
    accent: [u8; 4],
    idx: usize,
    report: &CrashReport,
) {
    paint_option_card(painter.as_deref_mut(), row_rect, false, palette, accent);
    if let Some(p) = painter.as_deref_mut() {
        p.fill_rounded_rect(
            PixelRect {
                x: row_rect.x.saturating_add(12),
                y: row_rect
                    .y
                    .saturating_add((row_rect.height / 2).saturating_sub(4)),
                width: 8,
                height: 8,
            },
            4.0,
            accent,
        );
    }
    let title = format!("[{}] {}", crash_kind_label(&report.kind), report.report_id);
    let detail = match report.sanitized_url.as_deref() {
        Some(url) => format!("{} — {url}", report.message),
        None => report.message.clone(),
    };
    let tx = row_rect.x.saturating_add(30);
    let tw = row_rect.width.saturating_sub(132);
    let ty = row_rect.y.saturating_add(10);
    scene.text(tx, ty, tw, 1, palette.text, &title);
    scene.text(
        tx,
        ty.saturating_add(GLYPH_H + 6),
        tw,
        1,
        palette.text_muted,
        &detail,
    );

    let delete_rect = PixelRect {
        x: row_rect.x.saturating_add(row_rect.width.saturating_sub(84)),
        y: row_rect.y.saturating_add(14),
        width: 72,
        height: 26,
    };
    paint_option_card(painter, delete_rect, false, palette, accent);
    scene.text(
        delete_rect.x.saturating_add(12),
        delete_rect.y.saturating_add(7),
        delete_rect.width.saturating_sub(24),
        1,
        palette.text,
        "Delete",
    );
    scene.hit(delete_rect, InternalHitTarget::DeleteCrashReport(idx));
}

fn crash_kind_label(kind: &CrashKind) -> &'static str {
    match kind {
        CrashKind::HostPanic => "Host Panic",
        CrashKind::RendererExit { .. } => "Renderer Exit",
        CrashKind::RendererTaskPanic => "Task Panic",
        CrashKind::RendererHang { .. } => "Renderer Hang",
        CrashKind::IpcProtocolError => "IPC Error",
    }
}

/// Render `browsr://report` with a redacted `BrokenSiteReport` preview and category selectors.
pub(super) fn build_report_site_scene(
    mut painter: Option<&mut VectorPainter>,
    scene: &mut PageScene,
    state: &ShellState,
    rect: PixelRect,
    palette: &ShellPalette,
    accent: [u8; 4],
) {
    let (x, mut y, w) = page_header(
        painter.as_deref_mut(),
        scene,
        rect,
        palette,
        accent,
        "Report Broken Site",
        "Preview sanitized compatibility details before sharing.",
    );

    let sanitized_url = state
        .report_site_url
        .as_deref()
        .and_then(sanitize_report_url)
        .or_else(|| state.active_tab().and_then(|t| sanitize_report_url(&t.url)))
        .unwrap_or_else(|| "No http/https URL captured".to_owned());

    let preview = BrokenSiteReport {
        report_id: "preview".to_owned(),
        timestamp_ms: 0,
        sanitized_url,
        category: state.report_site_category,
        description: String::new(),
        app_version: env!("CARGO_PKG_VERSION").to_owned(),
    };

    y = draw_preview_card(
        painter.as_deref_mut(),
        scene,
        PixelRect {
            x,
            y,
            width: w,
            height: 92,
        },
        palette,
        accent,
        &preview,
        state.settings.content_blocking.shield_mode,
    );
    y = y.saturating_add(14);

    scene.text(x, y, w, 1, palette.text, "Issue category");
    y = y.saturating_add(GLYPH_H + 8);
    y = draw_category_grid(
        painter.as_deref_mut(),
        scene,
        state,
        x,
        y,
        w,
        palette,
        accent,
    );
    y = y.saturating_add(14);

    let notice_rect = PixelRect {
        x,
        y,
        width: w,
        height: 68,
    };
    paint_option_card(painter, notice_rect, false, palette, accent);
    scene.text(
        notice_rect.x.saturating_add(14),
        notice_rect.y.saturating_add(12),
        notice_rect.width.saturating_sub(28),
        1,
        palette.text,
        "Redaction guarantee",
    );
    scene.text(
        notice_rect.x.saturating_add(14),
        notice_rect.y.saturating_add(34),
        notice_rect.width.saturating_sub(28),
        1,
        palette.text_muted,
        "Userinfo, query strings, fragments, and non-HTTP(S) schemes are stripped.",
    );
}

#[allow(clippy::too_many_arguments)]
fn draw_preview_card(
    painter: Option<&mut VectorPainter>,
    scene: &mut PageScene,
    card: PixelRect,
    palette: &ShellPalette,
    accent: [u8; 4],
    preview: &BrokenSiteReport,
    shield_mode: ShieldMode,
) -> u32 {
    paint_option_card(painter, card, false, palette, accent);
    let tx = card.x.saturating_add(14);
    let tw = card.width.saturating_sub(28);
    scene.text(
        tx,
        card.y.saturating_add(12),
        tw,
        1,
        palette.text,
        "Redacted report preview",
    );
    scene.text(
        tx,
        card.y.saturating_add(32),
        tw,
        1,
        palette.text_muted,
        format!("URL: {}", preview.sanitized_url),
    );
    scene.text(
        tx,
        card.y.saturating_add(50),
        tw,
        1,
        palette.text_muted,
        format!(
            "Category: {}   Shield: {}   Version: {}",
            category_label(preview.category),
            shield_mode_label(shield_mode),
            preview.app_version
        ),
    );
    scene.text(
        tx,
        card.y.saturating_add(68),
        tw,
        1,
        palette.text_muted,
        "Status: Local preview only (not transmitted)",
    );
    card.y.saturating_add(card.height)
}

#[allow(clippy::too_many_arguments)]
fn draw_category_grid(
    mut painter: Option<&mut VectorPainter>,
    scene: &mut PageScene,
    state: &ShellState,
    x: u32,
    y: u32,
    w: u32,
    palette: &ShellPalette,
    accent: [u8; 4],
) -> u32 {
    let cols = 3u32;
    let gap = 8u32;
    let card_w = w.saturating_sub(gap * (cols - 1)) / cols;
    let card_h = 34u32;
    for (idx, &(cat, label)) in REPORT_CATEGORIES.iter().enumerate() {
        let col = (idx as u32) % cols;
        let row = (idx as u32) / cols;
        let card = PixelRect {
            x: x.saturating_add(col * (card_w + gap)),
            y: y.saturating_add(row * (card_h + gap)),
            width: card_w,
            height: card_h,
        };
        let selected = state.report_site_category == cat;
        paint_option_card(painter.as_deref_mut(), card, selected, palette, accent);
        let text_color = if selected { accent } else { palette.text };
        scene.text(
            card.x.saturating_add(14),
            card.y.saturating_add(11),
            card.width.saturating_sub(28),
            1,
            text_color,
            label,
        );
        scene.hit(card, InternalHitTarget::SelectReportCategory(cat));
    }
    let rows = (REPORT_CATEGORIES.len() as u32).div_ceil(cols);
    y.saturating_add(rows * (card_h + gap))
}

fn category_label(category: BrokenSiteCategory) -> &'static str {
    match category {
        BrokenSiteCategory::Layout => "Layout",
        BrokenSiteCategory::Crash => "Crash",
        BrokenSiteCategory::Media => "Media",
        BrokenSiteCategory::Login => "Login",
        BrokenSiteCategory::Slow => "Slow",
        BrokenSiteCategory::Other => "Other",
    }
}

fn shield_mode_label(mode: ShieldMode) -> &'static str {
    match mode {
        ShieldMode::Standard => "Standard",
        ShieldMode::Strict => "Strict",
        ShieldMode::Off => "Off",
    }
}
