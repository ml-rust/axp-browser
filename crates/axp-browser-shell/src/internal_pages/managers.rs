//! Vector scene builders for `browsr://bookmarks`, `browsr://history`,
//! `browsr://downloads`, `browsr://passwords`, and `browsr://extensions`.

use axp_browser_proto::{
    BOOKMARKS_URL, CRASHES_URL, DOWNLOADS_URL, DownloadState, EXTENSIONS_URL, ExtensionEntry,
    HISTORY_URL, PASSWORDS_URL, REPORT_SITE_URL,
};

use crate::model::ShellState;
use crate::shell::font_bitmap::GLYPH_H;
use crate::shell::layout::PixelRect;
use crate::shell::paint::ShellPalette;
use crate::shell::vector::VectorPainter;

use super::actions::InternalHitTarget;
use super::widgets::PageScene;

const CARD_RADIUS: f64 = 12.0;
const ROW_H: u32 = 44;
const ROW_GAP: u32 = 8;
const MAX_ROWS: usize = 12;

/// Dispatch a manager internal page (`bookmarks`, `history`, `downloads`, `passwords`, `extensions`).
pub(super) fn build_manager_scene(
    url: &str,
    painter: Option<&mut VectorPainter>,
    scene: &mut PageScene,
    state: &ShellState,
    rect: PixelRect,
    palette: &ShellPalette,
    accent: [u8; 4],
) -> bool {
    match url {
        BOOKMARKS_URL => build_bookmarks_scene(painter, scene, state, rect, palette, accent),
        HISTORY_URL => build_history_scene(painter, scene, state, rect, palette, accent),
        DOWNLOADS_URL => build_downloads_scene(painter, scene, state, rect, palette, accent),
        PASSWORDS_URL => build_passwords_scene(painter, scene, state, rect, palette, accent),
        EXTENSIONS_URL => build_extensions_scene(painter, scene, state, rect, palette, accent),
        CRASHES_URL => {
            super::diagnostics_pages::build_crashes_scene(
                painter, scene, state, rect, palette, accent,
            );
        }
        REPORT_SITE_URL => {
            super::diagnostics_pages::build_report_site_scene(
                painter, scene, state, rect, palette, accent,
            );
        }
        _ => return false,
    }
    true
}

pub(super) fn build_bookmarks_scene(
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
    palette: &ShellPalette,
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
    palette: &ShellPalette,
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
    let has_finished = state.downloads.iter().any(|d| {
        matches!(
            d.state,
            DownloadState::Completed | DownloadState::Failed { .. } | DownloadState::Canceled
        )
    });
    if has_finished {
        let btn_w = 126u32.min(w);
        let btn_rect = PixelRect {
            x: x.saturating_add(w.saturating_sub(btn_w)),
            y,
            width: btn_w,
            height: 28,
        };
        draw_download_action_btn(
            painter.as_deref_mut(),
            scene,
            btn_rect,
            palette,
            "Clear Finished",
            InternalHitTarget::ClearFinishedDownloads,
        );
        y = y.saturating_add(36);
    }
    for entry in state.downloads.iter().rev().take(MAX_ROWS) {
        let subtitle = format_download_subtitle(entry);
        let row_rect = PixelRect {
            x,
            y,
            width: w,
            height: ROW_H,
        };
        draw_list_row(
            painter.as_deref_mut(),
            scene,
            row_rect,
            palette,
            accent,
            &entry.filename,
            &subtitle,
        );
        draw_download_row_actions(painter.as_deref_mut(), scene, row_rect, palette, entry);
        if matches!(entry.state, DownloadState::InProgress)
            && let Some(p) = painter.as_deref_mut()
        {
            draw_download_progress_bar(
                p,
                row_rect,
                entry.bytes_received,
                entry.total_bytes,
                palette,
                accent,
            );
        }
        y = y.saturating_add(ROW_H + ROW_GAP);
    }
}

fn draw_download_action_btn(
    painter: Option<&mut VectorPainter>,
    scene: &mut PageScene,
    rect: PixelRect,
    palette: &ShellPalette,
    label: &str,
    target: InternalHitTarget,
) {
    if let Some(p) = painter {
        p.fill_rounded_rect(rect, 6.0, palette.input_bg);
        p.stroke_rounded_rect(rect, 6.0, 1.0, palette.input_border);
    }
    let text_y = rect
        .y
        .saturating_add(rect.height.saturating_sub(GLYPH_H) / 2);
    scene.text(
        rect.x.saturating_add(8),
        text_y,
        rect.width.saturating_sub(16),
        1,
        palette.text,
        label,
    );
    scene.hit(rect, target);
}

