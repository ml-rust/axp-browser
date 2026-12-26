//! Unified Settings responsive scene builder.

use crate::model::ShellState;
use crate::shell::font_vector::{UiFont, measure_text_styled, vertical_center_text_y};
use crate::shell::icons::{UiIcon, draw_icon};
use crate::shell::layout::PixelRect;
use crate::shell::paint::ShellPalette;
use crate::shell::vector::VectorPainter;

use super::actions::InternalHitTarget;
use super::manager_ui::{
    BP_COMPACT, BP_MEDIUM, CARD_RADIUS, FILTER_MARGIN_Y, HEADER_TOP_Y, LIBRARY_MAX_W,
    NAV_COMPACT_H, NAV_ICON_SIZE, NAV_ICON_STROKE, NAV_MEDIUM_W, NAV_PAD_X, NAV_WIDE_W,
    PILL_RADIUS, ROW_H, ROW_PAD_X, SMALL_RADIUS, SWITCH_H, SWITCH_W, StyledLabel,
    draw_rail_brand_header, emit_text, emit_text_centered, paint_filter_bar,
};
use super::settings_specs::{
    SETTINGS_ROUTES, SettingControl, hit_for_select, hit_for_toggle, setting_wire_key_value,
    settings_section_spec,
};
use super::sync_settings::build_sync_panel;
use super::widgets::PageScene;

const NAV_ITEM_H: u32 = 34;
const SEG_H: u32 = 34;
const SEG_PAD_X: u32 = 14;
const SEG_RADIUS: f64 = 8.0;
const RANGE_TRACK_W: u32 = 156;

fn settings_route_icon(route_id: &str) -> UiIcon {
    match route_id {
        "general" => UiIcon::Settings,
        "appearance" => UiIcon::Palette,
        "tabs-settings" => UiIcon::Sidebar,
        "profile-settings" => UiIcon::Users,
        "engines" => UiIcon::Search,
        "privacy" => UiIcon::Shield,
        "permissions" => UiIcon::Lock,
        "storage-settings" => UiIcon::Cookie,
        "autofill-settings" => UiIcon::Key,
        "download-settings" => UiIcon::Download,
        "languages" => UiIcon::Languages,
        "access" => UiIcon::Accessibility,
        "performance-settings" => UiIcon::Gauge,
        "proxy" => UiIcon::Network,
        "extension-settings" => UiIcon::Puzzle,
        "providers" => UiIcon::Sparkles,
        "axp" => UiIcon::Bot,
        "sync" => UiIcon::RotateCcw,
        "developer" => UiIcon::Code,
        "transfer" => UiIcon::RotateCcw,
        _ => UiIcon::Settings,
    }
}

fn control_matches_filter(item: &SettingControl, needle: &str) -> bool {
    if needle.is_empty() {
        return true;
    }
    match item {
        SettingControl::Toggle { label, .. }
        | SettingControl::Range { label, .. }
        | SettingControl::DrillDown { label, .. } => label.to_ascii_lowercase().contains(needle),
        SettingControl::Select { label, options, .. } => {
            label.to_ascii_lowercase().contains(needle)
                || options
                    .iter()
                    .any(|opt| opt.to_ascii_lowercase().contains(needle))
        }
    }
}

fn layout_regions(rect: PixelRect) -> (PixelRect, PixelRect, bool) {
    if rect.width <= BP_COMPACT {
        let h = NAV_COMPACT_H.min(rect.height);
        let nav = PixelRect {
            x: rect.x,
            y: rect.y,
            width: rect.width,
            height: h,
        };
        let lib = PixelRect {
            x: rect.x,
            y: rect.y.saturating_add(h),
            width: rect.width,
            height: rect.height.saturating_sub(h),
        };
        return (nav, lib, true);
    }
    let nav_w = if rect.width <= BP_MEDIUM {
        NAV_MEDIUM_W
    } else {
        NAV_WIDE_W
    }
    .min(rect.width / 2);
    let nav = PixelRect {
        x: rect.x,
        y: rect.y,
        width: nav_w,
        height: rect.height,
    };
    let lib = PixelRect {
        x: rect.x.saturating_add(nav_w),
        y: rect.y,
        width: rect.width.saturating_sub(nav_w),
        height: rect.height,
    };
    (nav, lib, false)
}

