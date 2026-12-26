//! Virtualized library and management page scenes for `browsr://` manager routes.

use crate::model::ShellState;
use crate::shell::font_vector::{UiFont, measure_text_styled, vertical_center_text_y};
use crate::shell::icons::{UiIcon, draw_icon};
use crate::shell::layout::PixelRect;
use crate::shell::paint::ShellPalette;
use crate::shell::vector::VectorPainter;

use super::actions::InternalHitTarget;
pub use super::library_data::{
    LIBRARY_ROUTES, LibraryRow, VirtualSlice, build_library_rows, compute_virtual_slice,
};
use super::library_data::{
    filter_placeholder, library_route_icon, library_row_hit_target, route_title,
};
use super::manager_ui::{
    BP_COMPACT, BP_MEDIUM, CARD_RADIUS, FILTER_MARGIN_Y, HEADER_TOP_Y, LIBRARY_MAX_W,
    NAV_COMPACT_H, NAV_ICON_SIZE, NAV_ICON_STROKE, NAV_MEDIUM_W, NAV_WIDE_W, PILL_RADIUS, ROW_H,
    ROW_PAD_X, SMALL_RADIUS, SWITCH_H, SWITCH_W, StyledLabel, draw_rail_brand_header, emit_text,
    emit_text_centered, paint_filter_bar,
};
use super::widgets::PageScene;

const BP_COMPACT_PX: u32 = 700;
const NAV_ITEM_H_PX: u32 = 38;
const KBD_RADIUS: f64 = 6.0;

/// Responsive layout geometry for a `.manager` library screen.
#[derive(Debug, Clone, Copy, PartialEq)]
struct ManagerLayout {
    nav_rect: PixelRect,
    nav_horizontal: bool,
    content_rect: PixelRect,
    padding: u32,
}

/// Build a responsive, virtualized [`PageScene`] and styled Orlo text ops for a library route.
#[allow(clippy::too_many_arguments)]
#[must_use]
pub(super) fn build_library_page_styled(
    route_id: &str,
    state: &ShellState,
    filter: &str,
    scroll_y: u32,
    rect: PixelRect,
    palette: &ShellPalette,
    mut painter: Option<&mut VectorPainter>,
    accent: [u8; 4],
) -> (PageScene, Vec<StyledLabel>) {
    let mut scene = PageScene::new();
    let mut styled = Vec::new();
    let layout = compute_manager_layout(rect);
    let title = route_title(route_id);
    let rows = build_library_rows(route_id, state, filter);

    paint_content_backdrop(painter.as_deref_mut(), rect, layout, palette);
    draw_nav_labels(
        painter.as_deref_mut(),
        &mut scene,
        &mut styled,
        layout,
        route_id,
        palette,
        accent,
    );

    let pad = layout.padding;
    let inner_x = layout.content_rect.x;
    let inner_w = layout.content_rect.width;
    let header_y = layout.content_rect.y.saturating_add(HEADER_TOP_Y);
    let header_h = 36u32;

    emit_text(
        &mut scene,
        &mut styled,
        inner_x,
        header_y,
        inner_w,
        30.0,
        UiFont::Bold,
        palette.text,
        title,
    );

    let mut y = header_y.saturating_add(header_h.saturating_add(FILTER_MARGIN_Y));
    y = paint_filter_bar(
        painter.as_deref_mut(),
        &mut scene,
        &mut styled,
        inner_x,
        y,
        inner_w,
        filter,
        filter_placeholder(route_id),
        palette,
    );

    let bottom = layout
        .content_rect
        .y
        .saturating_add(layout.content_rect.height)
        .saturating_sub(pad);
    let list_h = bottom.saturating_sub(y);

    draw_virtual_rows(
        painter,
        &mut scene,
        &mut styled,
        route_id,
        &rows,
        inner_x,
        y,
        inner_w,
        list_h,
        scroll_y,
        palette,
        accent,
    );
    (scene, styled)
}