fn draw_download_row_actions(
    mut painter: Option<&mut VectorPainter>,
    scene: &mut PageScene,
    row_rect: PixelRect,
    palette: &ShellPalette,
    entry: &crate::daily_data::DownloadEntry,
) {
    let mut actions: Vec<(&str, InternalHitTarget)> = Vec::new();
    match entry.state {
        DownloadState::Queued | DownloadState::InProgress => {
            actions.push(("Pause", InternalHitTarget::PauseDownload(entry.id)));
            actions.push(("Cancel", InternalHitTarget::CancelDownload(entry.id)));
        }
        DownloadState::Paused => {
            actions.push(("Resume", InternalHitTarget::ResumeDownload(entry.id)));
            actions.push(("Cancel", InternalHitTarget::CancelDownload(entry.id)));
        }
        DownloadState::Failed { .. } | DownloadState::Canceled => {
            actions.push(("Retry", InternalHitTarget::RetryDownload(entry.id)));
        }
        DownloadState::Completed => {
            actions.push(("Folder", InternalHitTarget::OpenDownloadFolder(entry.id)));
        }
    }
    let btn_w = 64u32;
    let btn_h = 24u32;
    let btn_y = row_rect
        .y
        .saturating_add(row_rect.height.saturating_sub(btn_h) / 2);
    let mut right = row_rect.x.saturating_add(row_rect.width.saturating_sub(10));
    for (label, target) in actions.into_iter().rev() {
        let bx = right.saturating_sub(btn_w);
        let rect = PixelRect {
            x: bx,
            y: btn_y,
            width: btn_w,
            height: btn_h,
        };
        draw_download_action_btn(painter.as_deref_mut(), scene, rect, palette, label, target);
        right = bx.saturating_sub(6);
    }
}

fn format_bytes(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = 1024.0 * 1024.0;
    const GB: f64 = 1024.0 * 1024.0 * 1024.0;
    let b = bytes as f64;
    if b >= GB {
        format!("{:.1} GB", b / GB)
    } else if b >= MB {
        format!("{:.1} MB", b / MB)
    } else if b >= KB {
        format!("{:.1} KB", b / KB)
    } else {
        format!("{bytes} B")
    }
}

fn format_download_subtitle(entry: &crate::daily_data::DownloadEntry) -> String {
    let size = match entry.total_bytes {
        Some(total) => format!(
            "{} / {}",
            format_bytes(entry.bytes_received),
            format_bytes(total)
        ),
        None => format_bytes(entry.bytes_received),
    };
    if entry.speed_bps > 0 && matches!(entry.state, DownloadState::InProgress) {
        format!(
            "{} · {} · {}/s",
            entry.status,
            size,
            format_bytes(entry.speed_bps)
        )
    } else {
        format!("{} · {}", entry.status, size)
    }
}

fn draw_download_progress_bar(
    painter: &mut VectorPainter,
    row_rect: PixelRect,
    received: u64,
    total: Option<u64>,
    palette: &ShellPalette,
    accent: [u8; 4],
) {
    let bar_h = 4u32;
    let bar_w = row_rect.width.saturating_sub(28);
    if bar_w == 0 {
        return;
    }
    let bar_x = row_rect.x.saturating_add(14);
    let bar_y = row_rect
        .y
        .saturating_add(row_rect.height.saturating_sub(bar_h + 4));
    let track_rect = PixelRect {
        x: bar_x,
        y: bar_y,
        width: bar_w,
        height: bar_h,
    };
    painter.fill_rounded_rect(track_rect, 2.0, palette.input_border);
    let fill_w = match total {
        Some(t) if t > 0 => {
            ((received as f64 / t as f64).clamp(0.0, 1.0) * bar_w as f64).round() as u32
        }
        _ => (bar_w / 3).max(8),
    };
    if fill_w > 0 {
        let fill_rect = PixelRect {
            x: bar_x,
            y: bar_y,
            width: fill_w.min(bar_w),
            height: bar_h,
        };
        painter.fill_rounded_rect(fill_rect, 2.0, accent);
    }
}

pub(super) fn build_passwords_scene(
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

pub(super) fn build_extensions_scene(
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
        "Extensions",
        "Installed Manifest V3 extensions, permissions, and runtime state.",
    );
    if state.extensions.is_empty() {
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
            "No extensions installed",
            "Load an unpacked Manifest V3 extension directory to manage it here.",
        );
        return;
    }
    for (idx, entry) in state.extensions.iter().take(MAX_ROWS).enumerate() {
        let row_rect = PixelRect {
            x,
            y,
            width: w,
            height: 52,
        };
        draw_extension_row(
            painter.as_deref_mut(),
            scene,
            row_rect,
            palette,
            accent,
            idx,
            entry,
        );
        y = y.saturating_add(52 + ROW_GAP);
    }
}

