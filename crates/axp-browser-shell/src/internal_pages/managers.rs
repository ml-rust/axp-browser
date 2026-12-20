//! Vector scene builders for `browsr://bookmarks`, `browsr://history`,
//! `browsr://downloads`, and `browsr://passwords`.

use axp_browser_proto::{BOOKMARKS_URL, DOWNLOADS_URL, HISTORY_URL, PASSWORDS_URL};

use crate::chrome::PixelRect;
use crate::chrome_font::GLYPH_H;
use crate::chrome_paint::ChromePalette;
use crate::chrome_vector::VectorPainter;
use crate::model::ShellState;

use super::widgets::PageScene;

const CARD_RADIUS: f64 = 12.0;
const ROW_H: u32 = 44;
const ROW_GAP: u32 = 8;
const MAX_ROWS: usize = 12;

/// Dispatch a manager internal page (`bookmarks`, `history`, `downloads`, `passwords`).
pub(super) fn build_manager_scene(
    url: &str,
    painter: Option<&mut VectorPainter>,
    scene: &mut PageScene,
    state: &ShellState,
    rect: PixelRect,
    palette: &ChromePalette,
    accent: [u8; 4],
) -> bool {
    match url {
        BOOKMARKS_URL => build_bookmarks_scene(painter, scene, state, rect, palette, accent),
        HISTORY_URL => build_history_scene(painter, scene, state, rect, palette, accent),
        DOWNLOADS_URL => build_downloads_scene(painter, scene, state, rect, palette, accent),
        PASSWORDS_URL => build_passwords_scene(painter, scene, state, rect, palette, accent),
        _ => return false,
    }
    true
}

pub(super) fn build_bookmarks_scene(
    mut painter: Option<&mut VectorPainter>,
    scene: &mut PageScene,
    state: &ShellState,
    rect: PixelRect,
    palette: &ChromePalette,
    accent: [u8; 4],
) {
    let (x, mut y, w) = page_header(
        painter.as_deref_mut(),
        scene,
        rect,
        palette,
        accent,
        "Bookmarks",
        "Saved pages and imported Netscape HTML / Chromium JSON collections.",
    );
    if state.bookmarks.is_empty() {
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
            "No bookmarks yet",
            "Import a Netscape HTML or Chromium Bookmarks JSON file to populate this list.",
        );
        return;
    }
    for entry in state.bookmarks.iter().take(MAX_ROWS) {
        let subtitle = match &entry.folder {
            Some(folder) if !folder.is_empty() => format!("{folder} - {}", entry.url),
            _ => entry.url.clone(),
        };
        draw_list_row(
            painter.as_deref_mut(),
            scene,
            PixelRect {
                x,
                y,
                width: w,
                height: ROW_H,
            },
            palette,
            accent,
            &entry.title,
            &subtitle,
        );
        y = y.saturating_add(ROW_H + ROW_GAP);
    }
}

pub(super) fn build_history_scene(
    mut painter: Option<&mut VectorPainter>,
    scene: &mut PageScene,
    state: &ShellState,
    rect: PixelRect,
    palette: &ChromePalette,
    accent: [u8; 4],
) {
    let (x, mut y, w) = page_header(
        painter.as_deref_mut(),
        scene,
        rect,
        palette,
        accent,
        "History",
        "Recent local navigations stored for this profile.",
    );
    if state.history.is_empty() {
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
            "No browsing history",
            "Pages visited during this session appear here.",
        );
        return;
    }
    for entry in state.history.iter().rev().take(MAX_ROWS) {
        draw_list_row(
            painter.as_deref_mut(),
            scene,
            PixelRect {
                x,
                y,
                width: w,
                height: ROW_H,
            },
            palette,
            accent,
            &entry.title,
            &entry.url,
        );
        y = y.saturating_add(ROW_H + ROW_GAP);
    }
}

pub(super) fn build_downloads_scene(
    mut painter: Option<&mut VectorPainter>,
    scene: &mut PageScene,
    state: &ShellState,
    rect: PixelRect,
    palette: &ChromePalette,
    accent: [u8; 4],
) {
    let (x, mut y, w) = page_header(
        painter.as_deref_mut(),
        scene,
        rect,
        palette,
        accent,
        "Downloads",
        "Local file transfers initiated from active tabs.",
    );
    if state.downloads.is_empty() {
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
            "No downloads yet",
            "Completed and active downloads are listed here.",
        );
        return;
    }
    for entry in state.downloads.iter().rev().take(MAX_ROWS) {
        let subtitle = format!("{} - {} bytes", entry.status, entry.bytes_received);
        draw_list_row(
            painter.as_deref_mut(),
            scene,
            PixelRect {
                x,
                y,
                width: w,
                height: ROW_H,
            },
            palette,
            accent,
            &entry.filename,
            &subtitle,
        );
        y = y.saturating_add(ROW_H + ROW_GAP);
    }
}

