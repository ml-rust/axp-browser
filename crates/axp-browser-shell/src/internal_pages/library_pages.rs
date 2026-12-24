//! Virtualized library and management page scenes for `browsr://` manager routes.

use axp_browser_proto::DownloadState;

use crate::chrome::PixelRect;
use crate::chrome_font_vector::{ChromeFont, measure_text_styled};
use crate::chrome_icons::{ChromeIcon, draw_icon};
use crate::chrome_paint::ChromePalette;
use crate::chrome_vector::VectorPainter;
use crate::model::ShellState;

use super::settings_pages::{StyledLabel, draw_rail_brand_header, emit_text, emit_text_centered};
use super::widgets::PageScene;

const NAV_WIDE_PX: u32 = 230;
const NAV_MEDIUM_PX: u32 = 188;
const NAV_STRIP_H_PX: u32 = 44;
const LIBRARY_MAX_W_PX: u32 = 850;
const BP_MEDIUM_PX: u32 = 1050;
const BP_STACK_PX: u32 = 840;
const BP_COMPACT_PX: u32 = 700;
const HEADER_TOP_PX: u32 = 32;
const FILTER_H_PX: u32 = 38;
const FILTER_GAP_Y: u32 = 20;
const ROW_HEIGHT_PX: u32 = 60;
const ROW_PAD_X: u32 = 22;
const NAV_ITEM_H_PX: u32 = 34;
const CARD_RADIUS: f64 = 15.0;
const FILTER_RADIUS: f64 = 10.0;
const SMALL_RADIUS: f64 = 8.0;
const KBD_RADIUS: f64 = 6.0;
const PILL_RADIUS: f64 = 999.0;
const SWITCH_W: u32 = 36;
const SWITCH_H: u32 = 21;
const NAV_ICON_SIZE: f64 = 16.0;
const NAV_ICON_STROKE: f64 = 1.75;

fn library_route_icon(route_id: &str) -> ChromeIcon {
    match route_id {
        "profiles" => ChromeIcon::Users,
        "spaces" => ChromeIcon::Layers,
        "routes" => ChromeIcon::ExternalLink,
        "bookmarks" => ChromeIcon::Bookmark,
        "history" => ChromeIcon::Clock,
        "downloads" => ChromeIcon::Download,
        "reading" => ChromeIcon::BookOpen,
        "extensions" => ChromeIcon::Puzzle,
        "passwords" => ChromeIcon::Key,
        "addresses" => ChromeIcon::CreditCard,
        "sessions" => ChromeIcon::Folder,
        "groups" => ChromeIcon::Layers,
        "tasks" => ChromeIcon::Activity,
        "shortcuts" => ChromeIcon::Keyboard,
        "about" => ChromeIcon::Info,
        _ => ChromeIcon::Folder,
    }
}

fn filter_placeholder(route_id: &str) -> &'static str {
    match route_id {
        "bookmarks" => "Search bookmarks",
        "history" => "Search history",
        "downloads" => "Search downloads",
        "extensions" => "Search extensions",
        "passwords" => "Search passwords",
        "shortcuts" => "Search shortcuts",
        _ => "Filter this list",
    }
}

/// All 15 library and management routes defined by the browser prototype.
pub const LIBRARY_ROUTES: &[(&str, &str)] = &[
    ("profiles", "Profiles"),
    ("spaces", "Spaces"),
    ("routes", "External link rules"),
    ("bookmarks", "Bookmarks"),
    ("history", "History"),
    ("downloads", "Downloads"),
    ("reading", "Reading list"),
    ("extensions", "Extensions"),
    ("passwords", "Passwords"),
    ("addresses", "Autofill"),
    ("sessions", "Saved sessions"),
    ("groups", "Tab groups"),
    ("tasks", "Browser task manager"),
    ("shortcuts", "Keyboard shortcuts"),
    ("about", "About & updates"),
];