fn paint_content_backdrop(
    painter: Option<&mut VectorPainter>,
    rect: PixelRect,
    layout: ManagerLayout,
    palette: &ShellPalette,
) {
    let Some(p) = painter else {
        return;
    };
    let body = if layout.nav_horizontal {
        PixelRect {
            x: rect.x,
            y: rect.y.saturating_add(layout.nav_rect.height),
            width: rect.width,
            height: rect.height.saturating_sub(layout.nav_rect.height),
        }
    } else {
        PixelRect {
            x: rect.x.saturating_add(layout.nav_rect.width),
            y: rect.y,
            width: rect.width.saturating_sub(layout.nav_rect.width),
            height: rect.height,
        }
    };
    p.fill_rounded_rect(body, 0.0, palette.content_bg);
    p.fill_rounded_rect(layout.nav_rect, 0.0, palette.panel);
    if layout.nav_horizontal {
        let div = PixelRect {
            x: layout.nav_rect.x,
            y: layout
                .nav_rect
                .y
                .saturating_add(layout.nav_rect.height)
                .saturating_sub(1),
            width: layout.nav_rect.width,
            height: 1,
        };
        p.fill_rounded_rect(div, 0.0, palette.divider);
    } else {
        let div = PixelRect {
            x: layout
                .nav_rect
                .x
                .saturating_add(layout.nav_rect.width)
                .saturating_sub(1),
            y: layout.nav_rect.y,
            width: 1,
            height: layout.nav_rect.height,
        };
        p.fill_rounded_rect(div, 0.0, palette.divider);
    }
}