pub(super) fn build_passwords_scene(
    mut painter: Option<&mut VectorPainter>,
    scene: &mut PageScene,
    state: &ShellState,
    rect: PixelRect,
    palette: &ChromePalette,
    accent: [u8; 4],
) {
    let (x, mut y, w) = page_header(
        painter.as_deref_mut(),
        scene,
        rect,
        palette,
        accent,
        "Passwords",
        "Saved sign-in metadata. Secrets stay protected inside the local vault.",
    );
    if state.saved_logins.is_empty() {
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
            "No saved logins",
            "Origin and username metadata appears here when saved.",
        );
        return;
    }
    for entry in state.saved_logins.iter().take(MAX_ROWS) {
        draw_list_row(
            painter.as_deref_mut(),
            scene,
            PixelRect {
                x,
                y,
                width: w,
                height: ROW_H,
            },
            palette,
            accent,
            &entry.origin,
            &entry.username,
        );
        y = y.saturating_add(ROW_H + ROW_GAP);
    }
}

fn page_header(
    painter: Option<&mut VectorPainter>,
    scene: &mut PageScene,
    rect: PixelRect,
    palette: &ChromePalette,
    accent: [u8; 4],
    title: &str,
    subtitle: &str,
) -> (u32, u32, u32) {
    let w = rect.width.saturating_sub(64).clamp(240, 720);
    let x = rect.x.saturating_add((rect.width.saturating_sub(w)) / 2);
    let y = rect.y.saturating_add(28);
    if let Some(p) = painter {
        p.fill_rounded_rect(
            PixelRect {
                x,
                y,
                width: 4,
                height: 22,
            },
            2.0,
            accent,
        );
    }
    scene.text(
        x.saturating_add(12),
        y,
        w.saturating_sub(12),
        2,
        palette.text,
        title,
    );
    scene.text(x, y.saturating_add(26), w, 1, palette.text_muted, subtitle);
    (x, y.saturating_add(54), w)
}

fn draw_empty_card(
    painter: Option<&mut VectorPainter>,
    scene: &mut PageScene,
    rect: PixelRect,
    palette: &ChromePalette,
    title: &str,
    detail: &str,
) {
    if let Some(p) = painter {
        p.fill_rounded_rect(rect, CARD_RADIUS, palette.omnibox_bg);
        p.stroke_rounded_rect(rect, CARD_RADIUS, 1.0, palette.divider);
    }
    scene.text(
        rect.x.saturating_add(18),
        rect.y.saturating_add(18),
        rect.width.saturating_sub(36),
        1,
        palette.text,
        title,
    );
    scene.text(
        rect.x.saturating_add(18),
        rect.y.saturating_add(40),
        rect.width.saturating_sub(36),
        1,
        palette.text_muted,
        detail,
    );
}

fn draw_list_row(
    painter: Option<&mut VectorPainter>,
    scene: &mut PageScene,
    rect: PixelRect,
    palette: &ChromePalette,
    accent: [u8; 4],
    title: &str,
    subtitle: &str,
) {
    if let Some(p) = painter {
        p.fill_rounded_rect(rect, 8.0, palette.omnibox_bg);
        p.stroke_rounded_rect(rect, 8.0, 1.0, palette.divider);
        p.fill_rounded_rect(
            PixelRect {
                x: rect.x.saturating_add(12),
                y: rect.y.saturating_add((rect.height / 2).saturating_sub(4)),
                width: 8,
                height: 8,
            },
            4.0,
            accent,
        );
    }
    let tx = rect.x.saturating_add(30);
    let tw = rect.width.saturating_sub(42);
    let ty = rect.y.saturating_add(7);
    scene.text(tx, ty, tw, 1, palette.text, title);
    scene.text(
        tx,
        ty.saturating_add(GLYPH_H + 5),
        tw,
        1,
        palette.text_muted,
        subtitle,
    );
}