/// A single row displayed inside a virtualized library or management view.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LibraryRow {
    /// Stable identifier for this row within its route.
    pub key: String,
    /// Primary display title.
    pub title: String,
    /// Secondary metadata or destination label.
    pub subtitle: String,
    /// Target route or action identifier associated with the row.
    pub target_route: String,
}

/// Visible index window for a virtualized vertical list.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VirtualSlice {
    /// Inclusive index of the first visible row.
    pub start: usize,
    /// Exclusive index past the last visible row.
    pub end: usize,
    /// Total number of rows in the backing dataset.
    pub total: usize,
    /// Vertical pixel offset into the first visible row at the top of the viewport.
    pub first_row_y_offset: u32,
}

/// Responsive layout geometry for a `.manager` library screen.
#[derive(Debug, Clone, Copy, PartialEq)]
struct ManagerLayout {
    nav_rect: PixelRect,
    nav_horizontal: bool,
    content_rect: PixelRect,
    padding: u32,
}

/// Compute the visible slice for a virtualized list without any hard row cap.
///
/// Safely handles `total == 0`, `row_h == 0`, `viewport_h == 0`, and `scroll_y` past the end.
#[must_use]
pub fn compute_virtual_slice(
    total: usize,
    viewport_h: u32,
    row_h: u32,
    scroll_y: u32,
) -> VirtualSlice {
    if total == 0 || row_h == 0 || viewport_h == 0 {
        return VirtualSlice {
            start: 0,
            end: 0,
            total,
            first_row_y_offset: 0,
        };
    }
    let start = (scroll_y / row_h) as usize;
    if start >= total {
        return VirtualSlice {
            start: total,
            end: total,
            total,
            first_row_y_offset: 0,
        };
    }
    let first_row_y_offset = scroll_y % row_h;
    let span = u64::from(viewport_h).saturating_add(u64::from(first_row_y_offset));
    let visible = span.div_ceil(u64::from(row_h)) as usize;
    let end = start.saturating_add(visible).min(total);
    VirtualSlice {
        start,
        end,
        total,
        first_row_y_offset,
    }
}

/// Build live and prototype-backed rows for a library `route_id`, filtered case-insensitively.
#[must_use]
pub fn build_library_rows(route_id: &str, state: &ShellState, filter: &str) -> Vec<LibraryRow> {
    let mut rows = match route_id {
        "profiles" => profile_rows(state),
        "spaces" => space_rows(state),
        "routes" => external_route_rows(),
        "bookmarks" => bookmark_rows(state),
        "history" => history_rows(state),
        "downloads" => download_rows(state),
        "reading" => reading_rows(),
        "extensions" => extension_rows(state),
        "passwords" => password_rows(state),
        "addresses" => address_rows(),
        "sessions" => session_rows(state),
        "groups" => group_rows(state),
        "tasks" => task_rows(state),
        "shortcuts" => shortcut_rows(),
        "about" => about_rows(state),
        _ => Vec::new(),
    };

    let needle = filter.trim().to_ascii_lowercase();
    if !needle.is_empty() {
        rows.retain(|row| {
            row.title.to_ascii_lowercase().contains(&needle)
                || row.subtitle.to_ascii_lowercase().contains(&needle)
                || row.key.to_ascii_lowercase().contains(&needle)
        });
    }
    rows
}