#[allow(clippy::too_many_arguments)]
fn populate_nav(
    mut painter: Option<&mut VectorPainter>,
    scene: &mut PageScene,
    styled: &mut Vec<StyledLabel>,
    nav: PixelRect,
    horizontal: bool,
    active_id: &str,
    nav_scroll_y: f32,
    palette: &ShellPalette,
    accent: [u8; 4],
) {
    if let Some(p) = painter.as_deref_mut() {
        p.fill_rounded_rect(nav, 0.0, palette.panel);
        let div = if horizontal {
            PixelRect {
                x: nav.x,
                y: nav.y.saturating_add(nav.height).saturating_sub(1),
                width: nav.width,
                height: 1,
            }
        } else {
            PixelRect {
                x: nav.x.saturating_add(nav.width).saturating_sub(1),
                y: nav.y,
                width: 1,
                height: nav.height,
            }
        };
        p.fill_rounded_rect(div, 0.0, palette.divider);
    }
    if horizontal {
        populate_nav_horizontal(painter, scene, styled, nav, active_id, palette, accent);
        return;
    }
    let nav_list_top = draw_rail_brand_header(
        painter.as_deref_mut(),
        scene,
        styled,
        nav,
        "SETTINGS",
        palette,
        accent,
    );
    let max_y = nav.y.saturating_add(nav.height);
    let avail_h = max_y.saturating_sub(nav_list_top);
    let total_h = (SETTINGS_ROUTES.len() as u32).saturating_mul(NAV_ITEM_H);
    let max_scroll = total_h.saturating_sub(avail_h);
    let scroll_px = if nav_scroll_y.is_finite() && nav_scroll_y > 0.0 {
        (nav_scroll_y.round() as u32).min(max_scroll)
    } else {
        0
    };
    let item_w = nav.width.saturating_sub(NAV_PAD_X.saturating_mul(2));
    for (idx, &(id, title)) in SETTINGS_ROUTES.iter().enumerate() {
        let item_top = (idx as u32).saturating_mul(NAV_ITEM_H);
        if item_top < scroll_px {
            continue;
        }
        let cy = nav_list_top.saturating_add(item_top.saturating_sub(scroll_px));
        if cy.saturating_add(NAV_ITEM_H) > max_y {
            break;
        }
        let r = PixelRect {
            x: nav.x.saturating_add(NAV_PAD_X),
            y: cy.saturating_add(1),
            width: item_w,
            height: NAV_ITEM_H.saturating_sub(2),
        };
        let active = id == active_id;
        let color = if active { accent } else { palette.text };
        if let Some(p) = painter.as_deref_mut() {
            if active {
                p.fill_rounded_rect(r, SMALL_RADIUS, palette.tint);
            }
            let icon_cx = f64::from(r.x.saturating_add(19));
            let icon_cy = f64::from(r.y) + f64::from(r.height) * 0.5;
            draw_icon(
                p,
                settings_route_icon(id),
                icon_cx,
                icon_cy,
                NAV_ICON_SIZE,
                NAV_ICON_STROKE,
                color,
            );
        }
        let text_x = r.x.saturating_add(38);
        let text_w = item_w.saturating_sub(46);
        let text_y = vertical_center_text_y(r.y, r.height, 13.5, UiFont::Regular);
        emit_text(
            scene,
            styled,
            text_x,
            text_y,
            text_w,
            13.5,
            UiFont::Regular,
            color,
            title,
        );
        scene.hit(
            r,
            InternalHitTarget::NavigateUrl {
                url: format!("browsr://{id}"),
                title: title.to_owned(),
            },
        );
    }
}

