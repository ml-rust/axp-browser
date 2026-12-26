//! Vector scene builders and painters for `browsr://welcome` and `browsr://settings`.

use crate::agent_sessions::AGENT_ROUTES;
use crate::exceptions::{exception_spec, paint_exception_page};
use crate::interaction::{FrameHitMap, UiInteractionState};
use crate::model::ShellState;
use crate::shell::font_bitmap::draw_text_rgba_scaled;
use crate::shell::font_vector::{UiFont, draw_text_styled};
use crate::shell::layout::PixelRect;
use crate::shell::paint::ShellPalette;
use crate::shell::vector::{VectorPainter, clamp_scale_factor, fill_rect, scale_rect, scale_u32};

use super::actions::{normalize_internal_route, settings_route_for_category};
use super::agent_pages::build_agent_page_styled;
use super::home_page::build_home_page_styled;
use super::library_pages::{LIBRARY_ROUTES, build_library_page_styled};
use super::manager_ui::{StyledLabel, push_styled};
use super::managers::build_manager_scene;
use super::onboarding::{ONBOARDING_ROUTES, build_onboarding_scene_styled, paint_onboarding_card};
use super::settings_pages::build_settings_route_styled;
use super::settings_specs::SETTINGS_ROUTES;
use super::widgets::{PageScene, paint_internal_interaction_overlays};

struct RenderedInternalPage {
    scene: PageScene,
    styled: Vec<StyledLabel>,
    legacy_heading: Option<(u32, u32, u32, &'static str)>,
}

/// Render the active `browsr://` screen with hover/pressed/focus overlays and optional `FrameHitMap` caching.
#[allow(clippy::too_many_arguments)]
pub(crate) fn render_internal_page_with_interaction(
    buf: &mut [u8],
    cw: u32,
    ch: u32,
    state: &ShellState,
    content_rect: PixelRect,
    palette: &ShellPalette,
    accent: [u8; 4],
    scale: f32,
    interaction: Option<&UiInteractionState>,
    hit_map: Option<&mut FrameHitMap>,
) {
    let Some(url) = state.active_tab().map(|t| t.url.as_str()) else {
        return;
    };
    let s = clamp_scale_factor(scale);
    fill_rect(buf, cw, ch, scale_rect(content_rect, s), palette.content_bg);
    if let Some(route_id) = normalize_internal_route(url)
        && let Some(spec) = exception_spec(route_id)
    {
        paint_exception_page(buf, cw, ch, content_rect, s, spec, palette, accent);
        if let Some(hm) = hit_map {
            let hits = super::actions::build_internal_page_hits(state, content_rect);
            hm.push_internal_hits(hits);
        }
        return;
    }
    let mut painter = VectorPainter::new(cw, ch);
    painter.set_scale(s);
    let Some(page) =
        dispatch_internal_route(url, &mut painter, state, content_rect, palette, accent)
    else {
        return;
    };
    let internal_hits = page.scene.to_internal_page_hits();
    if let Some(ui) = interaction {
        paint_internal_interaction_overlays(&mut painter, &internal_hits, ui, palette, accent);
    }
    if let Some(hm) = hit_map {
        hm.push_internal_hits(internal_hits);
    }
    painter.render_into_rgba(buf, cw, ch);
    paint_internal_page_labels(buf, cw, ch, page, palette, s);
}

fn dispatch_internal_route(
    url: &str,
    painter: &mut VectorPainter,
    state: &ShellState,
    content_rect: PixelRect,
    palette: &ShellPalette,
    accent: [u8; 4],
) -> Option<RenderedInternalPage> {
    let route_id = normalize_internal_route(url)?;
    let mut scene = PageScene::new();
    let mut styled: Vec<StyledLabel> = Vec::new();
    let legacy_heading: Option<(u32, u32, u32, &'static str)> = None;

    if route_id == "home" {
        let (sc, st) = build_home_page_styled(state, content_rect, palette, Some(painter), accent);
        scene = sc;
        styled = st;
    } else if ONBOARDING_ROUTES.contains(&route_id) {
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
    } else if route_id == "settings" {
        let resolved = settings_route_for_category(state.active_settings_category);
        let (sc, st) = build_settings_route_styled(
            resolved,
            state,
            "",
            state.internal_page_scroll_y,
            content_rect,
            palette,
            Some(painter),
            accent,
        );
        scene = sc;
        styled = st;
    } else if SETTINGS_ROUTES.iter().any(|(id, _)| *id == route_id) {
        let (sc, st) = build_settings_route_styled(
            route_id,
            state,
            "",
            state.internal_page_scroll_y,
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
            state.internal_page_scroll_y,
            content_rect,
            palette,
            Some(painter),
            accent,
        );
        scene = sc;
        styled = st;
    } else if AGENT_ROUTES.contains(&route_id) {
        let (sc, st) = build_agent_page_styled(
            route_id,
            state,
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
    palette: &ShellPalette,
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
            UiFont::Bold,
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

#[cfg(test)]
pub(super) fn build_settings_scene(
    painter: Option<&mut VectorPainter>,
    scene: &mut PageScene,
    state: &ShellState,
    rect: PixelRect,
    palette: &ShellPalette,
    accent: [u8; 4],
) {
    let resolved = settings_route_for_category(state.active_settings_category);
    let (sc, _) = build_settings_route_styled(
        resolved,
        state,
        "",
        state.internal_page_scroll_y,
        rect,
        palette,
        painter,
        accent,
    );
    *scene = sc;
}