/// Build a responsive, virtualized [`PageScene`] for a library route.
#[cfg(test)]
#[allow(clippy::too_many_arguments)]
#[must_use]
pub(super) fn build_library_page_scene(
    route_id: &str,
    state: &ShellState,
    filter: &str,
    scroll_y: u32,
    rect: PixelRect,
    palette: &ChromePalette,
    painter: Option<&mut VectorPainter>,
    accent: [u8; 4],
) -> PageScene {
    build_library_page_styled(
        route_id, state, filter, scroll_y, rect, palette, painter, accent,
    )
    .0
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
    palette: &ChromePalette,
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
    let header_y = layout.content_rect.y.saturating_add(HEADER_TOP_PX);
    let header_h = 34u32;

    emit_text(
        &mut scene,
        &mut styled,
        inner_x,
        header_y,
        inner_w,
        28.0,
        ChromeFont::Bold,
        palette.text,
        title,
    );

    let mut y = header_y.saturating_add(header_h.saturating_add(FILTER_GAP_Y));
    let filter_box = PixelRect {
        x: inner_x,
        y,
        width: inner_w,
        height: FILTER_H_PX,
    };
    if let Some(p) = painter.as_deref_mut() {
        p.fill_rounded_rect(filter_box, FILTER_RADIUS, palette.bg);
        p.stroke_rounded_rect(filter_box, FILTER_RADIUS, 1.0, palette.divider);
        draw_icon(
            p,
            ChromeIcon::Search,
            f64::from(inner_x.saturating_add(19)),
            f64::from(y) + f64::from(FILTER_H_PX) * 0.5,
            16.0,
            1.75,
            palette.text_muted,
        );
    }
    let trimmed = filter.trim();
    let (filter_text, filter_color) = if trimmed.is_empty() {
        (filter_placeholder(route_id), palette.text_muted)
    } else {
        (trimmed, palette.text)
    };
    let filter_text_x = inner_x.saturating_add(38);
    let filter_text_y = y.saturating_add(FILTER_H_PX.saturating_sub(15) / 2);
    emit_text(
        &mut scene,
        &mut styled,
        filter_text_x,
        filter_text_y,
        inner_w.saturating_sub(50),
        13.5,
        ChromeFont::Regular,
        filter_color,
        filter_text,
    );
    y = y.saturating_add(FILTER_H_PX.saturating_add(FILTER_GAP_Y));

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
    palette: &ChromePalette,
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
    p.fill_rounded_rect(layout.nav_rect, 0.0, palette.omnibox_bg);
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
    if rect.width <= BP_STACK_PX {
        let nav_h = NAV_STRIP_H_PX.min(rect.height);
        let padding: u32 = if rect.width <= BP_COMPACT_PX { 14 } else { 20 };
        let content_y = rect.y.saturating_add(nav_h);
        let content_h = rect.height.saturating_sub(nav_h);
        let width = rect
            .width
            .saturating_sub(padding.saturating_mul(2))
            .min(LIBRARY_MAX_W_PX);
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

    let (nav_w, padding) = if rect.width <= BP_MEDIUM_PX {
        (NAV_MEDIUM_PX, 20)
    } else {
        let fluid = ((rect.width as f32) * 0.04).round() as u32;
        (NAV_WIDE_PX, fluid.clamp(18, 58))
    };
    let clamped_nav_w = nav_w.min(rect.width);
    let rem_x = rect.x.saturating_add(clamped_nav_w);
    let rem_w = rect.width.saturating_sub(clamped_nav_w);
    let lib_w = rem_w.saturating_sub(64).min(LIBRARY_MAX_W_PX);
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
fn draw_nav_labels(
    mut painter: Option<&mut VectorPainter>,
    scene: &mut PageScene,
    styled: &mut Vec<StyledLabel>,
    layout: ManagerLayout,
    active_id: &str,
    palette: &ChromePalette,
    accent: [u8; 4],
) {
    if layout.nav_horizontal {
        let mut x = layout.nav_rect.x.saturating_add(8);
        let right = layout.nav_rect.x.saturating_add(layout.nav_rect.width);
        let y = layout
            .nav_rect
            .y
            .saturating_add(layout.nav_rect.height.saturating_sub(15) / 2);
        for (id, label) in LIBRARY_ROUTES {
            if x >= right {
                break;
            }
            let tw = measure_text_styled(12.5, ChromeFont::Medium, label);
            let item_w = tw.saturating_add(20).min(right.saturating_sub(x));
            let active = *id == active_id;
            if active && let Some(p) = painter.as_deref_mut() {
                let pill = PixelRect {
                    x,
                    y: layout.nav_rect.y.saturating_add(6),
                    width: item_w,
                    height: layout.nav_rect.height.saturating_sub(12),
                };
                p.fill_rounded_rect(pill, SMALL_RADIUS, palette.tint);
            }
            let color = if active { accent } else { palette.text_muted };
            let font = if active {
                ChromeFont::SemiBold
            } else {
                ChromeFont::Medium
            };
            emit_text(
                scene,
                styled,
                x.saturating_add(10),
                y,
                item_w.saturating_sub(14),
                12.5,
                font,
                color,
                *label,
            );
            x = x.saturating_add(item_w.saturating_add(4));
        }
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
        let color = if active { accent } else { palette.text_muted };
        if let Some(p) = painter.as_deref_mut() {
            if active {
                p.fill_rounded_rect(pill, SMALL_RADIUS, palette.tint);
            }
            draw_icon(
                p,
                library_route_icon(id),
                f64::from(pill.x.saturating_add(18)),
                f64::from(pill.y) + f64::from(pill.height) * 0.5,
                NAV_ICON_SIZE,
                NAV_ICON_STROKE,
                color,
            );
        }
        let font = if active {
            ChromeFont::SemiBold
        } else {
            ChromeFont::Medium
        };
        let text_x = pill.x.saturating_add(36);
        let text_y = pill.y.saturating_add(pill.height.saturating_sub(15) / 2);
        let text_w = item_w.saturating_sub(44);
        emit_text(
            scene, styled, text_x, text_y, text_w, 13.0, font, color, *label,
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
    palette: &ChromePalette,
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
            p.fill_rounded_rect(card, CARD_RADIUS, palette.omnibox_bg);
            p.stroke_rounded_rect(card, CARD_RADIUS, 1.0, palette.divider);
        }
        let ty = y.saturating_add(60u32.saturating_sub(15) / 2);
        emit_text(
            scene,
            styled,
            x.saturating_add(ROW_PAD_X),
            ty,
            w.saturating_sub(ROW_PAD_X * 2),
            13.5,
            ChromeFont::Regular,
            palette.text_muted,
            "No matching items",
        );
        return;
    }

    let slice = compute_virtual_slice(rows.len(), list_h, ROW_HEIGHT_PX, scroll_y);
    let visible = &rows[slice.start..slice.end];
    if visible.is_empty() {
        return;
    }
    let card_h = (visible.len() as u32).saturating_mul(ROW_HEIGHT_PX);
    let card = PixelRect {
        x,
        y,
        width: w,
        height: card_h,
    };
    if let Some(p) = painter.as_deref_mut() {
        p.fill_rounded_rect(card, CARD_RADIUS, palette.omnibox_bg);
        p.stroke_rounded_rect(card, CARD_RADIUS, 1.0, palette.divider);
    }
    let last_idx = visible.len().saturating_sub(1);
    for (offset_idx, row) in visible.iter().enumerate() {
        let raw_y = (offset_idx as u32)
            .saturating_mul(ROW_HEIGHT_PX)
            .saturating_sub(slice.first_row_y_offset);
        let row_rect = PixelRect {
            x,
            y: y.saturating_add(raw_y),
            width: w,
            height: ROW_HEIGHT_PX,
        };
        if route_id == "shortcuts" {
            draw_shortcut_row(
                painter.as_deref_mut(),
                scene,
                styled,
                row_rect,
                row,
                palette,
                accent,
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
                x: x.saturating_add(ROW_PAD_X),
                y: row_rect.y.saturating_add(ROW_HEIGHT_PX).saturating_sub(1),
                width: w.saturating_sub(ROW_PAD_X * 2),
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
    palette: &ChromePalette,
    accent: [u8; 4],
) {
    if let Some(p) = painter.as_deref_mut() {
        draw_icon(
            p,
            ChromeIcon::Keyboard,
            f64::from(card.x.saturating_add(ROW_PAD_X + 9)),
            f64::from(card.y) + f64::from(card.height) * 0.5,
            17.0,
            1.75,
            accent,
        );
    }
    let mut rx = card.x.saturating_add(card.width).saturating_sub(ROW_PAD_X);
    let chip_h = 24u32;
    let chip_y = card
        .y
        .saturating_add(card.height.saturating_sub(chip_h) / 2);
    for token in row.subtitle.split_whitespace().rev() {
        let chip_w = measure_text_styled(12.0, ChromeFont::MonoMedium, token).saturating_add(16);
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
        emit_text_centered(
            scene,
            styled,
            chip,
            12.0,
            ChromeFont::MonoMedium,
            palette.text,
            token,
        );
        rx = rx.saturating_sub(6);
    }
    let title_x = card.x.saturating_add(ROW_PAD_X + 30);
    let title_y = card.y.saturating_add(card.height.saturating_sub(16) / 2);
    let title_w = rx.saturating_sub(title_x.saturating_add(12));
    emit_text(
        scene,
        styled,
        title_x,
        title_y,
        title_w,
        14.0,
        ChromeFont::Medium,
        palette.text,
        &row.title,
    );
}

fn draw_row_trailing_control(
    painter: Option<&mut VectorPainter>,
    scene: &mut PageScene,
    styled: &mut Vec<StyledLabel>,
    route_id: &str,
    card: PixelRect,
    row: &LibraryRow,
    style: (&ChromePalette, [u8; 4]),
) -> u32 {
    let (palette, accent) = style;
    let right_edge = card.x.saturating_add(card.width).saturating_sub(ROW_PAD_X);
    let icon_cy = f64::from(card.y) + f64::from(card.height) * 0.5;
    if route_id == "extensions" {
        let on = row.subtitle.contains("Enabled");
        let sw_y = card
            .y
            .saturating_add(card.height.saturating_sub(SWITCH_H) / 2);
        let sw = PixelRect {
            x: right_edge.saturating_sub(SWITCH_W),
            y: sw_y,
            width: SWITCH_W,
            height: SWITCH_H,
        };
        if let Some(p) = painter {
            let track = if on { accent } else { palette.divider };
            p.fill_rounded_rect(sw, PILL_RADIUS, track);
            let knob_x = if on {
                sw.x.saturating_add(sw.width).saturating_sub(10)
            } else {
                sw.x.saturating_add(10)
            };
            let knob = if on {
                palette.on_accent
            } else {
                palette.omnibox_bg
            };
            p.fill_circle(
                f64::from(knob_x),
                f64::from(sw.y) + f64::from(sw.height) * 0.5,
                7.5,
                knob,
            );
        }
        return SWITCH_W.saturating_add(ROW_PAD_X * 2 + 44);
    }
    if route_id == "downloads" {
        return draw_download_badge(painter, scene, styled, card, row, style);
    }
    if let Some(p) = painter {
        let cx = f64::from(right_edge.saturating_sub(8));
        draw_icon(
            p,
            ChromeIcon::ChevronRight,
            cx,
            icon_cy,
            16.0,
            1.8,
            palette.text_muted,
        );
    }
    ROW_PAD_X * 2 + 64
}

fn draw_download_badge(
    painter: Option<&mut VectorPainter>,
    scene: &mut PageScene,
    styled: &mut Vec<StyledLabel>,
    card: PixelRect,
    row: &LibraryRow,
    style: (&ChromePalette, [u8; 4]),
) -> u32 {
    let (palette, accent) = style;
    let text_x = card.x.saturating_add(ROW_PAD_X + 30);
    let right_edge = card.x.saturating_add(card.width).saturating_sub(ROW_PAD_X);
    let active = row.target_route == "download-progress";
    let badge_label = if active { "Active" } else { "Done" };
    let (bg, fg) = if active {
        (palette.raised, palette.text_muted)
    } else {
        (palette.tint, accent)
    };
    let bw = measure_text_styled(11.5, ChromeFont::SemiBold, badge_label).saturating_add(18);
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
                y: card.y.saturating_add(46),
                width: bar_w,
                height: 3,
            };
            p.fill_rounded_rect(bar, PILL_RADIUS, palette.divider);
            let fill = PixelRect {
                width: (bar.width * 52) / 100,
                ..bar
            };
            p.fill_rounded_rect(fill, PILL_RADIUS, accent);
        }
    }
    emit_text_centered(
        scene,
        styled,
        badge,
        11.5,
        ChromeFont::SemiBold,
        fg,
        badge_label,
    );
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
    palette: &ChromePalette,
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
            17.0,
            1.75,
            accent,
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
        (card.y.saturating_add(10), card.y.saturating_add(28))
    } else {
        (card.y.saturating_add(12), card.y.saturating_add(32))
    };
    emit_text(
        scene,
        styled,
        text_x,
        title_y,
        text_w,
        14.0,
        ChromeFont::Medium,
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
        ChromeFont::Regular,
        palette.text_muted,
        &row.subtitle,
    );
}

fn route_title(route_id: &str) -> &'static str {
    LIBRARY_ROUTES
        .iter()
        .find_map(|(id, title)| (*id == route_id).then_some(*title))
        .unwrap_or("Library")
}