fn populate_nav_horizontal(
    mut painter: Option<&mut VectorPainter>,
    scene: &mut PageScene,
    styled: &mut Vec<StyledLabel>,
    nav: PixelRect,
    active_id: &str,
    palette: &ShellPalette,
    accent: [u8; 4],
) {
    let mut cx = nav.x.saturating_add(8);
    let max_x = nav.x.saturating_add(nav.width);
    let y = vertical_center_text_y(nav.y, nav.height, 12.5, UiFont::Regular);
    for &(id, title) in SETTINGS_ROUTES {
        let tw = measure_text_styled(12.5, UiFont::Regular, title);
        let w = tw.saturating_add(20);
        if cx.saturating_add(w) > max_x {
            break;
        }
        let r = PixelRect {
            x: cx,
            y: nav.y.saturating_add(6),
            width: w,
            height: nav.height.saturating_sub(12),
        };
        let active = id == active_id;
        if active && let Some(p) = painter.as_deref_mut() {
            p.fill_rounded_rect(r, SMALL_RADIUS, palette.tint);
        }
        let color = if active { accent } else { palette.text };
        emit_text(
            scene,
            styled,
            cx.saturating_add(10),
            y,
            tw + 2,
            12.5,
            UiFont::Regular,
            color,
            title,
        );
        scene.hit(
            r,
            InternalHitTarget::NavigateUrl {
                url: format!("browsr://{id}"),
                title: title.to_owned(),
            },
        );
        cx = cx.saturating_add(w.saturating_add(4));
    }
}

#[allow(clippy::too_many_arguments)]
fn populate_toggle_control(
    painter: Option<&mut VectorPainter>,
    scene: &mut PageScene,
    styled: &mut Vec<StyledLabel>,
    row: PixelRect,
    key: &str,
    label: &str,
    checked: bool,
    palette: &ShellPalette,
    accent: [u8; 4],
) {
    let text_y = vertical_center_text_y(row.y, ROW_H, 14.0, UiFont::Regular);
    let right_edge = row.x.saturating_add(row.width).saturating_sub(ROW_PAD_X);
    let max_w = row.width.saturating_sub(SWITCH_W + ROW_PAD_X * 2 + 16);
    emit_text(
        scene,
        styled,
        row.x.saturating_add(ROW_PAD_X),
        text_y,
        max_w,
        14.0,
        UiFont::Regular,
        palette.text,
        label,
    );
    let sw = PixelRect {
        x: right_edge.saturating_sub(SWITCH_W),
        y: row.y.saturating_add(ROW_H.saturating_sub(SWITCH_H) / 2),
        width: SWITCH_W,
        height: SWITCH_H,
    };
    if let Some(p) = painter {
        let track_fill = if checked { accent } else { palette.divider };
        p.fill_rounded_rect(sw, PILL_RADIUS, track_fill);
        let knob_cx = if checked {
            f64::from(sw.x.saturating_add(sw.width).saturating_sub(10))
        } else {
            f64::from(sw.x.saturating_add(10))
        };
        let knob_cy = f64::from(sw.y) + f64::from(sw.height) * 0.5;
        let knob_color = if checked {
            palette.on_accent
        } else {
            palette.text
        };
        p.fill_circle(knob_cx, knob_cy, 7.5, knob_color);
    }
    scene.hit(sw, hit_for_toggle(key, checked));
}

