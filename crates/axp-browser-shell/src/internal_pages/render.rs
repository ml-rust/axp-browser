//! Vector scene builders and painters for `browsr://welcome` and `browsr://settings`.

use crate::agent_sessions::AGENT_ROUTES;
use crate::exceptions::{compute_exception_layout, exception_spec, paint_exception_page};
use crate::gpu::sdf::{
    DrawLayer, GpuSharedContext, SceneDrawList, SdfRectInstance, emit_text_run_gpu,
    flush_vector_recorder_to_scene, srgb_rgba_to_linear,
};
use crate::interaction::{FrameHitMap, InternalPageHit, UiInteractionState};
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
    let caret_visible = interaction.is_none_or(|ui| ui.caret_visible);
    let Some(page) = dispatch_internal_route(
        url,
        &mut painter,
        state,
        content_rect,
        palette,
        accent,
        caret_visible,
    ) else {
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

/// Emit the active `browsr://` screen directly into [`SceneDrawList`] (`DrawLayer::Chrome`)
/// and return its [`InternalPageHit`] entries in one pass (zero CPU framebuffer allocation).
#[allow(clippy::too_many_arguments)]
pub(crate) fn emit_internal_page_to_gpu_scene(
    scene: &mut SceneDrawList,
    shared_gpu: &GpuSharedContext,
    state: &ShellState,
    content_rect: PixelRect,
    palette: &ShellPalette,
    accent: [u8; 4],
    scale: f32,
    interaction: &UiInteractionState,
) -> Vec<InternalPageHit> {
    let Some(url) = state.active_tab().map(|t| t.url.as_str()) else {
        return Vec::new();
    };
    let s = clamp_scale_factor(scale);
    let content_phys = scale_rect(content_rect, s);
    scene.push_sdf_rect(
        DrawLayer::Chrome,
        SdfRectInstance::rounded_rect(
            [
                content_phys.x as f32,
                content_phys.y as f32,
                content_phys.width as f32,
                content_phys.height as f32,
            ],
            0.0,
            srgb_rgba_to_linear(palette.content_bg),
        ),
    );
    if let Some(route_id) = normalize_internal_route(url)
        && let Some(spec) = exception_spec(route_id)
    {
        emit_exception_page_gpu(scene, shared_gpu, content_rect, s, spec, palette, accent);
        return super::actions::build_internal_page_hits(state, content_rect);
    }
    let mut painter = VectorPainter::new_sdf_recorder(s);
    let Some(page) = dispatch_internal_route(
        url,
        &mut painter,
        state,
        content_rect,
        palette,
        accent,
        interaction.caret_visible,
    ) else {
        return Vec::new();
    };
    let internal_hits = page.scene.to_internal_page_hits();
    paint_internal_interaction_overlays(&mut painter, &internal_hits, interaction, palette, accent);
    flush_vector_recorder_to_scene(painter, scene, DrawLayer::Chrome, shared_gpu, s);
    emit_internal_page_labels_gpu(scene, shared_gpu, page, s);
    internal_hits
}

fn emit_exception_page_gpu(
    scene: &mut SceneDrawList,
    shared_gpu: &GpuSharedContext,
    content_rect: PixelRect,
    s: f32,
    spec: crate::exceptions::ExceptionSpec,
    palette: &ShellPalette,
    accent: [u8; 4],
) {
    let layout = compute_exception_layout(content_rect, spec.cta_label, "Go back", 1.0);
    let mut painter = VectorPainter::new_sdf_recorder(s);
    painter.fill_rounded_rect(layout.primary_btn, 8.0, accent);
    painter.fill_rounded_rect(layout.secondary_btn, 8.0, palette.raised);
    painter.stroke_rounded_rect(layout.secondary_btn, 8.0, 1.0, palette.divider);
    flush_vector_recorder_to_scene(painter, scene, DrawLayer::Chrome, shared_gpu, s);

    emit_text_run_gpu(
        scene,
        DrawLayer::Chrome,
        shared_gpu,
        scale_u32(layout.inner_x, s),
        scale_u32(layout.title_y, s),
        scale_u32(layout.inner_w, s),
        22.0 * s,
        UiFont::Bold,
        palette.text,
        spec.title,
        s,
    );
    emit_text_run_gpu(
        scene,
        DrawLayer::Chrome,
        shared_gpu,
        scale_u32(layout.inner_x, s),
        scale_u32(layout.body_y, s),
        scale_u32(layout.inner_w, s),
        14.0 * s,
        UiFont::Regular,
        palette.text_muted,
        spec.body,
        s,
    );
    emit_text_run_gpu(
        scene,
        DrawLayer::Chrome,
        shared_gpu,
        scale_u32(layout.primary_btn.x.saturating_add(16), s),
        scale_u32(layout.primary_btn.y.saturating_add(10), s),
        scale_u32(layout.primary_btn.width.saturating_sub(24), s),
        13.5 * s,
        UiFont::SemiBold,
        palette.on_accent,
        spec.cta_label,
        s,
    );
    emit_text_run_gpu(
        scene,
        DrawLayer::Chrome,
        shared_gpu,
        scale_u32(layout.secondary_btn.x.saturating_add(16), s),
        scale_u32(layout.secondary_btn.y.saturating_add(10), s),
        scale_u32(layout.secondary_btn.width.saturating_sub(24), s),
        13.5 * s,
        UiFont::Medium,
        palette.text,
        "Go back",
        s,
    );
}

struct GpuLabelRun<'a> {
    x: u32,
    y: u32,
    max_w: u32,
    font_px: f32,
    font: UiFont,
    color: [u8; 4],
    text: &'a str,
}

