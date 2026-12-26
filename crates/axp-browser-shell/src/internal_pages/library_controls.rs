//! Row-level trailing controls and shortcut rows for `browsr://` library screens.

use crate::shell::font_vector::{UiFont, measure_text_styled, vertical_center_text_y};
use crate::shell::icons::{UiIcon, draw_icon};
use crate::shell::layout::PixelRect;
use crate::shell::paint::ShellPalette;
use crate::shell::vector::VectorPainter;

use super::actions::InternalHitTarget;
use super::library_data::LibraryRow;
use super::manager_ui::{
    PILL_RADIUS, ROW_PAD_X, SWITCH_H, SWITCH_W, StyledLabel, emit_text, emit_text_centered,
};
use super::widgets::PageScene;

const KBD_RADIUS: f64 = 6.0;

pub(super) fn draw_downloads_clear_button(
    painter: Option<&mut VectorPainter>,
    scene: &mut PageScene,
    styled: &mut Vec<StyledLabel>,
    inner_x: u32,
    header_y: u32,
    inner_w: u32,
    palette: &ShellPalette,
) {
    let label = "Clear finished";
    let bw = measure_text_styled(12.0, UiFont::Medium, label).saturating_add(22);
    let btn = PixelRect {
        x: inner_x.saturating_add(inner_w).saturating_sub(bw),
        y: header_y.saturating_add(4),
        width: bw,
        height: 28,
    };
    if let Some(p) = painter {
        p.fill_rounded_rect(btn, PILL_RADIUS, palette.raised);
        p.stroke_rounded_rect(btn, PILL_RADIUS, 1.0, palette.divider);
    }
    emit_text_centered(
        scene,
        styled,
        btn,
        12.0,
        UiFont::Medium,
        palette.text_muted,
        label,
    );
    scene.hit(btn, InternalHitTarget::ClearFinishedDownloads);
}

pub(super) fn draw_shortcut_row(
    mut painter: Option<&mut VectorPainter>,
    scene: &mut PageScene,
    styled: &mut Vec<StyledLabel>,
    card: PixelRect,
    row: &LibraryRow,
    palette: &ShellPalette,
) {
    if let Some(p) = painter.as_deref_mut() {
        draw_icon(
            p,
            UiIcon::Keyboard,
            f64::from(card.x.saturating_add(ROW_PAD_X + 9)),
            f64::from(card.y) + f64::from(card.height) * 0.5,
            18.0,
            1.8,
            palette.text,
        );
    }
    let mut rx = card.x.saturating_add(card.width).saturating_sub(ROW_PAD_X);
    let chip_h = 24u32;
    let chip_y = card
        .y
        .saturating_add(card.height.saturating_sub(chip_h) / 2);
    for token in row.subtitle.split_whitespace().rev() {
        let chip_w = measure_text_styled(12.0, UiFont::Mono, token).saturating_add(16);
        if rx < card.x.saturating_add(chip_w.saturating_add(160)) {
            break;
        }
        rx = rx.saturating_sub(chip_w);
        let chip = PixelRect {
            x: rx,
            y: chip_y,
            width: chip_w,
            height: chip_h,
        };
        if let Some(p) = painter.as_deref_mut() {
            let bezel = PixelRect {
                x: chip.x,
                y: chip.y.saturating_add(1),
                width: chip.width,
                height: chip.height,
            };
            p.fill_rounded_rect(bezel, KBD_RADIUS, palette.divider);
            p.fill_rounded_rect(chip, KBD_RADIUS, palette.raised);
            p.stroke_rounded_rect(chip, KBD_RADIUS, 1.0, palette.divider);
        }
        emit_text_centered(scene, styled, chip, 12.0, UiFont::Mono, palette.text, token);
        rx = rx.saturating_sub(6);
    }
    let title_x = card.x.saturating_add(ROW_PAD_X + 30);
    let title_y = vertical_center_text_y(card.y, card.height, 14.0, UiFont::Regular);
    let title_w = rx.saturating_sub(title_x.saturating_add(12));
    emit_text(
        scene,
        styled,
        title_x,
        title_y,
        title_w,
        14.0,
        UiFont::Regular,
        palette.text,
        &row.title,
    );
}