fn make_row(
    key: impl Into<String>,
    title: impl Into<String>,
    subtitle: impl Into<String>,
    target: &str,
) -> LibraryRow {
    LibraryRow {
        key: key.into(),
        title: title.into(),
        subtitle: subtitle.into(),
        target_route: target.to_owned(),
    }
}

fn profile_rows(state: &ShellState) -> Vec<LibraryRow> {
    let mut rows: Vec<LibraryRow> = state
        .profiles
        .iter()
        .enumerate()
        .map(|(idx, profile)| {
            let subtitle = if profile.meta.id == state.active_profile_id {
                format!("Current \u{00b7} {} spaces", profile.workspaces.len())
            } else {
                format!("{} spaces", profile.workspaces.len())
            };
            let target = if profile.meta.id == state.active_profile_id {
                "edit-profile".to_owned()
            } else {
                format!("profile{idx}")
            };
            LibraryRow {
                key: format!("profile:{}", profile.meta.id),
                title: profile.meta.display_name.clone(),
                subtitle,
                target_route: target,
            }
        })
        .collect();
    rows.push(make_row(
        "profile:create",
        "Create profile",
        "Add an isolated profile with separate spaces",
        "create-profile",
    ));
    rows
}

fn space_rows(state: &ShellState) -> Vec<LibraryRow> {
    let Some(profile) = state
        .profiles
        .iter()
        .find(|p| p.meta.id == state.active_profile_id)
    else {
        return Vec::new();
    };
    let mut rows: Vec<LibraryRow> = profile
        .workspaces
        .iter()
        .enumerate()
        .map(|(idx, ws)| {
            let target = if ws.id == profile.active_workspace_id {
                "edit-space".to_owned()
            } else {
                format!("space{idx}")
            };
            LibraryRow {
                key: format!("space:{}", ws.id),
                title: ws.name.clone(),
                subtitle: format!("{} tabs", ws.tabs.len()),
                target_route: target,
            }
        })
        .collect();
    rows.push(make_row(
        "space:create",
        "New space",
        "Create a workspace inside the active profile",
        "create-space",
    ));
    rows
}

