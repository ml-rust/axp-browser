//! Unified 19-section Settings responsive scene builder.

use axp_browser_proto::SettingsCategory;

use crate::chrome::PixelRect;
use crate::chrome_font_vector::{ChromeFont, measure_text_styled};
use crate::chrome_icons::{ChromeIcon, draw_browsr_logo, draw_icon};
use crate::chrome_paint::ChromePalette;
use crate::chrome_vector::VectorPainter;
use crate::model::ShellState;

use super::actions::InternalHitTarget;
use super::settings_specs::{
    SETTINGS_ROUTES, SettingControl, parse_accent, parse_engine, parse_layout, parse_theme,
    settings_section_spec,
};
use super::widgets::PageScene;

const NAV_WIDE_W: u32 = 230;
const NAV_MEDIUM_W: u32 = 188;
const NAV_COMPACT_H: u32 = 44;
const BP_MEDIUM: u32 = 1050;
const BP_COMPACT: u32 = 840;
const LIBRARY_MAX_W: u32 = 850;
const NAV_ITEM_H: u32 = 34;
const NAV_PAD_X: u32 = 10;
const HEADER_TOP_Y: u32 = 32;
const FILTER_H: u32 = 38;
const FILTER_MARGIN_Y: u32 = 20;
const ROW_H: u32 = 60;
const ROW_PAD_X: u32 = 22;
const CARD_RADIUS: f64 = 15.0;
const FILTER_RADIUS: f64 = 10.0;
const SMALL_RADIUS: f64 = 8.0;
const PILL_RADIUS: f64 = 999.0;
const SWITCH_W: u32 = 36;
const SWITCH_H: u32 = 21;
const PILL_H: u32 = 26;
const PILL_PAD_X: u32 = 11;
const PILL_GAP: u32 = 2;
const RANGE_TRACK_W: u32 = 156;
const NAV_ICON_SIZE: f64 = 16.0;
const NAV_ICON_STROKE: f64 = 1.75;
const BRAND_LOGO_SIZE: f64 = 28.0;

/// Positioned vector text draw op using embedded variable Orlo fonts.
pub(super) struct StyledLabel {
    pub(super) x: u32,
    pub(super) y: u32,
    pub(super) max_w: u32,
    pub(super) font_px: f32,
    pub(super) font: ChromeFont,
    pub(super) color: [u8; 4],
    pub(super) text: String,
}