fn compute_manager_layout(rect: PixelRect) -> ManagerLayout {
    if rect.width <= BP_COMPACT {
        let nav_h = NAV_COMPACT_H.min(rect.height);
        let padding: u32 = if rect.width <= BP_COMPACT_PX { 14 } else { 20 };
        let content_y = rect.y.saturating_add(nav_h);
        let content_h = rect.height.saturating_sub(nav_h);
        let width = rect
            .width
            .saturating_sub(padding.saturating_mul(2))
            .min(LIBRARY_MAX_W);
        let x = rect.x.saturating_add(rect.width.saturating_sub(width) / 2);
        return ManagerLayout {
            nav_rect: PixelRect {
                x: rect.x,
                y: rect.y,
                width: rect.width,
                height: nav_h,
            },
            nav_horizontal: true,
            content_rect: PixelRect {
                x,
                y: content_y,
                width,
                height: content_h,
            },
            padding,
        };
    }

    let (nav_w, padding) = if rect.width <= BP_MEDIUM {
        (NAV_MEDIUM_W, 20)
    } else {
        let fluid = ((rect.width as f32) * 0.04).round() as u32;
        (NAV_WIDE_W, fluid.clamp(18, 58))
    };
    let clamped_nav_w = nav_w.min(rect.width);
    let rem_x = rect.x.saturating_add(clamped_nav_w);
    let rem_w = rect.width.saturating_sub(clamped_nav_w);
    let lib_w = rem_w.saturating_sub(64).min(LIBRARY_MAX_W);
    let lib_x = rem_x.saturating_add(rem_w.saturating_sub(lib_w) / 2);

    ManagerLayout {
        nav_rect: PixelRect {
            x: rect.x,
            y: rect.y,
            width: clamped_nav_w,
            height: rect.height,
        },
        nav_horizontal: false,
        content_rect: PixelRect {
            x: lib_x,
            y: rect.y,
            width: lib_w,
            height: rect.height,
        },
        padding,
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_nav_horizontal(
    mut painter: Option<&mut VectorPainter>,
    scene: &mut PageScene,
    styled: &mut Vec<StyledLabel>,
    layout: ManagerLayout,
    active_id: &str,
    palette: &ShellPalette,
    accent: [u8; 4],
) {
    let mut x = layout.nav_rect.x.saturating_add(8);
    let right = layout.nav_rect.x.saturating_add(layout.nav_rect.width);
    let y = vertical_center_text_y(
        layout.nav_rect.y,
        layout.nav_rect.height,
        12.5,
        UiFont::Regular,
    );
    for (id, label) in LIBRARY_ROUTES {
        if x >= right {
            break;
        }
        let tw = measure_text_styled(12.5, UiFont::Regular, label);
        let item_w = tw.saturating_add(20).min(right.saturating_sub(x));
        let active = *id == active_id;
        let pill = PixelRect {
            x,
            y: layout.nav_rect.y.saturating_add(6),
            width: item_w,
            height: layout.nav_rect.height.saturating_sub(12),
        };
        if active && let Some(p) = painter.as_deref_mut() {
            p.fill_rounded_rect(pill, SMALL_RADIUS, palette.tint);
        }
        let color = if active { accent } else { palette.text };
        emit_text(
            scene,
            styled,
            x.saturating_add(10),
            y,
            item_w.saturating_sub(14),
            12.5,
            UiFont::Regular,
            color,
            *label,
        );
        scene.hit(
            pill,
            InternalHitTarget::NavigateUrl {
                url: format!("browsr://{id}"),
                title: (*label).to_owned(),
            },
        );
        x = x.saturating_add(item_w.saturating_add(4));
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_nav_labels(
    mut painter: Option<&mut VectorPainter>,
    scene: &mut PageScene,
    styled: &mut Vec<StyledLabel>,
    layout: ManagerLayout,
    active_id: &str,
    palette: &ShellPalette,
    accent: [u8; 4],
) {
    if layout.nav_horizontal {
        draw_nav_horizontal(painter, scene, styled, layout, active_id, palette, accent);
        return;
    }

    let x = layout.nav_rect.x.saturating_add(10);
    let item_w = layout.nav_rect.width.saturating_sub(20);
    let mut y = draw_rail_brand_header(
        painter.as_deref_mut(),
        scene,
        styled,
        layout.nav_rect,
        "LIBRARY",
        palette,
        accent,
    );
    let bottom = layout.nav_rect.y.saturating_add(layout.nav_rect.height);

    for (id, label) in LIBRARY_ROUTES {
        if y.saturating_add(NAV_ITEM_H_PX) > bottom {
            break;
        }
        let pill = PixelRect {
            x,
            y: y.saturating_add(1),
            width: item_w,
            height: NAV_ITEM_H_PX.saturating_sub(2),
        };
        let active = *id == active_id;
        let color = if active { accent } else { palette.text };
        if let Some(p) = painter.as_deref_mut() {
            if active {
                p.fill_rounded_rect(pill, SMALL_RADIUS, palette.tint);
            }
            draw_icon(
                p,
                library_route_icon(id),
                f64::from(pill.x.saturating_add(19)),
                f64::from(pill.y) + f64::from(pill.height) * 0.5,
                NAV_ICON_SIZE,
                NAV_ICON_STROKE,
                color,
            );
        }
        let text_x = pill.x.saturating_add(38);
        let text_y = vertical_center_text_y(pill.y, pill.height, 13.5, UiFont::Regular);
        let text_w = item_w.saturating_sub(46);
        emit_text(
            scene,
            styled,
            text_x,
            text_y,
            text_w,
            13.5,
            UiFont::Regular,
            color,
            *label,
        );
        scene.hit(
            pill,
            InternalHitTarget::NavigateUrl {
                url: format!("browsr://{id}"),
                title: (*label).to_owned(),
            },
        );
        y = y.saturating_add(NAV_ITEM_H_PX);
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_virtual_rows(
    mut painter: Option<&mut VectorPainter>,
    scene: &mut PageScene,
    styled: &mut Vec<StyledLabel>,
    route_id: &str,
    rows: &[LibraryRow],
    x: u32,
    y: u32,
    w: u32,
    list_h: u32,
    scroll_y: u32,
    palette: &ShellPalette,
    accent: [u8; 4],
) {
    if rows.is_empty() {
        let card = PixelRect {
            x,
            y,
            width: w,
            height: 60,
        };
        if let Some(p) = painter {
            p.fill_rounded_rect(card, CARD_RADIUS, palette.panel);
            p.stroke_rounded_rect(card, CARD_RADIUS, 1.0, palette.divider);
        }
        let ty = vertical_center_text_y(y, 60, 13.5, UiFont::Regular);
        emit_text(
            scene,
            styled,
            x.saturating_add(ROW_PAD_X),
            ty,
            w.saturating_sub(ROW_PAD_X * 2),
            13.5,
            UiFont::Regular,
            palette.text_muted,
            "No matching items",
        );
        return;
    }

    let slice = compute_virtual_slice(rows.len(), list_h, ROW_H, scroll_y);
    let visible = &rows[slice.start..slice.end];
    if visible.is_empty() {
        return;
    }
    let card_h = (visible.len() as u32).saturating_mul(ROW_H);
    let card = PixelRect {
        x,
        y,
        width: w,
        height: card_h,
    };
    if let Some(p) = painter.as_deref_mut() {
        p.fill_rounded_rect(card, CARD_RADIUS, palette.panel);
        p.stroke_rounded_rect(card, CARD_RADIUS, 1.0, palette.divider);
    }
    let last_idx = visible.len().saturating_sub(1);
    for (offset_idx, row) in visible.iter().enumerate() {
        let raw_y = (offset_idx as u32)
            .saturating_mul(ROW_H)
            .saturating_sub(slice.first_row_y_offset);
        let row_rect = PixelRect {
            x,
            y: y.saturating_add(raw_y),
            width: w,
            height: ROW_H,
        };
        if route_id == "shortcuts" {
            draw_shortcut_row(
                painter.as_deref_mut(),
                scene,
                styled,
                row_rect,
                row,
                palette,
            );
        } else {
            draw_standard_row(
                painter.as_deref_mut(),
                scene,
                styled,
                route_id,
                row_rect,
                row,
                palette,
                accent,
            );
        }
        if offset_idx < last_idx
            && let Some(p) = painter.as_deref_mut()
        {
            let div = PixelRect {
                x,
                y: row_rect.y.saturating_add(ROW_H).saturating_sub(1),
                width: w,
                height: 1,
            };
            p.fill_rounded_rect(div, 0.0, palette.divider);
        }
    }
}

fn draw_shortcut_row(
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

fn draw_row_trailing_control(
    mut painter: Option<&mut VectorPainter>,
    scene: &mut PageScene,
    styled: &mut Vec<StyledLabel>,
    route_id: &str,
    card: PixelRect,
    row: &LibraryRow,
    style: (&ShellPalette, [u8; 4]),
) -> u32 {
    let (palette, accent) = style;
    let right_edge = card.x.saturating_add(card.width).saturating_sub(ROW_PAD_X);
    if route_id == "extensions" {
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
        if let Some(p) = painter.as_deref_mut() {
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
        return SWITCH_W
            .saturating_add(rm_w)
            .saturating_add(ROW_PAD_X * 2 + 54);
    }
    if route_id == "bookmarks" {
        let rm_w = measure_text_styled(11.5, UiFont::Medium, "Delete").saturating_add(16);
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
            "Delete",
        );
        if let Some(idx) = row.entry_id.map(|id| id as usize) {
            scene.hit(rm_rect, InternalHitTarget::RemoveBookmark(idx));
        }
        return rm_w.saturating_add(ROW_PAD_X * 2 + 44);
    }
    if route_id == "downloads" {
        return draw_download_badge(painter, scene, styled, card, row, style);
    }
    ROW_PAD_X * 2 + 30
}

fn draw_download_badge(
    painter: Option<&mut VectorPainter>,
    scene: &mut PageScene,
    styled: &mut Vec<StyledLabel>,
    card: PixelRect,
    row: &LibraryRow,
    style: (&ShellPalette, [u8; 4]),
) -> u32 {
    let (palette, accent) = style;
    let text_x = card.x.saturating_add(ROW_PAD_X + 30);
    let right_edge = card.x.saturating_add(card.width).saturating_sub(ROW_PAD_X);
    let active = row.target_route == "download-progress";
    let failed = row.target_route == "download-error";
    let badge_label = if active {
        "Cancel"
    } else if failed {
        "Retry"
    } else {
        "Open"
    };
    let (bg, fg) = if active || failed {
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
    if let Some(p) = painter {
        p.fill_rounded_rect(badge, PILL_RADIUS, bg);
        if active {
            p.stroke_rounded_rect(badge, PILL_RADIUS, 1.0, palette.divider);
            let bar_w = badge.x.saturating_sub(text_x.saturating_add(16));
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
        let hit_target = if active {
            InternalHitTarget::CancelDownload(dl_id)
        } else if failed {
            InternalHitTarget::RetryDownload(dl_id)
        } else {
            InternalHitTarget::OpenDownloadFolder(dl_id)
        };
        scene.hit(badge, hit_target);
    }
    bw.saturating_add(ROW_PAD_X * 2 + 44)
}

#[allow(clippy::too_many_arguments)]
fn draw_standard_row(
    mut painter: Option<&mut VectorPainter>,
    scene: &mut PageScene,
    styled: &mut Vec<StyledLabel>,
    route_id: &str,
    card: PixelRect,
    row: &LibraryRow,
    palette: &ShellPalette,
    accent: [u8; 4],
) {
    let icon_cx = f64::from(card.x.saturating_add(ROW_PAD_X + 9));
    let icon_cy = f64::from(card.y) + f64::from(card.height) * 0.5;
    if let Some(p) = painter.as_deref_mut() {
        draw_icon(
            p,
            library_route_icon(route_id),
            icon_cx,
            icon_cy,
            18.0,
            1.8,
            palette.text,
        );
    }
    let text_x = card.x.saturating_add(ROW_PAD_X + 30);
    let right_pad = draw_row_trailing_control(
        painter,
        scene,
        styled,
        route_id,
        card,
        row,
        (palette, accent),
    );
    let text_w = card.width.saturating_sub(right_pad);
    let is_active_download = route_id == "downloads" && row.target_route == "download-progress";
    let (title_y, sub_y) = if is_active_download {
        (card.y.saturating_add(8), card.y.saturating_add(26))
    } else {
        (card.y.saturating_add(12), card.y.saturating_add(32))
    };
    let row_hit_w = card
        .width
        .saturating_sub(right_pad.saturating_sub(ROW_PAD_X + 30));
    if let Some(target) = library_row_hit_target(route_id, row) {
        scene.hit(
            PixelRect {
                width: row_hit_w.max(1),
                ..card
            },
            target,
        );
    }
    emit_text(
        scene,
        styled,
        text_x,
        title_y,
        text_w,
        14.0,
        UiFont::Regular,
        palette.text,
        &row.title,
    );
    emit_text(
        scene,
        styled,
        text_x,
        sub_y,
        text_w,
        12.5,
        UiFont::Regular,
        palette.text_muted,
        &row.subtitle,
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bookmarks::BookmarkEntry;
    use crate::internal_pages::widgets::theme_palette;
    use crate::model::ThemeMode;

    fn rect(width: u32, height: u32) -> PixelRect {
        PixelRect {
            x: 0,
            y: 0,
            width,
            height,
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn build_library_page_scene(
        route_id: &str,
        state: &ShellState,
        filter: &str,
        scroll_y: u32,
        rect: PixelRect,
        palette: &ShellPalette,
        painter: Option<&mut VectorPainter>,
        accent: [u8; 4],
    ) -> PageScene {
        build_library_page_styled(
            route_id, state, filter, scroll_y, rect, palette, painter, accent,
        )
        .0
    }

    #[test]
    fn virtual_slice_handles_empty_zero_and_past_end() {
        assert_eq!(
            compute_virtual_slice(0, 400, 60, 0),
            VirtualSlice {
                start: 0,
                end: 0,
                total: 0,
                first_row_y_offset: 0,
            }
        );
        assert_eq!(
            compute_virtual_slice(100, 400, 0, 0),
            VirtualSlice {
                start: 0,
                end: 0,
                total: 100,
                first_row_y_offset: 0,
            }
        );
        assert_eq!(
            compute_virtual_slice(10, 400, 60, 1200),
            VirtualSlice {
                start: 10,
                end: 10,
                total: 10,
                first_row_y_offset: 0,
            }
        );
    }

    #[test]
    fn virtual_slice_handles_over_50_seeded_rows_without_cap() {
        let mut state = ShellState::new("default", None);
        for i in 0..75 {
            state.bookmarks.push(BookmarkEntry {
                title: format!("Bookmark {i:02}"),
                url: format!("https://example.test/{i}"),
                folder: Some("Seeded".to_owned()),
            });
        }

        let rows = build_library_rows("bookmarks", &state, "");
        assert_eq!(rows.len(), 75);

        let mid = compute_virtual_slice(rows.len(), 300, ROW_H, 3020);
        assert_eq!(mid.start, 50);
        assert_eq!(mid.first_row_y_offset, 20);
        assert_eq!(mid.end, 56);
        assert_eq!(mid.total, 75);

        let palette = theme_palette(ThemeMode::Light);
        let scene = build_library_page_scene(
            "bookmarks",
            &state,
            "",
            3020,
            rect(1280, 720),
            &palette,
            None,
            [0x4e, 0xf7, 0xcf, 0xff],
        );
        assert!(scene.labels.iter().any(|l| l.text == "Bookmark 50"));
        assert!(!scene.labels.iter().any(|l| l.text == "Bookmark 00"));
    }

    #[test]
    fn library_rows_filter_case_insensitively() {
        let mut state = ShellState::new("default", None);
        state.bookmarks.push(BookmarkEntry {
            title: "Alpine Sunrise".to_owned(),
            url: "https://lake.example/sunrise".to_owned(),
            folder: Some("Travel".to_owned()),
        });
        state.bookmarks.push(BookmarkEntry {
            title: "API Reference".to_owned(),
            url: "https://docs.example/api".to_owned(),
            folder: None,
        });

        let filtered = build_library_rows("bookmarks", &state, "aLpInE");
        assert_eq!(filtered.len(), 1);
        assert_eq!(filtered[0].title, "Alpine Sunrise");

        let url_filtered = build_library_rows("bookmarks", &state, "DOCS.EXAMPLE");
        assert_eq!(url_filtered.len(), 1);
        assert_eq!(url_filtered[0].title, "API Reference");
    }

    #[test]
    fn library_scene_responsive_breakpoints() {
        let wide = compute_manager_layout(rect(1280, 720));
        assert!(!wide.nav_horizontal);
        assert_eq!(wide.nav_rect.width, 230);
        assert!(wide.content_rect.width <= LIBRARY_MAX_W);

        let medium = compute_manager_layout(rect(1024, 720));
        assert!(!medium.nav_horizontal);
        assert_eq!(medium.nav_rect.width, 188);
        assert!(medium.content_rect.width <= LIBRARY_MAX_W);

        let stacked = compute_manager_layout(rect(800, 720));
        assert!(stacked.nav_horizontal);
        assert_eq!(stacked.nav_rect.width, 800);
        assert_eq!(stacked.nav_rect.height, NAV_COMPACT_H);
    }

    #[test]
    fn all_15_library_routes_build_non_empty_scenes() {
        let state = ShellState::new("default", None);
        let palette = theme_palette(ThemeMode::Light);
        assert_eq!(LIBRARY_ROUTES.len(), 15);
        for (route_id, expected_title) in LIBRARY_ROUTES {
            let scene = build_library_page_scene(
                route_id,
                &state,
                "",
                0,
                rect(1280, 720),
                &palette,
                None,
                [0x4e, 0xf7, 0xcf, 0xff],
            );
            assert!(
                !scene.labels.is_empty(),
                "route `{route_id}` produced empty scene"
            );
            assert!(
                scene.labels.iter().any(|l| l.text == *expected_title),
                "route `{route_id}` missing title `{expected_title}`"
            );
        }
    }

    #[test]
    fn library_pages_register_interactive_hits_for_nav_bookmarks_downloads_and_extensions() {
        let mut state = ShellState::new("default", None);
        state.bookmarks.push(BookmarkEntry {
            title: "Docs".to_owned(),
            url: "https://example.org/docs".to_owned(),
            folder: None,
        });
        state.downloads.push(crate::daily_data::DownloadEntry {
            id: 42,
            filename: "archive.tar.gz".to_owned(),
            dest_path: "/tmp/archive.tar.gz".to_owned(),
            url: "https://example.org/archive.tar.gz".to_owned(),
            status: "In Progress".to_owned(),
            bytes_received: 250,
            total_bytes: Some(1000),
            speed_bps: 100,
            state: axp_browser_proto::DownloadState::InProgress,
        });
        state.extensions.push(axp_browser_proto::ExtensionEntry {
            id: "ext-1".to_owned(),
            name: "Reader".to_owned(),
            version: "1.0.0".to_owned(),
            enabled: true,
            permissions: Vec::new(),
        });
        let palette = theme_palette(ThemeMode::Light);
        let accent = [0x4e, 0xf7, 0xcf, 0xff];

        let bm_scene = build_library_page_scene(
            "bookmarks",
            &state,
            "",
            0,
            rect(1280, 720),
            &palette,
            None,
            accent,
        );
        assert!(bm_scene.hits.iter().any(|h| matches!(
            &h.target,
            InternalHitTarget::NavigateUrl { url, .. } if url == "https://example.org/docs"
        )));
        assert!(
            bm_scene
                .hits
                .iter()
                .any(|h| h.target == InternalHitTarget::RemoveBookmark(0))
        );

        let dl_rows = build_library_rows("downloads", &state, "");
        assert_eq!(dl_rows[0].progress_pct, Some(25));
        let dl_scene = build_library_page_scene(
            "downloads",
            &state,
            "",
            0,
            rect(1280, 720),
            &palette,
            None,
            accent,
        );
        assert!(
            dl_scene
                .hits
                .iter()
                .any(|h| h.target == InternalHitTarget::CancelDownload(42))
        );

        let ext_scene = build_library_page_scene(
            "extensions",
            &state,
            "",
            0,
            rect(1280, 720),
            &palette,
            None,
            accent,
        );
        assert!(
            ext_scene
                .hits
                .iter()
                .any(|h| h.target == InternalHitTarget::ToggleExtensionEnabled(0))
        );
        assert!(
            ext_scene
                .hits
                .iter()
                .any(|h| h.target == InternalHitTarget::RemoveExtension(0))
        );
    }
}