#[allow(clippy::too_many_arguments)]
fn populate_select_control(
    mut painter: Option<&mut VectorPainter>,
    scene: &mut PageScene,
    styled: &mut Vec<StyledLabel>,
    row: PixelRect,
    key: &str,
    label: &str,
    options: &[&str],
    selected: usize,
    palette: &ShellPalette,
) {
    let text_y = vertical_center_text_y(row.y, ROW_H, 14.0, UiFont::Regular);
    let right_edge = row.x.saturating_add(row.width).saturating_sub(ROW_PAD_X);
    let mut segs: Vec<(usize, &str, u32)> = Vec::with_capacity(options.len());
    let mut total_w = 0u32;
    let max_group_w = row.width.saturating_sub(180);
    for (idx, option) in options.iter().enumerate() {
        let sw = measure_text_styled(13.0, UiFont::Medium, option)
            .saturating_add(SEG_PAD_X.saturating_mul(2));
        if total_w.saturating_add(sw) > max_group_w {
            break;
        }
        total_w = total_w.saturating_add(sw);
        segs.push((idx, *option, sw));
    }
    let group = PixelRect {
        x: right_edge.saturating_sub(total_w),
        y: row.y.saturating_add(ROW_H.saturating_sub(SEG_H) / 2),
        width: total_w,
        height: SEG_H,
    };
    if let Some(p) = painter.as_deref_mut()
        && !segs.is_empty()
    {
        p.fill_rounded_rect(group, SEG_RADIUS, palette.panel);
    }
    let count = segs.len();
    let mut cx = group.x;
    for (pos, (idx, option, sw)) in segs.into_iter().enumerate() {
        let seg = PixelRect {
            x: cx,
            y: group.y,
            width: sw,
            height: SEG_H,
        };
        let active = idx == selected;
        if let Some(p) = painter.as_deref_mut() {
            if active {
                let r_l = if pos == 0 { SEG_RADIUS } else { 0.0 };
                let r_r = if pos + 1 == count { SEG_RADIUS } else { 0.0 };
                p.fill_rounded_rect_radii(seg, (r_l, r_r, r_r, r_l), palette.raised);
            }
            if pos > 0 {
                let div = PixelRect {
                    x: seg.x,
                    y: group.y,
                    width: 1,
                    height: SEG_H,
                };
                p.fill_rounded_rect(div, 0.0, palette.divider);
            }
        }
        let color = if active {
            palette.text
        } else {
            palette.text_muted
        };
        let font = if active {
            UiFont::Medium
        } else {
            UiFont::Regular
        };
        emit_text_centered(scene, styled, seg, 13.0, font, color, option);
        scene.hit(seg, hit_for_select(key, option));
        cx = cx.saturating_add(sw);
    }
    if let Some(p) = painter
        && total_w > 0
    {
        p.stroke_rounded_rect(group, SEG_RADIUS, 1.0, palette.divider);
    }
    let label_w = group.x.saturating_sub(row.x.saturating_add(ROW_PAD_X + 12));
    emit_text(
        scene,
        styled,
        row.x.saturating_add(ROW_PAD_X),
        text_y,
        label_w,
        14.0,
        UiFont::Regular,
        palette.text,
        label,
    );
}