#[allow(clippy::too_many_arguments)]
pub(super) fn push_styled(
    styled: &mut Vec<StyledLabel>,
    x: u32,
    y: u32,
    max_w: u32,
    font_px: f32,
    font: ChromeFont,
    color: [u8; 4],
    text: impl Into<String>,
) {
    if max_w > 0 {
        styled.push(StyledLabel {
            x,
            y,
            max_w,
            font_px,
            font,
            color,
            text: text.into(),
        });
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn emit_text(
    scene: &mut PageScene,
    styled: &mut Vec<StyledLabel>,
    x: u32,
    y: u32,
    max_w: u32,
    font_px: f32,
    font: ChromeFont,
    color: [u8; 4],
    text: impl Into<String>,
) {
    let s = text.into();
    let scale = if font_px >= 22.0 { 2 } else { 1 };
    push_styled(styled, x, y, max_w, font_px, font, color, s.clone());
    scene.text(x, y, max_w, scale, color, s);
}

pub(super) fn emit_text_centered(
    scene: &mut PageScene,
    styled: &mut Vec<StyledLabel>,
    rect: PixelRect,
    font_px: f32,
    font: ChromeFont,
    color: [u8; 4],
    text: impl Into<String>,
) {
    let s = text.into();
    let tw = measure_text_styled(font_px, font, &s);
    let x = rect.x.saturating_add(rect.width.saturating_sub(tw) / 2);
    let text_h = (font_px * 1.15).round() as u32;
    let y = rect
        .y
        .saturating_add(rect.height.saturating_sub(text_h) / 2);
    let max_w = rect.x.saturating_add(rect.width).saturating_sub(x);
    push_styled(styled, x, y, max_w, font_px, font, color, s.clone());
    scene.text_centered(rect, 1, color, s);
}

fn settings_route_icon(route_id: &str) -> ChromeIcon {
    match route_id {
        "general" => ChromeIcon::Settings,
        "appearance" => ChromeIcon::Palette,
        "tabs-settings" => ChromeIcon::Sidebar,
        "profile-settings" => ChromeIcon::Users,
        "engines" => ChromeIcon::Search,
        "privacy" => ChromeIcon::Shield,
        "permissions" => ChromeIcon::Lock,
        "storage-settings" => ChromeIcon::Cookie,
        "autofill-settings" => ChromeIcon::Key,
        "download-settings" => ChromeIcon::Download,
        "languages" => ChromeIcon::Languages,
        "access" => ChromeIcon::Accessibility,
        "performance-settings" => ChromeIcon::Gauge,
        "proxy" => ChromeIcon::Network,
        "extension-settings" => ChromeIcon::Puzzle,
        "providers" => ChromeIcon::Sparkles,
        "axp" => ChromeIcon::Bot,
        "developer" => ChromeIcon::Code,
        "transfer" => ChromeIcon::RotateCcw,
        _ => ChromeIcon::Settings,
    }
}

fn category_for_route(route_id: &str) -> SettingsCategory {
    match route_id {
        "appearance" | "tabs-settings" | "access" => SettingsCategory::Appearance,
        "engines" => SettingsCategory::Search,
        "privacy" | "permissions" | "storage-settings" => SettingsCategory::ContentBlocking,
        "profile-settings" | "transfer" => SettingsCategory::Profiles,
        "download-settings" => SettingsCategory::Downloads,
        "axp" | "providers" => SettingsCategory::AgentAxp,
        _ => SettingsCategory::PrivacySecurity,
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
pub(super) fn draw_rail_brand_header(
    painter: Option<&mut VectorPainter>,
    scene: &mut PageScene,
    styled: &mut Vec<StyledLabel>,
    nav: PixelRect,
    eyebrow: &str,
    palette: &ChromePalette,
    accent: [u8; 4],
) -> u32 {
    let top = nav.y.saturating_add(18);
    let pad_x = nav.x.saturating_add(NAV_PAD_X + 6);
    if let Some(p) = painter {
        let logo_cx = f64::from(pad_x) + BRAND_LOGO_SIZE * 0.5;
        let logo_cy = f64::from(top) + BRAND_LOGO_SIZE * 0.5;
        draw_browsr_logo(p, logo_cx, logo_cy, BRAND_LOGO_SIZE);
    }
    let word_x = pad_x.saturating_add(BRAND_LOGO_SIZE as u32 + 7);
    let word_w = nav
        .x
        .saturating_add(nav.width)
        .saturating_sub(word_x.saturating_add(8));
    let word_y = top.saturating_add(1);
    emit_text(
        scene,
        styled,
        word_x,
        word_y,
        word_w,
        24.0,
        ChromeFont::Bold,
        accent,
        "browsr",
    );
    let eyebrow_y = top.saturating_add(BRAND_LOGO_SIZE as u32 + 12);
    push_styled(
        styled,
        pad_x.saturating_add(2),
        eyebrow_y,
        nav.width.saturating_sub(32),
        10.5,
        ChromeFont::SemiBold,
        palette.text_muted,
        eyebrow,
    );
    eyebrow_y.saturating_add(20)
}

#[allow(clippy::too_many_arguments)]
fn populate_nav(
    mut painter: Option<&mut VectorPainter>,
    scene: &mut PageScene,
    styled: &mut Vec<StyledLabel>,
    nav: PixelRect,
    horizontal: bool,
    active_id: &str,
    palette: &ChromePalette,
    accent: [u8; 4],
) {
    if let Some(p) = painter.as_deref_mut() {
        p.fill_rounded_rect(nav, 0.0, palette.omnibox_bg);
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
    let mut cy = draw_rail_brand_header(
        painter.as_deref_mut(),
        scene,
        styled,
        nav,
        "SETTINGS",
        palette,
        accent,
    );
    let max_y = nav.y.saturating_add(nav.height);
    let item_w = nav.width.saturating_sub(NAV_PAD_X.saturating_mul(2));
    for &(id, title) in SETTINGS_ROUTES {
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
        let color = if active { accent } else { palette.text_muted };
        if let Some(p) = painter.as_deref_mut() {
            if active {
                p.fill_rounded_rect(r, SMALL_RADIUS, palette.tint);
            }
            let icon_cx = f64::from(r.x.saturating_add(18));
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
        let text_x = r.x.saturating_add(36);
        let text_w = item_w.saturating_sub(44);
        let font = if active {
            ChromeFont::SemiBold
        } else {
            ChromeFont::Medium
        };
        let text_y = r.y.saturating_add(r.height.saturating_sub(15) / 2);
        emit_text(
            scene, styled, text_x, text_y, text_w, 13.0, font, color, title,
        );
        scene.hit(
            r,
            InternalHitTarget::SelectSettingsCategory(category_for_route(id)),
        );
        cy = cy.saturating_add(NAV_ITEM_H);
    }
}

fn populate_nav_horizontal(
    mut painter: Option<&mut VectorPainter>,
    scene: &mut PageScene,
    styled: &mut Vec<StyledLabel>,
    nav: PixelRect,
    active_id: &str,
    palette: &ChromePalette,
    accent: [u8; 4],
) {
    let mut cx = nav.x.saturating_add(8);
    let max_x = nav.x.saturating_add(nav.width);
    let y = nav.y.saturating_add(nav.height.saturating_sub(15) / 2);
    for &(id, title) in SETTINGS_ROUTES {
        let tw = measure_text_styled(12.5, ChromeFont::Medium, title);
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
        let color = if active { accent } else { palette.text_muted };
        let font = if active {
            ChromeFont::SemiBold
        } else {
            ChromeFont::Medium
        };
        emit_text(
            scene,
            styled,
            cx.saturating_add(10),
            y,
            tw + 2,
            12.5,
            font,
            color,
            title,
        );
        scene.hit(
            r,
            InternalHitTarget::SelectSettingsCategory(category_for_route(id)),
        );
        cx = cx.saturating_add(w.saturating_add(4));
    }
}

fn hit_for_select(key: &str, option: &str) -> Option<InternalHitTarget> {
    match key {
        "Theme" => parse_theme(option).map(InternalHitTarget::SelectTheme),
        "Tab layout" => parse_layout(option).map(InternalHitTarget::SelectLayout),
        "Accent" => parse_accent(option).map(InternalHitTarget::SelectAccent),
        "Default engine" => parse_engine(option).map(InternalHitTarget::SelectSearchEngine),
        _ => None,
    }
}

fn hit_for_toggle(key: &str) -> Option<InternalHitTarget> {
    match key {
        "Block ads" => Some(InternalHitTarget::ToggleShield),
        "Online suggestions" => Some(InternalHitTarget::ToggleSearchSuggestions),
        "Ask where to save" => Some(InternalHitTarget::ToggleAskDownloadLocation),
        _ => None,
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
    palette: &ChromePalette,
    accent: [u8; 4],
) {
    let text_y = row.y.saturating_add(ROW_H.saturating_sub(16) / 2);
    let right_edge = row.x.saturating_add(row.width).saturating_sub(ROW_PAD_X);
    let max_w = row.width.saturating_sub(SWITCH_W + ROW_PAD_X * 2 + 16);
    emit_text(
        scene,
        styled,
        row.x.saturating_add(ROW_PAD_X),
        text_y,
        max_w,
        14.0,
        ChromeFont::Medium,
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
            palette.omnibox_bg
        };
        p.fill_circle(knob_cx, knob_cy, 7.5, knob_color);
    }
    if let Some(target) = hit_for_toggle(key) {
        scene.hit(sw, target);
    }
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
    palette: &ChromePalette,
) {
    let text_y = row.y.saturating_add(ROW_H.saturating_sub(16) / 2);
    let right_edge = row.x.saturating_add(row.width).saturating_sub(ROW_PAD_X);
    let mut pills: Vec<(usize, &str, u32)> = Vec::with_capacity(options.len());
    let mut total_w = 0u32;
    for (idx, option) in options.iter().enumerate() {
        let pw = measure_text_styled(12.5, ChromeFont::Medium, option)
            .saturating_add(PILL_PAD_X.saturating_mul(2));
        if total_w.saturating_add(pw) > row.width.saturating_sub(180) {
            break;
        }
        total_w = total_w.saturating_add(pw).saturating_add(PILL_GAP);
        pills.push((idx, *option, pw));
    }
    let track_pad = 3u32;
    let seg_w = total_w
        .saturating_sub(PILL_GAP)
        .saturating_add(track_pad * 2);
    let track = PixelRect {
        x: right_edge.saturating_sub(seg_w),
        y: row
            .y
            .saturating_add(ROW_H.saturating_sub(PILL_H + track_pad * 2) / 2),
        width: seg_w,
        height: PILL_H + track_pad * 2,
    };
    if let Some(p) = painter.as_deref_mut()
        && !pills.is_empty()
    {
        p.fill_rounded_rect(track, 9.0, palette.raised);
        p.stroke_rounded_rect(track, 9.0, 1.0, palette.divider);
    }
    let mut cx = track.x.saturating_add(track_pad);
    for (idx, option, pw) in pills {
        let pill = PixelRect {
            x: cx,
            y: track.y.saturating_add(track_pad),
            width: pw,
            height: PILL_H,
        };
        let active = idx == selected;
        if active && let Some(p) = painter.as_deref_mut() {
            p.draw_soft_shadow(pill, 6.0, 0.25);
            p.fill_rounded_rect(pill, 6.0, palette.omnibox_bg);
            p.stroke_rounded_rect(pill, 6.0, 1.0, palette.divider);
        }
        let color = if active {
            palette.text
        } else {
            palette.text_muted
        };
        let font = if active {
            ChromeFont::SemiBold
        } else {
            ChromeFont::Medium
        };
        emit_text_centered(scene, styled, pill, 12.5, font, color, option);
        if let Some(target) = hit_for_select(key, option) {
            scene.hit(pill, target);
        }
        cx = cx.saturating_add(pw.saturating_add(PILL_GAP));
    }
    let label_w = track.x.saturating_sub(row.x.saturating_add(ROW_PAD_X + 12));
    emit_text(
        scene,
        styled,
        row.x.saturating_add(ROW_PAD_X),
        text_y,
        label_w,
        14.0,
        ChromeFont::Medium,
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
    palette: &ChromePalette,
    accent: [u8; 4],
) {
    let text_y = row.y.saturating_add(ROW_H.saturating_sub(16) / 2);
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
            label, value_pct, ..
        } => {
            populate_range_control(
                painter, scene, styled, row, label, *value_pct, text_y, right_edge, palette, accent,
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
                ChromeFont::Medium,
                palette.text,
                *label,
            );
            if let Some(p) = painter {
                let chev_x = f64::from(right_edge.saturating_sub(8));
                let chev_y = f64::from(row.y) + f64::from(row.height) * 0.5;
                draw_icon(
                    p,
                    ChromeIcon::ChevronRight,
                    chev_x,
                    chev_y,
                    16.0,
                    1.8,
                    palette.text_muted,
                );
            }
            scene.hit(
                row,
                InternalHitTarget::SelectSettingsCategory(category_for_route(target_route)),
            );
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn populate_range_control(
    painter: Option<&mut VectorPainter>,
    scene: &mut PageScene,
    styled: &mut Vec<StyledLabel>,
    row: PixelRect,
    label: &str,
    value_pct: u8,
    text_y: u32,
    right_edge: u32,
    palette: &ChromePalette,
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
            p.fill_circle(thumb_cx, thumb_cy, 6.5, palette.omnibox_bg);
            p.stroke_circle(thumb_cx, thumb_cy, 6.5, 1.5, accent);
        }
    }
    let label_w = track_x.saturating_sub(row.x.saturating_add(ROW_PAD_X + 12));
    emit_text(
        scene,
        styled,
        row.x.saturating_add(ROW_PAD_X),
        text_y,
        label_w,
        14.0,
        ChromeFont::Medium,
        palette.text,
        label,
    );
    let pct_str = format!("{pct}%");
    emit_text(
        scene,
        styled,
        track_x.saturating_add(bar_w.saturating_add(12)),
        text_y,
        36,
        12.5,
        ChromeFont::MonoMedium,
        palette.text_muted,
        pct_str,
    );
}

/// Build the unified responsive [`PageScene`] for any of the 19 settings routes.
#[cfg(test)]
#[allow(clippy::too_many_arguments)]
#[must_use]
pub(super) fn build_settings_route_scene(
    route_id: &str,
    state: &ShellState,
    filter: &str,
    scroll_y: u32,
    rect: PixelRect,
    palette: &ChromePalette,
    painter: Option<&mut VectorPainter>,
    accent: [u8; 4],
) -> PageScene {
    build_settings_route_styled(
        route_id, state, filter, scroll_y, rect, palette, painter, accent,
    )
    .0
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
    palette: &ChromePalette,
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
        palette,
        accent,
    );

    let col_w = lib_area.width.saturating_sub(64).min(LIBRARY_MAX_W);
    let col_x = lib_area
        .x
        .saturating_add(lib_area.width.saturating_sub(col_w) / 2);
    let content_top = lib_area.y.saturating_add(HEADER_TOP_Y);
    let content_bottom = lib_area.y.saturating_add(lib_area.height);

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
        palette,
    );

    let needle = trimmed.to_ascii_lowercase();
    let visible: Vec<&SettingControl> = spec
        .items
        .iter()
        .filter(|i| control_matches_filter(i, &needle))
        .collect();
    let mut skipped = 0u32;
    let mut drawn_rows: Vec<(u32, &SettingControl)> = Vec::new();
    let mut cursor_y = card_top;
    for item in visible {
        if skipped.saturating_add(ROW_H) <= scroll_y {
            skipped = skipped.saturating_add(ROW_H);
            continue;
        }
        let draw_y = cursor_y.saturating_sub(scroll_y.saturating_sub(skipped));
        if draw_y.saturating_add(ROW_H) > content_bottom.saturating_sub(16) {
            break;
        }
        drawn_rows.push((draw_y, item));
        cursor_y = cursor_y.saturating_add(ROW_H);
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

fn paint_settings_header_and_filter(
    painter: Option<&mut VectorPainter>,
    scene: &mut PageScene,
    styled: &mut Vec<StyledLabel>,
    col_box: PixelRect,
    title: &str,
    trimmed_filter: &str,
    palette: &ChromePalette,
) -> u32 {
    emit_text(
        scene,
        styled,
        col_box.x,
        col_box.y,
        col_box.width,
        28.0,
        ChromeFont::Bold,
        palette.text,
        title,
    );
    let filter_y = col_box.y.saturating_add(34 + FILTER_MARGIN_Y);
    let filter_box = PixelRect {
        x: col_box.x,
        y: filter_y,
        width: col_box.width,
        height: FILTER_H,
    };
    if let Some(p) = painter {
        p.fill_rounded_rect(filter_box, FILTER_RADIUS, palette.bg);
        p.stroke_rounded_rect(filter_box, FILTER_RADIUS, 1.0, palette.divider);
        draw_icon(
            p,
            ChromeIcon::Search,
            f64::from(col_box.x.saturating_add(19)),
            f64::from(filter_y) + f64::from(FILTER_H) * 0.5,
            16.0,
            1.75,
            palette.text_muted,
        );
    }
    let (filter_display, filter_color) = if trimmed_filter.is_empty() {
        ("Filter these settings", palette.text_muted)
    } else {
        (trimmed_filter, palette.text)
    };
    let filter_text_x = col_box.x.saturating_add(38);
    let filter_text_y = filter_y.saturating_add(FILTER_H.saturating_sub(15) / 2);
    emit_text(
        scene,
        styled,
        filter_text_x,
        filter_text_y,
        col_box.width.saturating_sub(50),
        13.5,
        ChromeFont::Regular,
        filter_color,
        filter_display,
    );
    filter_y.saturating_add(FILTER_H + FILTER_MARGIN_Y)
}

fn paint_settings_rows(
    mut painter: Option<&mut VectorPainter>,
    scene: &mut PageScene,
    styled: &mut Vec<StyledLabel>,
    col_box: PixelRect,
    drawn_rows: Vec<(u32, &SettingControl)>,
    palette: &ChromePalette,
    accent: [u8; 4],
) {
    let card = PixelRect {
        x: col_box.x,
        y: drawn_rows[0].0,
        width: col_box.width,
        height: (drawn_rows.len() as u32).saturating_mul(ROW_H),
    };
    if let Some(p) = painter.as_deref_mut() {
        p.fill_rounded_rect(card, CARD_RADIUS, palette.omnibox_bg);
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
                x: col_box.x.saturating_add(ROW_PAD_X),
                y: draw_y.saturating_add(ROW_H).saturating_sub(1),
                width: col_box.width.saturating_sub(ROW_PAD_X * 2),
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
    use crate::internal_pages::widgets::dummy_palette;

    fn test_state() -> ShellState {
        ShellState::new("personal", Some("browsr://settings"))
    }

    #[test]
    fn all_19_settings_routes_resolve() {
        let state = test_state();
        assert_eq!(SETTINGS_ROUTES.len(), 19);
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
        let palette = dummy_palette();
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
}