fn external_route_rows() -> Vec<LibraryRow> {
    vec![
        make_row("route:calendar", "calendar.example", "Work", "edit-rule"),
        make_row("route:photos", "photos.example", "Studio", "edit-rule"),
        make_row("route:default", "Other links", "Always ask", "routing"),
        make_row(
            "route:new",
            "New rule",
            "Route matching links to a profile",
            "add-rule",
        ),
    ]
}

fn bookmark_rows(state: &ShellState) -> Vec<LibraryRow> {
    state
        .bookmarks
        .iter()
        .enumerate()
        .map(|(idx, entry)| {
            let subtitle = match &entry.folder {
                Some(folder) if !folder.is_empty() => format!("{folder} \u{00b7} {}", entry.url),
                _ => entry.url.clone(),
            };
            LibraryRow {
                key: format!("bookmark:{idx}"),
                title: entry.title.clone(),
                subtitle,
                target_route: entry.url.clone(),
            }
        })
        .collect()
}

fn history_rows(state: &ShellState) -> Vec<LibraryRow> {
    state
        .history
        .iter()
        .enumerate()
        .map(|(idx, entry)| LibraryRow {
            key: format!("history:{idx}"),
            title: entry.title.clone(),
            subtitle: entry.url.clone(),
            target_route: entry.url.clone(),
        })
        .collect()
}

