//! Vector scene builders and painters for `browsr://welcome` and `browsr://settings`.

use axp_browser_proto::{
    FilterListKind, SETTINGS_URL, SettingsCategory, ShieldMode, ThemePreference,
};

use crate::chrome::PixelRect;
use crate::chrome_font::{GLYPH_H, draw_text_rgba_scaled};
use crate::chrome_font_vector::{ChromeFont, draw_text_styled};
use crate::chrome_icons::{ChromeIcon, draw_icon};
use crate::chrome_paint::ChromePalette;
use crate::chrome_vector::{VectorPainter, clamp_scale_factor, fill_rect, scale_rect, scale_u32};
use crate::exceptions::{exception_spec, paint_exception_page};
use crate::model::ShellState;

use super::actions::InternalHitTarget;
use super::library_pages::{LIBRARY_ROUTES, build_library_page_styled};
use super::managers::build_manager_scene;
use super::onboarding::{ONBOARDING_ROUTES, build_onboarding_scene_styled, paint_onboarding_card};
use super::privacy_panel::build_privacy_panel;
use super::settings_pages::{
    StyledLabel, build_settings_route_styled, draw_rail_brand_header, push_styled,
};
use super::settings_specs::SETTINGS_ROUTES;
use super::sync_settings::{SYNC_SETTINGS_URL, build_downloads_panel, build_sync_panel};
use super::widgets::{
    PageScene, build_accent_swatches, build_layout_cards, build_search_grid, build_toggle_row,
    paint_option_card,
};

const CARD_RADIUS: f64 = 12.0;
const SMALL_RADIUS: f64 = 8.0;
const RAIL_W: u32 = 230;

fn category_icon(cat: SettingsCategory) -> ChromeIcon {
    match cat {
        SettingsCategory::Appearance => ChromeIcon::Palette,
        SettingsCategory::Search => ChromeIcon::Search,
        SettingsCategory::ContentBlocking => ChromeIcon::Shield,
        SettingsCategory::PrivacySecurity => ChromeIcon::Lock,
        SettingsCategory::Profiles => ChromeIcon::Users,
        SettingsCategory::AgentAxp => ChromeIcon::Bot,
        SettingsCategory::Sync => ChromeIcon::RotateCcw,
        SettingsCategory::Downloads => ChromeIcon::Download,
    }
}