fn draw_extension_row(
    painter: Option<&mut VectorPainter>,
    scene: &mut PageScene,
    row_rect: PixelRect,
    palette: &ShellPalette,
    accent: [u8; 4],
    idx: usize,
    entry: &ExtensionEntry,
) {
    let title = format!("{} v{}", entry.name, entry.version);
    let permissions_text = if entry.permissions.is_empty() {
        "Permissions: none".to_owned()
    } else {
        format!("Permissions: {}", entry.permissions.join(", "))
    };
    let dot_color = if entry.enabled {
        accent
    } else {
        palette.text_muted
    };
    let pill_rect = PixelRect {
        x: row_rect.x.saturating_add(row_rect.width.saturating_sub(88)),
        y: row_rect.y.saturating_add(14),
        width: 74,
        height: 24,
    };
    if let Some(p) = painter {
        p.fill_rounded_rect(row_rect, 8.0, palette.omnibox_bg);
        p.stroke_rounded_rect(row_rect, 8.0, 1.0, palette.divider);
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
            dot_color,
        );
        let pill_bg = if entry.enabled {
            accent
        } else {
            palette.divider
        };
        p.fill_rounded_rect(pill_rect, 12.0, pill_bg);
    }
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
        &permissions_text,
    );
    let label = if entry.enabled { "Enabled" } else { "Disabled" };
    let label_color = if entry.enabled {
        [255, 255, 255, 255]
    } else {
        palette.text
    };
    scene.text(
        pill_rect.x.saturating_add(10),
        pill_rect.y.saturating_add(6),
        pill_rect.width.saturating_sub(20),
        1,
        label_color,
        label,
    );
    scene.hit(pill_rect, InternalHitTarget::ToggleExtensionEnabled(idx));
}

pub(super) fn page_header(
    painter: Option<&mut VectorPainter>,
    scene: &mut PageScene,
    rect: PixelRect,
    palette: &ShellPalette,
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

pub(super) fn draw_empty_card(
    painter: Option<&mut VectorPainter>,
    scene: &mut PageScene,
    rect: PixelRect,
    palette: &ShellPalette,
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
    palette: &ShellPalette,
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

#[cfg(test)]
mod tests {
    use axp_browser_proto::{DOWNLOADS_URL, DownloadState, ShellControlCommand};

    use crate::daily_data::DownloadEntry;
    use crate::internal_pages::actions::{
        InternalHitTarget, control_command_for_internal_target, hit_test_internal_page,
    };
    use crate::internal_pages::widgets::{PageScene, dummy_palette};
    use crate::model::ShellState;
    use crate::shell::layout::PixelRect;

    use super::build_downloads_scene;

    #[test]
    fn downloads_scene_hit_tests_pause_and_clear_finished() {
        let mut state = ShellState::new("default", Some(DOWNLOADS_URL));
        state.apply_host_tab_sync(
            &[(10, "Downloads".to_owned(), DOWNLOADS_URL.to_owned())],
            Some(10),
        );
        state.downloads.push(DownloadEntry {
            id: 1,
            filename: "done.zip".to_owned(),
            url: "https://example.com/done.zip".to_owned(),
            dest_path: "/tmp/done.zip".to_owned(),
            status: "Completed".to_owned(),
            bytes_received: 100,
            total_bytes: Some(100),
            speed_bps: 0,
            state: DownloadState::Completed,
        });
        state.downloads.push(DownloadEntry {
            id: 2,
            filename: "active.bin".to_owned(),
            url: "https://example.com/active.bin".to_owned(),
            dest_path: "/tmp/active.bin".to_owned(),
            status: "Downloading".to_owned(),
            bytes_received: 50,
            total_bytes: Some(100),
            speed_bps: 10,
            state: DownloadState::InProgress,
        });
        let rect = PixelRect {
            x: 0,
            y: 0,
            width: 800,
            height: 600,
        };
        let palette = dummy_palette();
        let mut scene = PageScene::new();
        build_downloads_scene(None, &mut scene, &state, rect, &palette, [0, 120, 255, 255]);

        let clear_hit = scene
            .hits
            .iter()
            .find(|h| h.target == InternalHitTarget::ClearFinishedDownloads)
            .map(|h| h.rect);
        let pause_hit = scene
            .hits
            .iter()
            .find(|h| h.target == InternalHitTarget::PauseDownload(2))
            .map(|h| h.rect);

        let clear_rect = clear_hit.expect("clear finished hit box");
        let pause_rect = pause_hit.expect("pause download hit box");

        let hit_clear = hit_test_internal_page(
            &state,
            rect,
            (clear_rect.x + 4) as f32,
            (clear_rect.y + 4) as f32,
        );
        assert_eq!(hit_clear, Some(InternalHitTarget::ClearFinishedDownloads));
        assert_eq!(
            control_command_for_internal_target(&state, &InternalHitTarget::ClearFinishedDownloads),
            Some(ShellControlCommand::ClearDownloads)
        );

        let hit_pause = hit_test_internal_page(
            &state,
            rect,
            (pause_rect.x + 4) as f32,
            (pause_rect.y + 4) as f32,
        );
        assert_eq!(hit_pause, Some(InternalHitTarget::PauseDownload(2)));
        assert_eq!(
            control_command_for_internal_target(&state, &InternalHitTarget::PauseDownload(2)),
            Some(ShellControlCommand::PauseDownload { id: 2 })
        );
    }
}