fn collect_gpu_label_runs(page: &RenderedInternalPage, s: f32) -> Vec<GpuLabelRun<'_>> {
    let mut out = Vec::with_capacity(page.styled.len());
    if page.legacy_heading.is_none() && !page.styled.is_empty() {
        for op in &page.styled {
            out.push(GpuLabelRun {
                x: scale_u32(op.x, s),
                y: scale_u32(op.y, s),
                max_w: scale_u32(op.max_w, s),
                font_px: op.font_px * s,
                font: op.font,
                color: op.color,
                text: op.text.as_str(),
            });
        }
        return out;
    }
    for op in &page.styled {
        out.push(GpuLabelRun {
            x: scale_u32(op.x, s),
            y: scale_u32(op.y, s),
            max_w: scale_u32(op.max_w, s),
            font_px: op.font_px * s,
            font: op.font,
            color: op.color,
            text: op.text.as_str(),
        });
    }
    for op in &page.scene.labels {
        if page
            .styled
            .iter()
            .any(|st| st.x == op.x && st.y == op.y && st.text == op.text)
        {
            continue;
        }
        out.push(GpuLabelRun {
            x: scale_u32(op.x, s),
            y: scale_u32(op.y, s),
            max_w: scale_u32(op.max_w, s),
            font_px: (11.0 * op.scale.max(1) as f32) * s,
            font: UiFont::Regular,
            color: op.color,
            text: op.text.as_str(),
        });
    }
    out
}

fn emit_internal_page_labels_gpu(
    scene: &mut SceneDrawList,
    shared_gpu: &GpuSharedContext,
    page: RenderedInternalPage,
    s: f32,
) {
    for run in collect_gpu_label_runs(&page, s) {
        emit_text_run_gpu(
            scene,
            DrawLayer::Chrome,
            shared_gpu,
            run.x,
            run.y,
            run.max_w,
            run.font_px,
            run.font,
            run.color,
            run.text,
            s,
        );
    }
}