struct RenderedInternalPage {
    scene: PageScene,
    styled: Vec<StyledLabel>,
    legacy_heading: Option<(u32, u32, u32, &'static str)>,
}

/// Render the active `browsr://` screen inside logical `content_rect`.
#[allow(clippy::too_many_arguments)]
pub(crate) fn render_internal_page(
    buf: &mut [u8],
    cw: u32,
    ch: u32,
    state: &ShellState,
    content_rect: PixelRect,
    palette: &ChromePalette,
    accent: [u8; 4],
    scale: f32,
) {
    let Some(url) = state.active_tab().map(|t| t.url.as_str()) else {
        return;
    };
    let s = clamp_scale_factor(scale);
    fill_rect(buf, cw, ch, scale_rect(content_rect, s), palette.content_bg);
    if let Some(route_id) = url.strip_prefix("browsr://")
        && let Some(spec) = exception_spec(route_id)
    {
        paint_exception_page(buf, cw, ch, content_rect, s, spec, palette, accent);
        return;
    }
    let mut painter = VectorPainter::new(cw, ch);
    painter.set_scale(s);
    let Some(page) =
        dispatch_internal_route(url, &mut painter, state, content_rect, palette, accent)
    else {
        return;
    };
    painter.render_into_rgba(buf, cw, ch);
    paint_internal_page_labels(buf, cw, ch, page, palette, s);
}

fn dispatch_internal_route(
    url: &str,
    painter: &mut VectorPainter,
    state: &ShellState,
    content_rect: PixelRect,
    palette: &ChromePalette,
    accent: [u8; 4],
) -> Option<RenderedInternalPage> {
    let mut scene = PageScene::new();
    let mut styled: Vec<StyledLabel> = Vec::new();
    let mut legacy_heading: Option<(u32, u32, u32, &'static str)> = None;

    if url == SETTINGS_URL || url == SYNC_SETTINGS_URL {
        build_settings_scene_styled(
            Some(painter),
            &mut scene,
            &mut styled,
            state,
            content_rect,
            palette,
            accent,
        );
        let rail_w = RAIL_W.min(content_rect.width / 3);
        let main_x = content_rect.x.saturating_add(rail_w).saturating_add(36);
        let main_w = content_rect
            .width
            .saturating_sub(rail_w)
            .saturating_sub(72)
            .min(850);
        let active_cat = if url == SYNC_SETTINGS_URL {
            SettingsCategory::Sync
        } else {
            state.active_settings_category
        };
        legacy_heading = Some((
            main_x,
            content_rect.y.saturating_add(28),
            main_w,
            active_cat.label(),
        ));
    } else {
        let route_id = url.strip_prefix("browsr://")?;
        if ONBOARDING_ROUTES.contains(&route_id) {
            paint_onboarding_card(
                painter,
                route_id,
                &state.onboarding,
                content_rect,
                palette,
                accent,
            );
            let (sc, st) = build_onboarding_scene_styled(
                route_id,
                &state.onboarding,
                content_rect,
                palette,
                accent,
            );
            scene = sc;
            styled = st;
        } else if SETTINGS_ROUTES.iter().any(|(id, _)| *id == route_id) {
            let (sc, st) = build_settings_route_styled(
                route_id,
                state,
                "",
                0,
                content_rect,
                palette,
                Some(painter),
                accent,
            );
            scene = sc;
            styled = st;
        } else if LIBRARY_ROUTES.iter().any(|(id, _)| *id == route_id) {
            let (sc, st) = build_library_page_styled(
                route_id,
                state,
                "",
                0,
                content_rect,
                palette,
                Some(painter),
                accent,
            );
            scene = sc;
            styled = st;
        } else if !build_manager_scene(
            url,
            Some(painter),
            &mut scene,
            state,
            content_rect,
            palette,
            accent,
        ) {
            return None;
        }
    }

    Some(RenderedInternalPage {
        scene,
        styled,
        legacy_heading,
    })
}

fn paint_internal_page_labels(
    buf: &mut [u8],
    cw: u32,
    ch: u32,
    page: RenderedInternalPage,
    palette: &ChromePalette,
    s: f32,
) {
    if page.legacy_heading.is_none() && !page.styled.is_empty() {
        for op in page.styled {
            draw_text_styled(
                buf,
                cw,
                ch,
                scale_u32(op.x, s),
                scale_u32(op.y, s),
                scale_u32(op.max_w, s),
                op.font_px * s,
                op.font,
                op.color,
                &op.text,
            );
        }
        return;
    }
    for op in &page.styled {
        draw_text_styled(
            buf,
            cw,
            ch,
            scale_u32(op.x, s),
            scale_u32(op.y, s),
            scale_u32(op.max_w, s),
            op.font_px * s,
            op.font,
            op.color,
            &op.text,
        );
    }
    if let Some((hx, hy, hw, heading)) = page.legacy_heading {
        let mut h_ops = Vec::new();
        push_styled(
            &mut h_ops,
            hx,
            hy,
            hw,
            28.0,
            ChromeFont::Bold,
            palette.text,
            heading,
        );
        for op in h_ops {
            draw_text_styled(
                buf,
                cw,
                ch,
                scale_u32(op.x, s),
                scale_u32(op.y, s),
                scale_u32(op.max_w, s),
                op.font_px * s,
                op.font,
                op.color,
                &op.text,
            );
        }
    }
    for op in page.scene.labels {
        if let Some((_, _, _, heading)) = page.legacy_heading
            && op.text == heading
            && op.scale >= 2
        {
            continue;
        }
        if page
            .styled
            .iter()
            .any(|st| st.x == op.x && st.y == op.y && st.text == op.text)
        {
            continue;
        }
        draw_text_rgba_scaled(
            buf,
            cw,
            ch,
            scale_u32(op.x, s),
            scale_u32(op.y, s),
            scale_u32(op.max_w, s),
            op.scale.max(1) as f32 * s,
            op.color,
            &op.text,
        );
    }
}

pub(super) fn build_settings_scene(
    painter: Option<&mut VectorPainter>,
    scene: &mut PageScene,
    state: &ShellState,
    rect: PixelRect,
    palette: &ChromePalette,
    accent: [u8; 4],
) {
    let mut styled = Vec::new();
    build_settings_scene_styled(painter, scene, &mut styled, state, rect, palette, accent);
}

#[allow(clippy::too_many_arguments)]
fn build_settings_scene_styled(
    mut painter: Option<&mut VectorPainter>,
    scene: &mut PageScene,
    styled: &mut Vec<StyledLabel>,
    state: &ShellState,
    rect: PixelRect,
    palette: &ChromePalette,
    accent: [u8; 4],
) {
    let rail_w = RAIL_W.min(rect.width / 3);
    let rail = PixelRect {
        x: rect.x,
        y: rect.y,
        width: rail_w,
        height: rect.height,
    };
    let active_cat = if state
        .active_tab()
        .is_some_and(|t| t.url == SYNC_SETTINGS_URL)
    {
        SettingsCategory::Sync
    } else {
        state.active_settings_category
    };
    build_settings_nav_rail(
        painter.as_deref_mut(),
        scene,
        styled,
        active_cat,
        rail,
        palette,
        accent,
    );

    let main_x = rect.x.saturating_add(rail_w).saturating_add(36);
    let main_w = rect
        .width
        .saturating_sub(rail_w)
        .saturating_sub(72)
        .min(850);
    let main_y = rect.y.saturating_add(28);
    scene.text(main_x, main_y, main_w, 2, palette.text, active_cat.label());
    let body_y = main_y.saturating_add(44);

    match active_cat {
        SettingsCategory::Appearance => {
            build_appearance_panel(
                painter, scene, state, main_x, body_y, main_w, palette, accent,
            );
        }
        SettingsCategory::Search => {
            build_search_panel(
                painter, scene, state, main_x, body_y, main_w, palette, accent,
            );
        }
        SettingsCategory::ContentBlocking => {
            build_blocking_panel(
                painter, scene, state, main_x, body_y, main_w, palette, accent,
            );
        }
        SettingsCategory::PrivacySecurity => {
            build_privacy_panel(
                painter, scene, state, main_x, body_y, main_w, palette, accent,
            );
        }
        SettingsCategory::Profiles => {
            build_profiles_panel(
                painter, scene, state, main_x, body_y, main_w, palette, accent,
            );
        }
        SettingsCategory::AgentAxp => {
            build_agent_panel(painter, scene, state, main_x, body_y, main_w, palette);
        }
        SettingsCategory::Sync => {
            build_sync_panel(
                painter, scene, state, main_x, body_y, main_w, palette, accent,
            );
        }
        SettingsCategory::Downloads => {
            build_downloads_panel(
                painter, scene, state, main_x, body_y, main_w, palette, accent,
            );
        }
    }
}

fn build_settings_nav_rail(
    mut painter: Option<&mut VectorPainter>,
    scene: &mut PageScene,
    styled: &mut Vec<StyledLabel>,
    active_cat: SettingsCategory,
    rail: PixelRect,
    palette: &ChromePalette,
    accent: [u8; 4],
) {
    if let Some(p) = painter.as_deref_mut() {
        let rx = f64::from(rail.x);
        let ry = f64::from(rail.y);
        let rw = f64::from(rail.width);
        let rh = f64::from(rail.height);
        p.fill_rounded_rect_f64(rx, ry, rw, rh, 0.0, palette.omnibox_bg);
        let div_x = f64::from(rail.x.saturating_add(rail.width).saturating_sub(1));
        p.fill_rounded_rect_f64(div_x, ry, 1.0, rh, 0.0, palette.divider);
    }

    let mut ry = draw_rail_brand_header(
        painter.as_deref_mut(),
        scene,
        styled,
        rail,
        "SETTINGS",
        palette,
        accent,
    );

    for &cat in SettingsCategory::ALL {
        let row = PixelRect {
            x: rail.x.saturating_add(10),
            y: ry,
            width: rail.width.saturating_sub(20),
            height: 34,
        };
        let selected = active_cat == cat;
        let color = if selected { accent } else { palette.text_muted };
        if let Some(p) = painter.as_deref_mut() {
            if selected {
                p.fill_rounded_rect(row, SMALL_RADIUS, palette.tint);
            }
            draw_icon(
                p,
                category_icon(cat),
                f64::from(row.x.saturating_add(18)),
                f64::from(row.y) + f64::from(row.height) * 0.5,
                16.0,
                1.75,
                color,
            );
        }
        scene.text(
            row.x.saturating_add(36),
            row.y.saturating_add(row.height.saturating_sub(GLYPH_H) / 2),
            row.width.saturating_sub(44),
            1,
            color,
            cat.label(),
        );
        scene.hit(row, InternalHitTarget::SelectSettingsCategory(cat));
        ry = ry.saturating_add(36);
    }
}

#[allow(clippy::too_many_arguments)]
fn build_appearance_panel(
    mut painter: Option<&mut VectorPainter>,
    scene: &mut PageScene,
    state: &ShellState,
    x: u32,
    mut y: u32,
    w: u32,
    palette: &ChromePalette,
    accent: [u8; 4],
) {
    scene.text(x, y, w, 1, palette.text_muted, "THEME");
    y = y.saturating_add(14);
    let seg_w = w.saturating_sub(16) / 3;
    for (idx, &theme) in ThemePreference::ALL.iter().enumerate() {
        let btn = PixelRect {
            x: x.saturating_add((idx as u32).saturating_mul(seg_w.saturating_add(8))),
            y,
            width: seg_w,
            height: 34,
        };
        paint_option_card(
            painter.as_deref_mut(),
            btn,
            state.settings.theme == theme,
            palette,
            accent,
        );
        scene.text_centered(btn, 1, palette.text, theme.label());
        scene.hit(btn, InternalHitTarget::SelectTheme(theme));
    }
    y = y.saturating_add(50);

    scene.text(x, y, w, 1, palette.text_muted, "ACCENT COLOR");
    y = y.saturating_add(14);
    y = build_accent_swatches(painter.as_deref_mut(), scene, state, x, y, palette);
    y = y.saturating_add(18);

    scene.text(x, y, w, 1, palette.text_muted, "LAYOUT");
    y = y.saturating_add(14);
    y = build_layout_cards(
        painter.as_deref_mut(),
        scene,
        state,
        x,
        y,
        w,
        palette,
        accent,
    );
    y = y.saturating_add(18);

    scene.text(x, y, w, 1, palette.text_muted, "DEFAULT PAGE ZOOM");
    y = y.saturating_add(14);
    let minus = PixelRect {
        x,
        y,
        width: 34,
        height: 32,
    };
    let val_rect = PixelRect {
        x: x.saturating_add(42),
        y,
        width: 72,
        height: 32,
    };
    let plus = PixelRect {
        x: x.saturating_add(122),
        y,
        width: 34,
        height: 32,
    };
    paint_option_card(painter.as_deref_mut(), minus, false, palette, accent);
    paint_option_card(painter.as_deref_mut(), val_rect, false, palette, accent);
    paint_option_card(painter, plus, false, palette, accent);
    scene.text_centered(minus, 1, palette.text, "-");
    scene.text_centered(
        val_rect,
        1,
        palette.text,
        format!("{}%", state.settings.clamped_zoom()),
    );
    scene.text_centered(plus, 1, palette.text, "+");
    scene.hit(minus, InternalHitTarget::ZoomOut);
    scene.hit(plus, InternalHitTarget::ZoomIn);
}

#[allow(clippy::too_many_arguments)]
fn build_search_panel(
    mut painter: Option<&mut VectorPainter>,
    scene: &mut PageScene,
    state: &ShellState,
    x: u32,
    mut y: u32,
    w: u32,
    palette: &ChromePalette,
    accent: [u8; 4],
) {
    scene.text(x, y, w, 1, palette.text_muted, "DEFAULT SEARCH ENGINE");
    y = y.saturating_add(14);
    y = build_search_grid(
        painter.as_deref_mut(),
        scene,
        state,
        x,
        y,
        w,
        palette,
        accent,
    );
    y = y.saturating_add(16);
    build_toggle_row(
        painter,
        scene,
        PixelRect {
            x,
            y,
            width: w,
            height: 38,
        },
        "Show search suggestions",
        state.settings.search_suggestions,
        InternalHitTarget::ToggleSearchSuggestions,
        palette,
        accent,
    );
}

#[allow(clippy::too_many_arguments)]
fn build_blocking_panel(
    mut painter: Option<&mut VectorPainter>,
    scene: &mut PageScene,
    state: &ShellState,
    x: u32,
    mut y: u32,
    w: u32,
    palette: &ChromePalette,
    accent: [u8; 4],
) {
    let shield_on = state.settings.content_blocking.shield_mode != ShieldMode::Off;
    y = build_toggle_row(
        painter.as_deref_mut(),
        scene,
        PixelRect {
            x,
            y,
            width: w,
            height: 36,
        },
        "Block ads, trackers and more",
        shield_on,
        InternalHitTarget::ToggleShield,
        palette,
        accent,
    );
    y = y.saturating_add(14);
    y = build_blocking_filter_lists(
        painter.as_deref_mut(),
        scene,
        state,
        x,
        y,
        w,
        palette,
        accent,
    );
    y = y.saturating_add(8);
    build_blocking_custom_rules(painter, scene, state, x, y, w, palette, accent);
}

#[allow(clippy::too_many_arguments)]
fn build_blocking_filter_lists(
    mut painter: Option<&mut VectorPainter>,
    scene: &mut PageScene,
    state: &ShellState,
    x: u32,
    mut y: u32,
    w: u32,
    palette: &ChromePalette,
    accent: [u8; 4],
) -> u32 {
    scene.text(x, y, w, 1, palette.text_muted, "FILTER LISTS");
    y = y.saturating_add(14);

    for &list in FilterListKind::ALL {
        let row = PixelRect {
            x,
            y,
            width: w,
            height: 42,
        };
        let enabled = state
            .settings
            .content_blocking
            .enabled_lists
            .contains(&list);
        paint_option_card(painter.as_deref_mut(), row, enabled, palette, accent);
        let check = PixelRect {
            x: row.x + 12,
            y: row.y + 12,
            width: 18,
            height: 18,
        };
        if let Some(p) = painter.as_deref_mut() {
            if enabled {
                p.fill_rounded_rect(check, 5.0, accent);
                draw_icon(
                    p,
                    ChromeIcon::Check,
                    f64::from(check.x + 9),
                    f64::from(check.y + 9),
                    11.0,
                    1.8,
                    palette.on_accent,
                );
            } else {
                p.fill_rounded_rect(check, 5.0, palette.input_bg);
                p.stroke_rounded_rect(check, 5.0, 1.0, palette.divider);
            }
        }
        scene.text(
            row.x + 40,
            row.y + 9,
            row.width.saturating_sub(52),
            1,
            palette.text,
            list.label(),
        );
        scene.text(
            row.x + 40,
            row.y + 23,
            row.width.saturating_sub(52),
            1,
            palette.text_muted,
            list.description(),
        );
        scene.hit(row, InternalHitTarget::ToggleFilterList(list));
        y = y.saturating_add(48);
    }
    y
}

#[allow(clippy::too_many_arguments)]
fn build_blocking_custom_rules(
    mut painter: Option<&mut VectorPainter>,
    scene: &mut PageScene,
    state: &ShellState,
    x: u32,
    mut y: u32,
    w: u32,
    palette: &ChromePalette,
    accent: [u8; 4],
) {
    scene.text(x, y, w, 1, palette.text_muted, "CUSTOM ADBLOCK RULES");
    y = y.saturating_add(14);
    let add_w = 64u32;
    let input_rect = PixelRect {
        x,
        y,
        width: w.saturating_sub(add_w + 8),
        height: 32,
    };
    let add_rect = PixelRect {
        x: x.saturating_add(input_rect.width + 8),
        y,
        width: add_w,
        height: 32,
    };
    if let Some(p) = painter.as_deref_mut() {
        p.fill_rounded_rect(input_rect, SMALL_RADIUS, palette.input_bg);
        let border = if state.custom_rule_editor_focused {
            accent
        } else {
            palette.input_border
        };
        p.stroke_rounded_rect(input_rect, SMALL_RADIUS, 1.0, border);
        p.fill_rounded_rect(add_rect, SMALL_RADIUS, accent);
    }
    let empty = state.custom_rule_input.is_empty();
    let display = if empty {
        "||example.com^"
    } else {
        state.custom_rule_input.as_str()
    };
    let text_col = if empty {
        palette.text_muted
    } else {
        palette.text
    };
    scene.text(
        input_rect.x + 10,
        input_rect.y + 12,
        input_rect.width.saturating_sub(20),
        1,
        text_col,
        display,
    );
    scene.text_centered(add_rect, 1, palette.on_accent, "Add");
    scene.hit(input_rect, InternalHitTarget::FocusCustomRuleInput);
    scene.hit(add_rect, InternalHitTarget::AddCustomRule);
    y = y.saturating_add(40);
    build_blocking_custom_rule_rows(painter, scene, state, x, y, w, palette, accent);
}

#[allow(clippy::too_many_arguments)]
fn build_blocking_custom_rule_rows(
    mut painter: Option<&mut VectorPainter>,
    scene: &mut PageScene,
    state: &ShellState,
    x: u32,
    mut y: u32,
    w: u32,
    palette: &ChromePalette,
    accent: [u8; 4],
) {
    let rules = &state.settings.content_blocking.custom_rules;
    for (idx, rule) in rules.iter().take(4).enumerate() {
        let row = PixelRect {
            x,
            y,
            width: w,
            height: 26,
        };
        paint_option_card(painter.as_deref_mut(), row, false, palette, accent);
        let rm = PixelRect {
            x: row.x + row.width.saturating_sub(26),
            y: row.y + 3,
            width: 20,
            height: 20,
        };
        if let Some(p) = painter.as_deref_mut() {
            draw_icon(
                p,
                ChromeIcon::Close,
                f64::from(rm.x + 10),
                f64::from(rm.y + 10),
                10.0,
                1.4,
                palette.text_muted,
            );
        }
        scene.text(
            row.x + 10,
            row.y + 9,
            row.width.saturating_sub(44),
            1,
            palette.text,
            rule.clone(),
        );
        scene.hit(rm, InternalHitTarget::RemoveCustomRule(idx));
        y = y.saturating_add(30);
    }
    if rules.len() > 4 {
        let extra = rules.len() - 4;
        scene.text(
            x + 10,
            y + 4,
            w.saturating_sub(20),
            1,
            palette.text_muted,
            format!("+{extra} more"),
        );
    }
}

#[allow(clippy::too_many_arguments)]
fn build_profiles_panel(
    mut painter: Option<&mut VectorPainter>,
    scene: &mut PageScene,
    state: &ShellState,
    x: u32,
    mut y: u32,
    w: u32,
    palette: &ChromePalette,
    accent: [u8; 4],
) {
    for profile in &state.profiles {
        let row = PixelRect {
            x,
            y,
            width: w,
            height: 44,
        };
        let active = profile.meta.id == state.active_profile_id;
        paint_option_card(painter.as_deref_mut(), row, active, palette, accent);
        if let Some(p) = painter.as_deref_mut() {
            let c = [
                profile.meta.accent_rgb[0],
                profile.meta.accent_rgb[1],
                profile.meta.accent_rgb[2],
                255,
            ];
            p.fill_circle(f64::from(row.x + 22), f64::from(row.y + 22), 11.0, c);
        }
        scene.text(
            row.x + 44,
            row.y + 12,
            row.width.saturating_sub(60),
            1,
            palette.text,
            profile.meta.display_name.clone(),
        );
        let status = if active { "Active" } else { "Idle" };
        scene.text(
            row.x + 44,
            row.y + 26,
            row.width.saturating_sub(60),
            1,
            palette.text_muted,
            status,
        );
        y = y.saturating_add(50);
    }
}

fn build_agent_panel(
    painter: Option<&mut VectorPainter>,
    scene: &mut PageScene,
    state: &ShellState,
    x: u32,
    y: u32,
    w: u32,
    palette: &ChromePalette,
) {
    let card = PixelRect {
        x,
        y,
        width: w,
        height: 74,
    };
    if let Some(p) = painter {
        p.fill_rounded_rect(card, CARD_RADIUS, palette.omnibox_bg);
        p.stroke_rounded_rect(card, CARD_RADIUS, 1.0, palette.divider);
    }
    scene.text(
        card.x + 14,
        card.y + 14,
        card.width.saturating_sub(28),
        1,
        palette.text,
        "AXP v1.0 native runtime",
    );
    let active_agent = state.active_tab().is_some_and(|t| t.agent_active);
    let label = if active_agent {
        "Active tab control: Agent"
    } else {
        "Active tab control: User"
    };
    scene.text(
        card.x + 14,
        card.y + 32,
        card.width.saturating_sub(28),
        1,
        palette.text_muted,
        label,
    );
    scene.text(
        card.x + 14,
        card.y + 48,
        card.width.saturating_sub(28),
        1,
        palette.text_muted,
        "Capability grants and takeover banner enforced.",
    );
}