pub(super) fn draw_row_trailing_control(
    painter: Option<&mut VectorPainter>,
    scene: &mut PageScene,
    styled: &mut Vec<StyledLabel>,
    route_id: &str,
    card: PixelRect,
    row: &LibraryRow,
    style: (&ShellPalette, [u8; 4]),
) -> u32 {
    match route_id {
        "extensions" => draw_extension_controls(painter, scene, styled, card, row, style),
        "bookmarks" => draw_pill_action(
            painter,
            scene,
            styled,
            card,
            "Delete",
            row.entry_id
                .map(|id| InternalHitTarget::RemoveBookmark(id as usize)),
            style.0,
        ),
        "tasks" => {
            if let Some(tab_id) = row.entry_id {
                draw_pill_action(
                    painter,
                    scene,
                    styled,
                    card,
                    "End",
                    Some(InternalHitTarget::CloseTab(tab_id)),
                    style.0,
                )
            } else {
                ROW_PAD_X * 2 + 30
            }
        }
        "downloads" => draw_download_badge(painter, scene, styled, card, row, style),
        _ => ROW_PAD_X * 2 + 30,
    }
}

fn draw_pill_action(
    painter: Option<&mut VectorPainter>,
    scene: &mut PageScene,
    styled: &mut Vec<StyledLabel>,
    card: PixelRect,
    label: &str,
    target: Option<InternalHitTarget>,
    palette: &ShellPalette,
) -> u32 {
    let right_edge = card.x.saturating_add(card.width).saturating_sub(ROW_PAD_X);
    let rm_w = measure_text_styled(11.5, UiFont::Medium, label).saturating_add(16);
    let rm_rect = PixelRect {
        x: right_edge.saturating_sub(rm_w),
        y: card.y.saturating_add(card.height.saturating_sub(24) / 2),
        width: rm_w,
        height: 24,
    };
    if let Some(p) = painter {
        p.fill_rounded_rect(rm_rect, PILL_RADIUS, palette.raised);
        p.stroke_rounded_rect(rm_rect, PILL_RADIUS, 1.0, palette.divider);
    }
    emit_text_centered(
        scene,
        styled,
        rm_rect,
        11.5,
        UiFont::Medium,
        palette.text_muted,
        label,
    );
    if let Some(hit) = target {
        scene.hit(rm_rect, hit);
    }
    rm_w.saturating_add(ROW_PAD_X * 2 + 44)
}

fn draw_extension_controls(
    painter: Option<&mut VectorPainter>,
    scene: &mut PageScene,
    styled: &mut Vec<StyledLabel>,
    card: PixelRect,
    row: &LibraryRow,
    style: (&ShellPalette, [u8; 4]),
) -> u32 {
    let (palette, accent) = style;
    let right_edge = card.x.saturating_add(card.width).saturating_sub(ROW_PAD_X);
    let on = row.subtitle.contains("Enabled");
    let rm_w = measure_text_styled(11.5, UiFont::Medium, "Remove").saturating_add(16);
    let rm_rect = PixelRect {
        x: right_edge.saturating_sub(rm_w),
        y: card.y.saturating_add(card.height.saturating_sub(24) / 2),
        width: rm_w,
        height: 24,
    };
    let sw = PixelRect {
        x: rm_rect.x.saturating_sub(SWITCH_W + 10),
        y: card
            .y
            .saturating_add(card.height.saturating_sub(SWITCH_H) / 2),
        width: SWITCH_W,
        height: SWITCH_H,
    };
    if let Some(p) = painter {
        p.fill_rounded_rect(rm_rect, PILL_RADIUS, palette.raised);
        p.stroke_rounded_rect(rm_rect, PILL_RADIUS, 1.0, palette.divider);
        let track = if on { accent } else { palette.divider };
        p.fill_rounded_rect(sw, PILL_RADIUS, track);
        let knob_x = if on {
            sw.x.saturating_add(sw.width).saturating_sub(10)
        } else {
            sw.x.saturating_add(10)
        };
        let knob = if on { palette.on_accent } else { palette.text };
        p.fill_circle(
            f64::from(knob_x),
            f64::from(sw.y) + f64::from(sw.height) * 0.5,
            7.5,
            knob,
        );
    }
    emit_text_centered(
        scene,
        styled,
        rm_rect,
        11.5,
        UiFont::Medium,
        palette.text_muted,
        "Remove",
    );
    if let Some(idx) = row.entry_id.map(|id| id as usize) {
        scene.hit(sw, InternalHitTarget::ToggleExtensionEnabled(idx));
        scene.hit(rm_rect, InternalHitTarget::RemoveExtension(idx));
    }
    SWITCH_W
        .saturating_add(rm_w)
        .saturating_add(ROW_PAD_X * 2 + 54)
}