fn download_rows(state: &ShellState) -> Vec<LibraryRow> {
    state
        .downloads
        .iter()
        .map(|entry| {
            let progress = match entry.total_bytes {
                Some(total) if total > 0 => format!(
                    "{} \u{00b7} {} of {}",
                    entry.status,
                    format_bytes(entry.bytes_received),
                    format_bytes(total)
                ),
                _ => format!(
                    "{} \u{00b7} {}",
                    entry.status,
                    format_bytes(entry.bytes_received)
                ),
            };
            let target = match entry.state {
                DownloadState::InProgress | DownloadState::Queued | DownloadState::Paused => {
                    "download-progress"
                }
                DownloadState::Failed { .. } | DownloadState::Canceled => "download-error",
                DownloadState::Completed => "file-info",
            };
            make_row(
                format!("download:{}", entry.id),
                entry.filename.clone(),
                progress,
                target,
            )
        })
        .collect()
}

fn reading_rows() -> Vec<LibraryRow> {
    vec![
        make_row("reading:alpine", "Alpine sunrise", "6 min left", "article"),
        make_row("reading:notes", "Route notes", "3 min left", "notes"),
        make_row("reading:camera", "Camera settings", "Read", "article"),
    ]
}

fn extension_rows(state: &ShellState) -> Vec<LibraryRow> {
    state
        .extensions
        .iter()
        .map(|ext| {
            let status = if ext.enabled { "Enabled" } else { "Disabled" };
            make_row(
                format!("ext:{}", ext.id),
                ext.name.clone(),
                format!("v{} \u{00b7} {status}", ext.version),
                "extension-detail",
            )
        })
        .collect()
}