#[allow(clippy::too_many_arguments)]
fn populate_row(
    painter: Option<&mut VectorPainter>,
    scene: &mut PageScene,
    styled: &mut Vec<StyledLabel>,
    row: PixelRect,
    item: &SettingControl,
    palette: &ShellPalette,
    accent: [u8; 4],
) {
    let text_y = vertical_center_text_y(row.y, ROW_H, 14.0, UiFont::Regular);
    let right_edge = row.x.saturating_add(row.width).saturating_sub(ROW_PAD_X);
    match item {
        SettingControl::Toggle {
            key,
            label,
            checked,
        } => {
            populate_toggle_control(
                painter, scene, styled, row, key, label, *checked, palette, accent,
            );
        }
        SettingControl::Select {
            key,
            label,
            options,
            selected,
        } => {
            populate_select_control(
                painter, scene, styled, row, key, label, options, *selected, palette,
            );
        }
        SettingControl::Range {
            key,
            label,
            value_pct,
        } => {
            populate_range_control(
                painter, scene, styled, row, key, label, *value_pct, text_y, right_edge, palette,
                accent,
            );
        }
        SettingControl::DrillDown {
            label,
            target_route,
        } => {
            let max_w = row.width.saturating_sub(ROW_PAD_X * 2 + 24);
            emit_text(
                scene,
                styled,
                row.x.saturating_add(ROW_PAD_X),
                text_y,
                max_w,
                14.0,
                UiFont::Regular,
                palette.text,
                *label,
            );
            if let Some(p) = painter {
                let chev_x = f64::from(right_edge.saturating_sub(8));
                let chev_y = f64::from(row.y) + f64::from(row.height) * 0.5;
                draw_icon(
                    p,
                    UiIcon::ChevronRight,
                    chev_x,
                    chev_y,
                    16.0,
                    1.8,
                    palette.text_muted,
                );
            }
            let target = if *target_route == "network" || *target_route == "dev-settings" {
                InternalHitTarget::OpenDevTools
            } else if crate::dialog_specs::dialog_spec(target_route).is_some() {
                InternalHitTarget::OpenDialog((*target_route).to_owned())
            } else {
                InternalHitTarget::NavigateUrl {
                    url: format!("browsr://{target_route}"),
                    title: (*label).to_owned(),
                }
            };
            scene.hit(row, target);
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn populate_range_control(
    painter: Option<&mut VectorPainter>,
    scene: &mut PageScene,
    styled: &mut Vec<StyledLabel>,
    row: PixelRect,
    key: &str,
    label: &str,
    value_pct: u8,
    text_y: u32,
    right_edge: u32,
    palette: &ShellPalette,
    accent: [u8; 4],
) {
    let pct = value_pct.min(100);
    let bar_w = RANGE_TRACK_W.saturating_sub(44);
    let track_x = right_edge.saturating_sub(RANGE_TRACK_W);
    let track = PixelRect {
        x: track_x,
        y: row.y.saturating_add(ROW_H.saturating_sub(6) / 2),
        width: bar_w,
        height: 6,
    };
    if let Some(p) = painter {
        p.fill_rounded_rect(track, PILL_RADIUS, palette.divider);
        let fill_w = (bar_w.saturating_mul(u32::from(pct)) / 100).max(if pct > 0 { 6 } else { 0 });
        if fill_w > 0 {
            p.fill_rounded_rect(
                PixelRect {
                    width: fill_w,
                    ..track
                },
                PILL_RADIUS,
                accent,
            );
            let thumb_cx = f64::from(track.x.saturating_add(fill_w));
            let thumb_cy = f64::from(track.y) + 3.0;
            p.fill_circle(thumb_cx, thumb_cy, 6.5, palette.panel);
            p.stroke_circle(thumb_cx, thumb_cy, 6.5, 1.5, accent);
        }
    }
    let stops = [0u8, 25, 50, 75, 100];
    let seg_w = (bar_w / stops.len() as u32).max(1);
    let hit_y = row.y.saturating_add(ROW_H.saturating_sub(24) / 2);
    for (idx, stop) in stops.iter().enumerate() {
        let seg_x = track_x.saturating_add((idx as u32).saturating_mul(seg_w));
        let (wire_k, _) = setting_wire_key_value(key, "");
        scene.hit(
            PixelRect {
                x: seg_x,
                y: hit_y,
                width: seg_w,
                height: 24,
            },
            InternalHitTarget::UpdateSetting {
                key: wire_k,
                value: stop.to_string(),
            },
        );
    }
    let label_w = track_x.saturating_sub(row.x.saturating_add(ROW_PAD_X + 12));
    emit_text(
        scene,
        styled,
        row.x.saturating_add(ROW_PAD_X),
        text_y,
        label_w,
        14.0,
        UiFont::Regular,
        palette.text,
        label,
    );
    let pct_str = format!("{pct}%");
    let pct_y = vertical_center_text_y(row.y, ROW_H, 12.5, UiFont::MonoMedium);
    emit_text(
        scene,
        styled,
        track_x.saturating_add(bar_w.saturating_add(12)),
        pct_y,
        36,
        12.5,
        UiFont::MonoMedium,
        palette.text_muted,
        pct_str,
    );
}

/// Build the unified responsive [`PageScene`] and styled Orlo text ops for a settings route.
#[allow(clippy::too_many_arguments)]
#[must_use]
pub(super) fn build_settings_route_styled(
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
    let Some(spec) = settings_section_spec(route_id, state) else {
        return (scene, styled);
    };
    let (nav_rect, lib_area, horizontal_nav) = layout_regions(rect);
    if let Some(p) = painter.as_deref_mut() {
        p.fill_rounded_rect(lib_area, 0.0, palette.content_bg);
    }
    populate_nav(
        painter.as_deref_mut(),
        &mut scene,
        &mut styled,
        nav_rect,
        horizontal_nav,
        spec.id,
        state.internal_nav_scroll_y,
        palette,
        accent,
    );

    let col_w = lib_area.width.saturating_sub(64).min(LIBRARY_MAX_W);
    let col_x = lib_area
        .x
        .saturating_add(lib_area.width.saturating_sub(col_w) / 2);
    let content_top = lib_area.y.saturating_add(HEADER_TOP_Y);
    let content_bottom = lib_area.y.saturating_add(lib_area.height);

    if spec.id == "sync" {
        build_sync_panel(
            painter,
            &mut scene,
            &mut styled,
            state,
            col_x,
            content_top,
            col_w,
            content_bottom.saturating_sub(content_top),
            scroll_y,
            palette,
            accent,
        );
        return (scene, styled);
    }

    let trimmed = filter.trim();
    let col_box = PixelRect {
        x: col_x,
        y: content_top,
        width: col_w,
        height: content_bottom.saturating_sub(content_top),
    };
    let card_top = paint_settings_header_and_filter(
        painter.as_deref_mut(),
        &mut scene,
        &mut styled,
        col_box,
        spec.title,
        trimmed,
        state.internal_page_filter_focused,
        palette,
        accent,
    );

    let needle = trimmed.to_ascii_lowercase();
    let visible: Vec<&SettingControl> = spec
        .items
        .iter()
        .filter(|i| control_matches_filter(i, &needle))
        .collect();
    let avail_h = content_bottom.saturating_sub(16).saturating_sub(card_top);
    let total_h = (visible.len() as u32).saturating_mul(ROW_H);
    let clamped_scroll = scroll_y.min(total_h.saturating_sub(avail_h));
    let mut drawn_rows: Vec<(u32, &SettingControl)> = Vec::new();
    for (idx, item) in visible.into_iter().enumerate() {
        let item_top = (idx as u32).saturating_mul(ROW_H);
        if item_top < clamped_scroll {
            continue;
        }
        let draw_y = card_top.saturating_add(item_top.saturating_sub(clamped_scroll));
        if draw_y.saturating_add(ROW_H) > content_bottom.saturating_sub(16) {
            break;
        }
        drawn_rows.push((draw_y, item));
    }

    if !drawn_rows.is_empty() {
        paint_settings_rows(
            painter,
            &mut scene,
            &mut styled,
            col_box,
            drawn_rows,
            palette,
            accent,
        );
    }
    (scene, styled)
}

#[allow(clippy::too_many_arguments)]
fn paint_settings_header_and_filter(
    painter: Option<&mut VectorPainter>,
    scene: &mut PageScene,
    styled: &mut Vec<StyledLabel>,
    col_box: PixelRect,
    title: &str,
    trimmed_filter: &str,
    filter_focused: bool,
    palette: &ShellPalette,
    accent: [u8; 4],
) -> u32 {
    emit_text(
        scene,
        styled,
        col_box.x,
        col_box.y,
        col_box.width,
        30.0,
        UiFont::Bold,
        palette.text,
        title,
    );
    let filter_y = col_box.y.saturating_add(36 + FILTER_MARGIN_Y);
    paint_filter_bar(
        painter,
        scene,
        styled,
        col_box.x,
        filter_y,
        col_box.width,
        trimmed_filter,
        "Filter these settings",
        filter_focused,
        palette,
        accent,
    )
}

fn paint_settings_rows(
    mut painter: Option<&mut VectorPainter>,
    scene: &mut PageScene,
    styled: &mut Vec<StyledLabel>,
    col_box: PixelRect,
    drawn_rows: Vec<(u32, &SettingControl)>,
    palette: &ShellPalette,
    accent: [u8; 4],
) {
    let card = PixelRect {
        x: col_box.x,
        y: drawn_rows[0].0,
        width: col_box.width,
        height: (drawn_rows.len() as u32).saturating_mul(ROW_H),
    };
    if let Some(p) = painter.as_deref_mut() {
        p.fill_rounded_rect(card, CARD_RADIUS, palette.panel);
        p.stroke_rounded_rect(card, CARD_RADIUS, 1.0, palette.divider);
    }
    let last_idx = drawn_rows.len().saturating_sub(1);
    for (idx, (draw_y, item)) in drawn_rows.into_iter().enumerate() {
        let row = PixelRect {
            x: col_box.x,
            y: draw_y,
            width: col_box.width,
            height: ROW_H,
        };
        populate_row(
            painter.as_deref_mut(),
            scene,
            styled,
            row,
            item,
            palette,
            accent,
        );
        if idx < last_idx
            && let Some(p) = painter.as_deref_mut()
        {
            let div = PixelRect {
                x: col_box.x,
                y: draw_y.saturating_add(ROW_H).saturating_sub(1),
                width: col_box.width,
                height: 1,
            };
            p.fill_rounded_rect(div, 0.0, palette.divider);
        }
    }
}

#[cfg(test)]
mod tests {
    use axp_browser_proto::{LayoutPreference, ShieldMode, ThemePreference};

    use super::*;
    use crate::internal_pages::settings_specs::apply_settings_change;
    use crate::internal_pages::widgets::theme_palette;
    use crate::model::ThemeMode;

    #[allow(clippy::too_many_arguments)]
    fn build_settings_route_scene(
        route_id: &str,
        state: &ShellState,
        filter: &str,
        scroll_y: u32,
        rect: PixelRect,
        palette: &ShellPalette,
        painter: Option<&mut VectorPainter>,
        accent: [u8; 4],
    ) -> PageScene {
        build_settings_route_styled(
            route_id, state, filter, scroll_y, rect, palette, painter, accent,
        )
        .0
    }

    fn test_state() -> ShellState {
        ShellState::new("personal", Some("browsr://settings"))
    }

    #[test]
    fn all_settings_routes_resolve() {
        let state = test_state();
        assert_eq!(SETTINGS_ROUTES.len(), 20);
        for &(id, title) in SETTINGS_ROUTES {
            let spec = settings_section_spec(id, &state).expect("route must resolve");
            assert_eq!(spec.id, id);
            assert_eq!(spec.title, title);
            assert!(!spec.items.is_empty());
        }
        assert!(settings_section_spec("unknown-route", &state).is_none());
    }

    #[test]
    fn providers_defaults_disabled_and_no_cloud_fallback() {
        let state = test_state();
        let spec = settings_section_spec("providers", &state).expect("providers spec");
        assert!(matches!(
            spec.items.first(),
            Some(SettingControl::Select {
                key: "Provider mode",
                options,
                selected: 0,
                ..
            }) if options.first() == Some(&"Disabled")
        ));
        assert!(spec.items.iter().any(|item| matches!(
            item,
            SettingControl::Toggle {
                key: "Cloud fallback",
                checked: false,
                ..
            }
        )));
    }

    #[test]
    fn apply_settings_change_updates_live_state() {
        let mut state = test_state();

        assert!(apply_settings_change(&mut state, "Theme", "Dark"));
        assert_eq!(state.settings.theme, ThemePreference::Dark);

        assert!(apply_settings_change(
            &mut state,
            "Tab layout",
            "Horizontal"
        ));
        assert_eq!(state.settings.layout, LayoutPreference::TabsOnTop);

        assert!(apply_settings_change(&mut state, "Block ads", "false"));
        assert_eq!(state.settings.content_blocking.shield_mode, ShieldMode::Off);
        assert!(apply_settings_change(&mut state, "Block ads", "true"));
        assert_eq!(
            state.settings.content_blocking.shield_mode,
            ShieldMode::Standard
        );

        assert!(apply_settings_change(&mut state, "Page zoom", "125%"));
        assert_eq!(state.settings.default_zoom_percent, 125);

        assert!(!apply_settings_change(&mut state, "Reduce motion", "true"));
        assert!(!apply_settings_change(&mut state, "Nonexistent", "value"));
        assert!(!apply_settings_change(&mut state, "Theme", "Neon"));
    }

    #[test]
    fn filter_narrows_visible_rows_in_scene() {
        let state = test_state();
        let palette = theme_palette(ThemeMode::Light);
        let rect = PixelRect {
            x: 0,
            y: 0,
            width: 1200,
            height: 800,
        };
        let accent = [0x4e, 0xf7, 0xcf, 0xff];
        let full =
            build_settings_route_scene("privacy", &state, "", 0, rect, &palette, None, accent);
        let filtered = build_settings_route_scene(
            "privacy",
            &state,
            "block ads",
            0,
            rect,
            &palette,
            None,
            accent,
        );

        assert!(full.labels.iter().any(|l| l.text == "HTTPS only"));
        assert!(filtered.labels.iter().any(|l| l.text == "Block ads"));
        assert!(!filtered.labels.iter().any(|l| l.text == "HTTPS only"));
        assert!(filtered.labels.len() < full.labels.len());
    }

    #[test]
    fn all_settings_controls_register_real_hits_and_valid_drilldowns() {
        let state = test_state();
        let palette = theme_palette(ThemeMode::Light);
        let rect = PixelRect {
            x: 0,
            y: 0,
            width: 1280,
            height: 1600,
        };
        let accent = [0x4e, 0xf7, 0xcf, 0xff];

        for &(route_id, _) in SETTINGS_ROUTES {
            if route_id == "sync" {
                continue;
            }
            let spec = settings_section_spec(route_id, &state).expect("spec");
            let scene =
                build_settings_route_scene(route_id, &state, "", 0, rect, &palette, None, accent);
            // Every non-nav hit must either be a valid internal URL, a valid dialog, or a setting/devtools action.
            for hit in &scene.hits {
                match &hit.target {
                    InternalHitTarget::NavigateUrl { url, .. } => {
                        assert!(
                            crate::internal_pages::is_internal_url(url),
                            "broken drilldown URL `{url}` on settings route `{route_id}`"
                        );
                    }
                    InternalHitTarget::OpenDialog(id) => {
                        assert!(
                            crate::dialog_specs::dialog_spec(id).is_some(),
                            "unknown dialog `{id}` on settings route `{route_id}`"
                        );
                    }
                    _ => {}
                }
            }
            assert!(
                scene.hits.len() > SETTINGS_ROUTES.len() + spec.items.len() - 1,
                "route `{route_id}` missing hit targets for controls"
            );
        }

        // Verify "When closing the last tab" in tabs-settings registers real UpdateSetting hits.
        let tabs_scene = build_settings_route_scene(
            "tabs-settings",
            &state,
            "",
            0,
            rect,
            &palette,
            None,
            accent,
        );
        assert!(tabs_scene.hits.iter().any(|h| matches!(
            &h.target,
            InternalHitTarget::UpdateSetting { key, value }
                if key == "last_tab_close_behavior" && value == "close_window"
        )));
    }

    #[test]
    fn settings_nav_scroll_exposes_bottom_categories_and_reflects_extra_settings() {
        let mut state = test_state();
        state.extra_settings.open_on_startup = "home_page".to_owned();
        state.extra_settings.confirm_before_closing = false;
        state.extra_settings.toolbar_density = "comfortable".to_owned();
        state.extra_settings.bookmarks_bar = true;
        state.extra_settings.show_tab_previews = false;
        state.extra_settings.restore_pinned_tabs = false;

        let general = settings_section_spec("general", &state).expect("general");
        assert!(general.items.iter().any(|c| matches!(
            c,
            SettingControl::Select {
                label: "Open on startup",
                selected: 2,
                ..
            }
        )));
        assert!(general.items.iter().any(|c| matches!(
            c,
            SettingControl::Toggle {
                label: "Confirm before closing",
                checked: false,
                ..
            }
        )));
        let appearance = settings_section_spec("appearance", &state).expect("appearance");
        assert!(appearance.items.iter().any(|c| matches!(
            c,
            SettingControl::Select {
                label: "Toolbar density",
                selected: 2,
                ..
            }
        )));
        assert!(appearance.items.iter().any(|c| matches!(
            c,
            SettingControl::Toggle {
                label: "Show bookmarks bar",
                checked: true,
                ..
            }
        )));
        let tabs = settings_section_spec("tabs-settings", &state).expect("tabs");
        assert!(tabs.items.iter().any(|c| matches!(
            c,
            SettingControl::Toggle {
                label: "Show tab previews",
                checked: false,
                ..
            }
        )));
        assert!(tabs.items.iter().any(|c| matches!(
            c,
            SettingControl::Toggle {
                label: "Restore pinned tabs",
                checked: false,
                ..
            }
        )));

        // On a 720p viewport, scrolling the sidebar exposes bottom categories (`transfer`).
        state.internal_nav_scroll_y = 240.0;
        let palette = theme_palette(ThemeMode::Light);
        let accent = [0x4e, 0xf7, 0xcf, 0xff];
        let short_rect = PixelRect {
            x: 0,
            y: 0,
            width: 1280,
            height: 720,
        };
        let scrolled = build_settings_route_scene(
            "general", &state, "", 0, short_rect, &palette, None, accent,
        );
        assert!(scrolled.hits.iter().any(|h| matches!(
            &h.target,
            InternalHitTarget::NavigateUrl { url, .. } if url == "browsr://transfer"
        )));
    }
}