fn draw_download_badge(
    mut painter: Option<&mut VectorPainter>,
    scene: &mut PageScene,
    styled: &mut Vec<StyledLabel>,
    card: PixelRect,
    row: &LibraryRow,
    style: (&ShellPalette, [u8; 4]),
) -> u32 {
    let (palette, accent) = style;
    let text_x = card.x.saturating_add(ROW_PAD_X + 30);
    let right_edge = card.x.saturating_add(card.width).saturating_sub(ROW_PAD_X);
    let in_progress = row.target_route == "download-progress";
    let paused = row.target_route == "download-paused";
    let active_or_paused = in_progress || paused;
    let failed = row.target_route == "download-error";
    let badge_label = if active_or_paused {
        "Cancel"
    } else if failed {
        "Retry"
    } else {
        "Open"
    };
    let (bg, fg) = if active_or_paused || failed {
        (palette.raised, palette.text_muted)
    } else {
        (palette.tint, accent)
    };
    let bw = measure_text_styled(11.5, UiFont::SemiBold, badge_label).saturating_add(18);
    let by = card.y.saturating_add(card.height.saturating_sub(22) / 2);
    let badge = PixelRect {
        x: right_edge.saturating_sub(bw),
        y: by,
        width: bw,
        height: 22,
    };
    let left_most_x = if active_or_paused {
        draw_download_pause_resume(
            painter.as_deref_mut(),
            scene,
            styled,
            badge.x,
            by,
            paused,
            row.entry_id,
            style,
        )
    } else {
        badge.x
    };
    if let Some(p) = painter {
        p.fill_rounded_rect(badge, PILL_RADIUS, bg);
        if active_or_paused {
            p.stroke_rounded_rect(badge, PILL_RADIUS, 1.0, palette.divider);
            let bar_w = left_most_x.saturating_sub(text_x.saturating_add(16));
            let bar = PixelRect {
                x: text_x,
                y: card.y.saturating_add(card.height.saturating_sub(11)),
                width: bar_w,
                height: 4,
            };
            p.fill_rounded_rect(bar, PILL_RADIUS, palette.divider);
            let pct = u32::from(row.progress_pct.unwrap_or(0).min(100));
            let fill = PixelRect {
                width: (bar.width.saturating_mul(pct)) / 100,
                ..bar
            };
            if fill.width > 0 {
                p.fill_rounded_rect(fill, PILL_RADIUS, accent);
            }
        }
    }
    emit_text_centered(
        scene,
        styled,
        badge,
        11.5,
        UiFont::SemiBold,
        fg,
        badge_label,
    );
    if let Some(dl_id) = row.entry_id {
        let hit_target = if active_or_paused {
            InternalHitTarget::CancelDownload(dl_id)
        } else if failed {
            InternalHitTarget::RetryDownload(dl_id)
        } else {
            InternalHitTarget::OpenDownloadFolder(dl_id)
        };
        scene.hit(badge, hit_target);
    }
    right_edge
        .saturating_sub(left_most_x)
        .saturating_add(ROW_PAD_X * 2 + 44)
}

#[allow(clippy::too_many_arguments)]
fn draw_download_pause_resume(
    painter: Option<&mut VectorPainter>,
    scene: &mut PageScene,
    styled: &mut Vec<StyledLabel>,
    badge_x: u32,
    by: u32,
    paused: bool,
    entry_id: Option<u64>,
    style: (&ShellPalette, [u8; 4]),
) -> u32 {
    let (palette, accent) = style;
    let toggle_label = if paused { "Resume" } else { "Pause" };
    let tw = measure_text_styled(11.5, UiFont::SemiBold, toggle_label).saturating_add(18);
    let toggle_rect = PixelRect {
        x: badge_x.saturating_sub(tw.saturating_add(8)),
        y: by,
        width: tw,
        height: 22,
    };
    if let Some(p) = painter {
        let (t_bg, t_border) = if paused {
            (palette.tint, accent)
        } else {
            (palette.raised, palette.divider)
        };
        p.fill_rounded_rect(toggle_rect, PILL_RADIUS, t_bg);
        p.stroke_rounded_rect(toggle_rect, PILL_RADIUS, 1.0, t_border);
    }
    let toggle_fg = if paused { accent } else { palette.text };
    emit_text_centered(
        scene,
        styled,
        toggle_rect,
        11.5,
        UiFont::SemiBold,
        toggle_fg,
        toggle_label,
    );
    if let Some(dl_id) = entry_id {
        let hit = if paused {
            InternalHitTarget::ResumeDownload(dl_id)
        } else {
            InternalHitTarget::PauseDownload(dl_id)
        };
        scene.hit(toggle_rect, hit);
    }
    toggle_rect.x
}