fn password_rows(state: &ShellState) -> Vec<LibraryRow> {
    state
        .saved_logins
        .iter()
        .enumerate()
        .map(|(idx, login)| {
            make_row(
                format!("login:{idx}"),
                login.origin.clone(),
                login.username.clone(),
                "unlock",
            )
        })
        .collect()
}

fn address_rows() -> Vec<LibraryRow> {
    vec![
        make_row("addr:home", "Alex Tan", "Kuala Lumpur", "address"),
        make_row("addr:studio", "Studio", "Penang", "address"),
        make_row(
            "addr:new",
            "New address",
            "Add an autofill profile",
            "new-address",
        ),
    ]
}

fn session_rows(state: &ShellState) -> Vec<LibraryRow> {
    let tab_count: usize = state
        .profiles
        .iter()
        .flat_map(|p| p.workspaces.iter())
        .map(|ws| ws.tabs.len())
        .sum();
    let profile_name = state
        .profiles
        .iter()
        .find(|p| p.meta.id == state.active_profile_id)
        .map_or("Default", |p| p.meta.display_name.as_str());
    vec![
        make_row(
            "session:current",
            "Current session",
            format!("{tab_count} tabs \u{00b7} {profile_name}"),
            "restore",
        ),
        make_row(
            "session:save",
            "Save current session",
            "Snapshot open tabs for later restore",
            "save-session",
        ),
    ]
}

