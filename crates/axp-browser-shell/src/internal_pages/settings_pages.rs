//! Unified 19-section Settings responsive scene builder.

use axp_browser_proto::SettingsCategory;

use crate::chrome::PixelRect;
use crate::chrome_font::GLYPH_H;
use crate::chrome_font_vector::measure_text_width;
use crate::chrome_paint::ChromePalette;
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
const FILTER_H: u32 = 38;
const FILTER_MARGIN_Y: u32 = 20;
const ROW_H: u32 = 60;
const SWITCH_W: u32 = 36;
const SWITCH_H: u32 = 21;
const PILL_H: u32 = 28;
const PILL_PAD_X: u32 = 10;
const PILL_GAP: u32 = 6;
const RANGE_TRACK_W: u32 = 140;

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

fn populate_nav(
    scene: &mut PageScene,
    nav: PixelRect,
    horizontal: bool,
    active_id: &str,
    palette: &ChromePalette,
) {
    if horizontal {
        let mut cx = nav.x.saturating_add(8);
        let max_x = nav.x.saturating_add(nav.width);
        let y = nav.y.saturating_add(nav.height.saturating_sub(GLYPH_H) / 2);
        for &(id, title) in SETTINGS_ROUTES {
            let tw = measure_text_width(title, 1.0).ceil() as u32;
            let w = tw.saturating_add(16);
            if cx.saturating_add(w) > max_x {
                break;
            }
            let r = PixelRect {
                x: cx,
                y: nav.y.saturating_add(5),
                width: w,
                height: nav.height.saturating_sub(10),
            };
            let color = if id == active_id {
                palette.text
            } else {
                palette.text_muted
            };
            scene.text(
                cx.saturating_add(8),
                y,
                tw.saturating_add(2),
                1,
                color,
                title,
            );
            scene.hit(
                r,
                InternalHitTarget::SelectSettingsCategory(category_for_route(id)),
            );
            cx = cx.saturating_add(w.saturating_add(4));
        }
        return;
    }
    let mut cy = nav.y.saturating_add(18);
    let max_y = nav.y.saturating_add(nav.height);
    let item_w = nav.width.saturating_sub(NAV_PAD_X.saturating_mul(2));
    for &(id, title) in SETTINGS_ROUTES {
        if cy.saturating_add(NAV_ITEM_H) > max_y {
            break;
        }
        let r = PixelRect {
            x: nav.x.saturating_add(NAV_PAD_X),
            y: cy,
            width: item_w,
            height: NAV_ITEM_H,
        };
        let color = if id == active_id {
            palette.text
        } else {
            palette.text_muted
        };
        scene.text(
            r.x.saturating_add(10),
            cy.saturating_add(NAV_ITEM_H.saturating_sub(GLYPH_H) / 2),
            item_w.saturating_sub(20),
            1,
            color,
            title,
        );
        scene.hit(
            r,
            InternalHitTarget::SelectSettingsCategory(category_for_route(id)),
        );
        cy = cy.saturating_add(NAV_ITEM_H);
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

fn populate_toggle_control(
    scene: &mut PageScene,
    row: PixelRect,
    key: &str,
    label: &str,
    checked: bool,
    palette: &ChromePalette,
) {
    let text_y = row.y.saturating_add(ROW_H.saturating_sub(GLYPH_H) / 2);
    let right_edge = row.x.saturating_add(row.width).saturating_sub(18);
    scene.text(
        row.x.saturating_add(18),
        text_y,
        row.width.saturating_sub(SWITCH_W + 48),
        1,
        palette.text,
        label,
    );
    let sw = PixelRect {
        x: right_edge.saturating_sub(SWITCH_W),
        y: row.y.saturating_add(ROW_H.saturating_sub(SWITCH_H) / 2),
        width: SWITCH_W,
        height: SWITCH_H,
    };
    scene.text_centered(
        sw,
        1,
        if checked {
            palette.text
        } else {
            palette.text_muted
        },
        if checked { "On" } else { "Off" },
    );
    if let Some(target) = hit_for_toggle(key) {
        scene.hit(sw, target);
    }
}

fn populate_select_control(
    scene: &mut PageScene,
    row: PixelRect,
    key: &str,
    label: &str,
    options: &[&str],
    selected: usize,
    palette: &ChromePalette,
) {
    let text_y = row.y.saturating_add(ROW_H.saturating_sub(GLYPH_H) / 2);
    let mut cursor_x = row.x.saturating_add(row.width).saturating_sub(18);
    for (idx, option) in options.iter().enumerate().rev() {
        let pill_w = (measure_text_width(option, 1.0).ceil() as u32)
            .saturating_add(PILL_PAD_X.saturating_mul(2));
        if cursor_x < row.x.saturating_add(pill_w + 140) {
            break;
        }
        cursor_x = cursor_x.saturating_sub(pill_w);
        let pill = PixelRect {
            x: cursor_x,
            y: row.y.saturating_add(ROW_H.saturating_sub(PILL_H) / 2),
            width: pill_w,
            height: PILL_H,
        };
        scene.text_centered(
            pill,
            1,
            if idx == selected {
                palette.text
            } else {
                palette.text_muted
            },
            *option,
        );
        if let Some(target) = hit_for_select(key, option) {
            scene.hit(pill, target);
        }
        cursor_x = cursor_x.saturating_sub(PILL_GAP);
    }
    scene.text(
        row.x.saturating_add(18),
        text_y,
        cursor_x.saturating_sub(row.x.saturating_add(24)),
        1,
        palette.text,
        label,
    );
}

fn populate_row(
    scene: &mut PageScene,
    row: PixelRect,
    item: &SettingControl,
    palette: &ChromePalette,
) {
    let text_y = row.y.saturating_add(ROW_H.saturating_sub(GLYPH_H) / 2);
    let right_edge = row.x.saturating_add(row.width).saturating_sub(18);
    match item {
        SettingControl::Toggle {
            key,
            label,
            checked,
        } => {
            populate_toggle_control(scene, row, key, label, *checked, palette);
        }
        SettingControl::Select {
            key,
            label,
            options,
            selected,
        } => {
            populate_select_control(scene, row, key, label, options, *selected, palette);
        }
        SettingControl::Range {
            label, value_pct, ..
        } => {
            let track_x = right_edge.saturating_sub(RANGE_TRACK_W);
            scene.text(
                row.x.saturating_add(18),
                text_y,
                track_x.saturating_sub(row.x.saturating_add(28)),
                1,
                palette.text,
                *label,
            );
            scene.text(
                track_x,
                text_y,
                RANGE_TRACK_W,
                1,
                palette.text_muted,
                format!("{}%", (*value_pct).min(100)),
            );
        }
        SettingControl::DrillDown {
            label,
            target_route,
        } => {
            scene.text(
                row.x.saturating_add(18),
                text_y,
                row.width.saturating_sub(54),
                1,
                palette.text,
                *label,
            );
            scene.text(
                right_edge.saturating_sub(14),
                text_y,
                14,
                1,
                palette.text_muted,
                ">",
            );
            scene.hit(
                row,
                InternalHitTarget::SelectSettingsCategory(category_for_route(target_route)),
            );
        }
    }
}

/// Build the unified responsive [`PageScene`] for any of the 19 settings routes.
///
/// Uses a `230px` left navigation rail (`188px` at `<= 1050px`, horizontal strip at `<= 840px`),
/// a centered `850px` library column, a live filter search box, and `60px` control rows.
#[must_use]
pub(super) fn build_settings_route_scene(
    route_id: &str,
    state: &ShellState,
    filter: &str,
    scroll_y: u32,
    rect: PixelRect,
    palette: &ChromePalette,
) -> PageScene {
    let mut scene = PageScene::new();
    let Some(spec) = settings_section_spec(route_id, state) else {
        return scene;
    };
    let (nav_rect, lib_area, horizontal_nav) = layout_regions(rect);
    populate_nav(&mut scene, nav_rect, horizontal_nav, spec.id, palette);

    let pad: u32 = if rect.width <= BP_MEDIUM { 20 } else { 36 };
    let col_w = lib_area
        .width
        .saturating_sub(pad.saturating_mul(2))
        .min(LIBRARY_MAX_W);
    let col_x = lib_area
        .x
        .saturating_add(lib_area.width.saturating_sub(col_w) / 2);
    let content_top = lib_area.y.saturating_add(pad);
    let content_bottom = lib_area.y.saturating_add(lib_area.height);

    scene.text(col_x, content_top, col_w, 2, palette.text, spec.title);
    let filter_y = content_top.saturating_add(GLYPH_H.saturating_mul(2) + FILTER_MARGIN_Y);
    let trimmed = filter.trim();
    let (filter_display, filter_color) = if trimmed.is_empty() {
        ("Filter settings...", palette.text_muted)
    } else {
        (trimmed, palette.text)
    };
    scene.text(
        col_x.saturating_add(14),
        filter_y.saturating_add(FILTER_H.saturating_sub(GLYPH_H) / 2),
        col_w.saturating_sub(28),
        1,
        filter_color,
        filter_display,
    );

    let needle = trimmed.to_ascii_lowercase();
    let mut row_y = filter_y.saturating_add(FILTER_H + FILTER_MARGIN_Y);
    let mut skipped = 0u32;
    for item in spec
        .items
        .iter()
        .filter(|i| control_matches_filter(i, &needle))
    {
        if skipped.saturating_add(ROW_H) <= scroll_y {
            skipped = skipped.saturating_add(ROW_H);
            continue;
        }
        let draw_y = row_y.saturating_sub(scroll_y.saturating_sub(skipped));
        if draw_y.saturating_add(ROW_H) > content_bottom {
            break;
        }
        let row = PixelRect {
            x: col_x,
            y: draw_y,
            width: col_w,
            height: ROW_H,
        };
        populate_row(&mut scene, row, item, palette);
        row_y = row_y.saturating_add(ROW_H);
    }
    scene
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
        let full = build_settings_route_scene("privacy", &state, "", 0, rect, &palette);
        let filtered =
            build_settings_route_scene("privacy", &state, "block ads", 0, rect, &palette);

        assert!(full.labels.iter().any(|l| l.text == "HTTPS only"));
        assert!(filtered.labels.iter().any(|l| l.text == "Block ads"));
        assert!(!filtered.labels.iter().any(|l| l.text == "HTTPS only"));
        assert!(filtered.labels.len() < full.labels.len());
    }
}