fn dispatch_internal_route(
    url: &str,
    painter: &mut VectorPainter,
    state: &ShellState,
    content_rect: PixelRect,
    palette: &ShellPalette,
    accent: [u8; 4],
    caret_visible: bool,
) -> Option<RenderedInternalPage> {
    let route_id = normalize_internal_route(url)?;
    let mut scene = PageScene::new();
    let mut styled: Vec<StyledLabel> = Vec::new();
    let legacy_heading: Option<(u32, u32, u32, &'static str)> = None;

    if route_id == "home" {
        let (sc, st) = build_home_page_styled(
            state,
            content_rect,
            palette,
            Some(painter),
            accent,
            caret_visible,
        );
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
            &state.internal_page_filter,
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
            &state.internal_page_filter,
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
            &state.internal_page_filter,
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
        &state.internal_page_filter,
        state.internal_page_scroll_y,
        rect,
        palette,
        painter,
        accent,
    );
    *scene = sc;
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::ThemeMode;
    use crate::shell::paint::resolve_palette;
    use axp_browser_proto::WELCOME_URL;

    #[test]
    fn gpu_internal_page_labels_do_not_duplicate_centered_button_text() {
        let state = ShellState::new("default", Some(WELCOME_URL));
        let rect = PixelRect {
            x: 0,
            y: 0,
            width: 1280,
            height: 800,
        };
        let palette = resolve_palette(ThemeMode::Light);
        let accent = [0x08, 0x69, 0x5f, 0xff];
        let mut painter = VectorPainter::new_sdf_recorder(1.0);
        let page = dispatch_internal_route(
            WELCOME_URL,
            &mut painter,
            &state,
            rect,
            &palette,
            accent,
            true,
        )
        .expect("welcome page");
        let runs = collect_gpu_label_runs(&page, 1.0);
        let skip_count = runs.iter().filter(|r| r.text == "Skip").count();
        let cta_count = runs.iter().filter(|r| r.text == "Get started").count();
        assert_eq!(skip_count, 1, "Skip button label must render once");
        assert_eq!(cta_count, 1, "Get started button label must render once");
        let rec = painter.into_sdf_recorder().expect("sdf recorder");
        let (_, _, logos) = rec.into_parts();
        assert_eq!(logos.len(), 1, "browsr brand logo must be recorded for GPU");
    }

    #[test]
    fn home_search_pill_emits_no_rectangular_border_artifact_on_hover_or_focus() {
        let mut state = ShellState::new("default", Some("browsr://home"));
        state.apply_host_tab_sync(
            &[(1, "Home".to_owned(), "browsr://home".to_owned())],
            Some(1),
        );
        state.home_search.focused = true;
        let rect = PixelRect {
            x: 0,
            y: 0,
            width: 1280,
            height: 800,
        };
        let palette = resolve_palette(ThemeMode::Dark);
        let accent = [0x2a, 0x9d, 0x8f, 0xff];
        let mut painter = VectorPainter::new_sdf_recorder(1.0);
        let page = dispatch_internal_route(
            "browsr://home",
            &mut painter,
            &state,
            rect,
            &palette,
            accent,
            true,
        )
        .expect("home page");
        let hits = page.scene.to_internal_page_hits();
        let mut ui = UiInteractionState::settled_for(&state);
        ui.hover_slot.internal_id = Some("input:home_search".to_owned());
        ui.focused_internal_id = Some("input:home_search".to_owned());
        paint_internal_interaction_overlays(&mut painter, &hits, &ui, &palette, accent);

        let rec = painter.into_sdf_recorder().expect("sdf recorder");
        let (rects, _, _) = rec.into_parts();
        let pill = super::super::home_search_pill_rect(rect).expect("pill rect");
        let pill_borders: Vec<_> = rects
            .iter()
            .filter(|r| {
                r.params[0] > 0.0
                    && (r.rect[0] - pill.x as f32).abs() <= 4.0
                    && (r.rect[1] - pill.y as f32).abs() <= 4.0
            })
            .collect();
        assert_eq!(
            pill_borders.len(),
            1,
            "home search pill must emit exactly ONE border, never a duplicate rect"
        );
        assert!(
            pill_borders[0].radii[0] >= 22.0,
            "home search pill border must use full pill radius, got {}",
            pill_borders[0].radii[0]
        );
    }
}