fn group_rows(state: &ShellState) -> Vec<LibraryRow> {
    let mut rows: Vec<LibraryRow> = state
        .profiles
        .iter()
        .flat_map(|p| p.workspaces.iter())
        .map(|ws| {
            make_row(
                format!("group:{}", ws.id),
                ws.name.clone(),
                format!("{} tabs", ws.tabs.len()),
                "overview",
            )
        })
        .collect();
    rows.push(make_row(
        "group:create",
        "Group open tabs",
        "Organize open tabs into a workspace group",
        "create-group",
    ));
    rows
}

fn task_rows(state: &ShellState) -> Vec<LibraryRow> {
    let mut rows = vec![make_row(
        "task:browser",
        "Browser",
        "Shell process \u{00b7} Active",
        "process",
    )];
    for profile in &state.profiles {
        for ws in &profile.workspaces {
            for tab in &ws.tabs {
                let title = if tab.title.is_empty() {
                    tab.url.as_str()
                } else {
                    tab.title.as_str()
                };
                rows.push(make_row(
                    format!("task:tab:{}", tab.tab_id),
                    title,
                    format!("{} \u{00b7} {}", ws.name, tab.url),
                    "process",
                ));
            }
        }
    }
    rows
}

fn shortcut_rows() -> Vec<LibraryRow> {
    vec![
        make_row("key:new-tab", "New tab", "Ctrl T", "edit-key"),
        make_row("key:copy-url", "Copy page URL", "Ctrl Shift C", "edit-key"),
        make_row("key:pin", "Toggle pin", "Ctrl D", "edit-key"),
        make_row("key:sidebar", "Toggle sidebar", "Ctrl Shift S", "edit-key"),
        make_row(
            "key:profile",
            "Switch profile",
            "Alt 1\u{2013}9",
            "edit-key",
        ),
        make_row("key:palette", "Command palette", "Ctrl K", "edit-key"),
    ]
}

fn about_rows(state: &ShellState) -> Vec<LibraryRow> {
    let update_subtitle = match &state.update_ready {
        Some((version, channel)) => format!("Update ready: {version} ({channel})"),
        None => "Preview build".to_owned(),
    };
    vec![
        make_row("about:version", "browsr", update_subtitle, "version"),
        make_row(
            "about:update",
            "Check for updates",
            "Verify latest release",
            "update",
        ),
        make_row(
            "about:licenses",
            "Open-source licences",
            "Third-party notices",
            "licenses",
        ),
        make_row(
            "about:notes",
            "Release notes",
            "What changed in this build",
            "version",
        ),
    ]
}

fn format_bytes(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = 1024.0 * 1024.0;
    let b = bytes as f64;
    if b >= MB {
        format!("{:.1} MB", b / MB)
    } else if b >= KB {
        format!("{:.1} KB", b / KB)
    } else {
        format!("{bytes} B")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bookmarks::BookmarkEntry;
    use crate::internal_pages::widgets::dummy_palette;

    fn rect(width: u32, height: u32) -> PixelRect {
        PixelRect {
            x: 0,
            y: 0,
            width,
            height,
        }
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

        let mid = compute_virtual_slice(rows.len(), 300, ROW_HEIGHT_PX, 3020);
        assert_eq!(mid.start, 50);
        assert_eq!(mid.first_row_y_offset, 20);
        assert_eq!(mid.end, 56);
        assert_eq!(mid.total, 75);

        let palette = dummy_palette();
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
        assert!(wide.content_rect.width <= LIBRARY_MAX_W_PX);

        let medium = compute_manager_layout(rect(1024, 720));
        assert!(!medium.nav_horizontal);
        assert_eq!(medium.nav_rect.width, 188);
        assert!(medium.content_rect.width <= LIBRARY_MAX_W_PX);

        let stacked = compute_manager_layout(rect(800, 720));
        assert!(stacked.nav_horizontal);
        assert_eq!(stacked.nav_rect.width, 800);
        assert_eq!(stacked.nav_rect.height, NAV_STRIP_H_PX);
    }

    #[test]
    fn all_15_library_routes_build_non_empty_scenes() {
        let state = ShellState::new("default", None);
        let palette = dummy_palette();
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
}
