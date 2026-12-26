//! Unified single-pass GPU [`SceneDrawList`] + [`FrameHitMap`] emitter for chrome,
//! internal `browsr://` pages, SDF-clipped web content, and floating overlays.

use axp_browser_ui::sidebar_space_switcher_rect;

use crate::interaction::{FrameHitMap, InternalPageHit, UiInteractionState};
use crate::internal_pages::{emit_internal_page_to_gpu_scene, is_internal_url};
use crate::model::{ShellState, SidebarMode};
use crate::shell::font_vector::{UiFont, measure_text_styled};
use crate::shell::layout::{PixelRect, ShellLayout, compute_shell_layout};
use crate::shell::paint::{
    ShellPalette, centered_text_top_y, paint_takeover_banner_vector, resolve_palette,
    takeover_action_rects, takeover_bar_rect,
};
use crate::shell::sidebar::paint_sidebar_chrome_vector;
use crate::shell::tabs::paint_tabs_vector;
use crate::shell::toolbar::{paint_omnibox_vector, paint_split_handle_vector};
use crate::shell::vector::{VectorPainter, clamp_scale_factor, scale_rect, scale_u32};
use crate::tokens::{RADIUS_PANEL_PX, tokens_for_theme};

use super::context::GpuSharedContext;
use super::draw_list::{
    ContentClipRect, DrawLayer, SceneDrawList, SdfRectInstance, srgb_rgba_to_linear,
};
use super::scene_overlays::emit_overlays_gpu;
use super::scene_text::{
    emit_text_run_gpu, flush_vector_recorder_to_scene, flush_vector_recorder_to_scene_clipped,
};

/// Emit a complete GPU [`SceneDrawList`] and matching [`FrameHitMap`] in a single pass
/// with zero full-frame CPU framebuffer allocation.
#[allow(clippy::too_many_arguments)]
pub(crate) fn emit_gpu_scene_and_hit_map(
    state: &ShellState,
    interaction: &UiInteractionState,
    phys_w: u32,
    phys_h: u32,
    scale_factor: f32,
    shared_gpu: &GpuSharedContext,
    layout_revision: u64,
    scene: &mut SceneDrawList,
) -> (ShellLayout, FrameHitMap) {
    let s = clamp_scale_factor(scale_factor);
    let logical_w = (phys_w as f32 / s).round().max(1.0) as u32;
    let logical_h = (phys_h as f32 / s).round().max(1.0) as u32;
    let palette = resolve_palette(state.theme_mode);
    let accent = tokens_for_theme(state.theme_mode).focus_ring;
    let layout = compute_shell_layout(state, logical_w, logical_h);

    scene.reset(phys_w, phys_h);
    scene.set_clear_color_srgb([palette.bg[0], palette.bg[1], palette.bg[2]]);

    let chrome_batch = scene.begin_chrome_batch();
    emit_chrome_containers_gpu(scene, &layout, &palette, s);
    let omnibox_inner = emit_chrome_controls_gpu(
        scene,
        shared_gpu,
        state,
        &layout,
        &palette,
        accent,
        interaction,
        s,
    );
    let omnibox_caret = emit_chrome_labels_gpu(
        scene,
        shared_gpu,
        state,
        &layout,
        omnibox_inner,
        &palette,
        accent,
        interaction,
        s,
    );
    scene.finish_chrome_batch(chrome_batch);

    if let Some(caret) = omnibox_caret {
        let caret_batch = scene.begin_chrome_batch();
        scene.push_sdf_rect(DrawLayer::Chrome, caret);
        scene.finish_chrome_batch(caret_batch);
    }

    let internal_batch = scene.begin_chrome_batch();
    let internal_hits = emit_content_or_internal_gpu(
        scene,
        shared_gpu,
        state,
        &layout,
        &palette,
        accent,
        interaction,
        s,
    );
    scene.finish_chrome_batch(internal_batch);

    emit_overlays_gpu(
        scene,
        shared_gpu,
        state,
        &layout,
        &palette,
        accent,
        interaction,
        s,
    );

    let mut hit_map = FrameHitMap::new();
    hit_map.populate_from_layout_with_internal(&layout, state, layout_revision, internal_hits);
    hit_map.populate_csd_edges(layout.window_w, layout.window_h, 6, None);
    (layout, hit_map)
}

fn push_solid_rect(scene: &mut SceneDrawList, layer: DrawLayer, rect: PixelRect, rgba: [u8; 4]) {
    if rect.width == 0 || rect.height == 0 || rgba[3] == 0 {
        return;
    }
    scene.push_sdf_rect(
        layer,
        SdfRectInstance::rounded_rect(
            [
                rect.x as f32,
                rect.y as f32,
                rect.width as f32,
                rect.height as f32,
            ],
            0.0,
            srgb_rgba_to_linear(rgba),
        ),
    );
}

fn emit_chrome_containers_gpu(
    scene: &mut SceneDrawList,
    layout: &ShellLayout,
    palette: &ShellPalette,
    s: f32,
) {
    if let Some(container_rect) = layout.sidebar.or(layout.top_tab_strip) {
        let cr_phys = scale_rect(container_rect, s);
        push_solid_rect(scene, DrawLayer::Chrome, cr_phys, palette.sidebar_bg);
        if layout.sidebar.is_some() {
            let line_w = scale_u32(1, s).max(1);
            let right_line = PixelRect {
                x: cr_phys
                    .x
                    .saturating_add(cr_phys.width.saturating_sub(line_w)),
                y: cr_phys.y,
                width: line_w,
                height: cr_phys.height,
            };
            push_solid_rect(scene, DrawLayer::Chrome, right_line, palette.divider);
        }
    }
    if layout.omnibox.width > 0 && layout.omnibox.height > 0 {
        push_solid_rect(
            scene,
            DrawLayer::Chrome,
            scale_rect(layout.omnibox, s),
            palette.omnibox_bg,
        );
    }
}

#[allow(clippy::too_many_arguments)]
fn emit_chrome_controls_gpu(
    scene: &mut SceneDrawList,
    shared_gpu: &GpuSharedContext,
    state: &ShellState,
    layout: &ShellLayout,
    palette: &ShellPalette,
    accent: [u8; 4],
    interaction: &UiInteractionState,
    s: f32,
) -> PixelRect {
    if state.sidebar_mode != SidebarMode::AutoHide {
        let mut nav_rec = VectorPainter::new_sdf_recorder(1.0);
        paint_sidebar_chrome_vector(&mut nav_rec, state, layout, palette, accent, interaction, s);
        paint_tabs_vector(&mut nav_rec, state, layout, palette, accent, interaction, s);
        if let Some(sb) = layout.sidebar {
            let sb_phys = scale_rect(sb, s);
            if sb_phys.width > 0 && sb_phys.height > 0 {
                flush_vector_recorder_to_scene_clipped(
                    nav_rec,
                    scene,
                    DrawLayer::Chrome,
                    shared_gpu,
                    s,
                    [
                        sb_phys.x as f32,
                        sb_phys.y as f32,
                        sb_phys.width as f32,
                        sb_phys.height as f32,
                    ],
                );
            }
        } else {
            flush_vector_recorder_to_scene(nav_rec, scene, DrawLayer::Chrome, shared_gpu, s);
        }
    }
    let mut chrome_rec = VectorPainter::new_sdf_recorder(1.0);
    let omnibox_inner = paint_omnibox_vector(
        &mut chrome_rec,
        state,
        layout,
        palette,
        accent,
        interaction,
        s,
    );
    if let Some(banner) = layout.takeover_banner {
        paint_takeover_banner_vector(&mut chrome_rec, banner, palette, accent, s);
    }
    flush_vector_recorder_to_scene(chrome_rec, scene, DrawLayer::Chrome, shared_gpu, s);
    omnibox_inner
}

#[allow(clippy::too_many_arguments)]
fn emit_content_or_internal_gpu(
    scene: &mut SceneDrawList,
    shared_gpu: &GpuSharedContext,
    state: &ShellState,
    layout: &ShellLayout,
    palette: &ShellPalette,
    accent: [u8; 4],
    interaction: &UiInteractionState,
    s: f32,
) -> Vec<InternalPageHit> {
    let content_phys = scale_rect(layout.content, s);
    let active_is_internal = state.active_tab().is_some_and(|t| is_internal_url(&t.url));
    if active_is_internal {
        scene.draw_content = false;
        let mut hits = Vec::new();
        if layout.panes.len() > 1 {
            for (_, pane_rect) in &layout.panes {
                let pane_phys = scale_rect(*pane_rect, s);
                scene.set_active_clip([
                    pane_phys.x as f32,
                    pane_phys.y as f32,
                    pane_phys.width as f32,
                    pane_phys.height as f32,
                ]);
                hits.extend(emit_internal_page_to_gpu_scene(
                    scene,
                    shared_gpu,
                    state,
                    *pane_rect,
                    palette,
                    accent,
                    s,
                    interaction,
                ));
                scene.clear_active_clip();
            }
            let mut split_rec = VectorPainter::new_sdf_recorder(1.0);
            paint_split_handle_vector(&mut split_rec, &layout.panes, palette, s);
            flush_vector_recorder_to_scene(split_rec, scene, DrawLayer::Chrome, shared_gpu, s);
        } else {
            scene.set_active_clip([
                content_phys.x as f32,
                content_phys.y as f32,
                content_phys.width as f32,
                content_phys.height as f32,
            ]);
            hits = emit_internal_page_to_gpu_scene(
                scene,
                shared_gpu,
                state,
                layout.content,
                palette,
                accent,
                s,
                interaction,
            );
            scene.clear_active_clip();
        }
        return hits;
    }

    push_solid_rect(scene, DrawLayer::Chrome, content_phys, palette.content_bg);
    scene.draw_content = content_phys.width > 0 && content_phys.height > 0;
    let clip_radius =
        (RADIUS_PANEL_PX * s).min(content_phys.width.min(content_phys.height) as f32 * 0.5);
    scene.set_content_clip(ContentClipRect::new(
        content_phys.x as f32,
        content_phys.y as f32,
        content_phys.width as f32,
        content_phys.height as f32,
        clip_radius,
    ));
    if layout.panes.len() > 1 {
        let split_batch = scene.begin_overlay_batch();
        let mut split_rec = VectorPainter::new_sdf_recorder(1.0);
        paint_split_handle_vector(&mut split_rec, &layout.panes, palette, s);
        flush_vector_recorder_to_scene(split_rec, scene, DrawLayer::Overlay, shared_gpu, s);
        scene.finish_overlay_batch(split_batch);
    }
    Vec::new()
}

#[allow(clippy::too_many_arguments)]
fn emit_chrome_labels_gpu(
    scene: &mut SceneDrawList,
    shared_gpu: &GpuSharedContext,
    state: &ShellState,
    layout: &ShellLayout,
    omnibox_inner: PixelRect,
    palette: &ShellPalette,
    accent: [u8; 4],
    interaction: &UiInteractionState,
    s: f32,
) -> Option<SdfRectInstance> {
    emit_sidebar_labels_gpu(scene, shared_gpu, state, layout, palette, accent, s);
    emit_tab_labels_gpu(scene, shared_gpu, state, layout, palette, accent, s);
    let caret = emit_omnibox_labels_gpu(
        scene,
        shared_gpu,
        state,
        layout,
        omnibox_inner,
        palette,
        accent,
        interaction,
        s,
    );
    if let Some(banner) = layout.takeover_banner {
        emit_takeover_labels_gpu(scene, shared_gpu, banner, palette, accent, s);
    }
    caret
}

#[allow(clippy::too_many_arguments)]
fn emit_sidebar_labels_gpu(
    scene: &mut SceneDrawList,
    shared_gpu: &GpuSharedContext,
    state: &ShellState,
    layout: &ShellLayout,
    palette: &ShellPalette,
    accent: [u8; 4],
    s: f32,
) {
    let Some(sb) = layout.sidebar else {
        return;
    };
    let expanded = state.sidebar_mode == SidebarMode::VerticalExpanded;
    if expanded {
        if let Some(sw) = sidebar_space_switcher_rect(sb, layout.window_w)
            && sw.width >= 96
        {
            let name = state
                .active_workspace()
                .map_or("Main", |ws| ws.name.as_str());
            let tx = sw.x.saturating_add(36);
            emit_text_run_gpu(
                scene,
                DrawLayer::Chrome,
                shared_gpu,
                scale_u32(tx, s),
                centered_text_top_y(sw, 13.5, UiFont::SemiBold, s),
                scale_u32(sw.x.saturating_add(sw.width).saturating_sub(tx + 28), s),
                13.5 * s,
                UiFont::SemiBold,
                accent,
                name,
                s,
            );
        }
        let pill = layout.new_tab_button;
        if pill.is_non_empty() && pill.width >= 80 {
            emit_text_run_gpu(
                scene,
                DrawLayer::Chrome,
                shared_gpu,
                scale_u32(pill.x.saturating_add(36), s),
                centered_text_top_y(pill, 13.0, UiFont::Regular, s),
                scale_u32(pill.width.saturating_sub(44), s),
                13.0 * s,
                UiFont::Regular,
                palette.text,
                "New tab",
                s,
            );
        }
        emit_sidebar_section_header_gpu(scene, shared_gpu, state, layout, pill, palette, s);
    }
    let prof = layout.profile_button;
    if prof.is_non_empty()
        && let Some(profile) = state.active_profile()
    {
        let avatar_d = 27u32.min(prof.height.saturating_sub(6)).max(16);
        let initial = profile
            .meta
            .initials
            .chars()
            .next()
            .map_or_else(|| "P".to_owned(), |c| c.to_ascii_uppercase().to_string());
        let avatar_px = 12.5 * s;
        let initial_w = measure_text_styled(avatar_px, UiFont::SemiBold, &initial) as f32;
        let center_x = if expanded && prof.width >= 80 {
            (prof.x as f32 + 8.0 + avatar_d as f32 * 0.5) * s
        } else {
            (prof.x as f32 + prof.width as f32 * 0.5) * s
        };
        emit_text_run_gpu(
            scene,
            DrawLayer::Chrome,
            shared_gpu,
            (center_x - initial_w * 0.5).round().max(0.0) as u32,
            centered_text_top_y(prof, 12.5, UiFont::SemiBold, s),
            scale_u32(avatar_d, s),
            avatar_px,
            UiFont::SemiBold,
            palette.on_accent,
            &initial,
            s,
        );
        if expanded && prof.width >= 80 {
            let nx = prof.x.saturating_add(avatar_d + 16);
            emit_text_run_gpu(
                scene,
                DrawLayer::Chrome,
                shared_gpu,
                scale_u32(nx, s),
                centered_text_top_y(prof, 13.0, UiFont::SemiBold, s),
                scale_u32(prof.x.saturating_add(prof.width).saturating_sub(nx + 26), s),
                13.0 * s,
                UiFont::SemiBold,
                palette.text,
                &profile.meta.display_name,
                s,
            );
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn emit_sidebar_section_header_gpu(
    scene: &mut SceneDrawList,
    shared_gpu: &GpuSharedContext,
    state: &ShellState,
    layout: &ShellLayout,
    pill: PixelRect,
    palette: &ShellPalette,
    s: f32,
) {
    if !pill.is_non_empty() {
        return;
    }
    let Some((_, first_tab)) = layout.tab_rects.first() else {
        return;
    };
    let section_top = pill.y.saturating_add(pill.height);
    let section_h = first_tab.y.saturating_sub(section_top);
    if section_h < 16 {
        return;
    }
    let any_pinned = state
        .active_workspace()
        .is_some_and(|ws| ws.tabs.iter().any(|t| t.is_pinned));
    let label = if any_pinned { "Pinned" } else { "Today" };
    let section_rect = PixelRect {
        x: first_tab.x,
        y: section_top.saturating_add(2),
        width: first_tab.width,
        height: section_h.saturating_sub(2),
    };
    emit_text_run_gpu(
        scene,
        DrawLayer::Chrome,
        shared_gpu,
        scale_u32(first_tab.x.saturating_add(10), s),
        centered_text_top_y(section_rect, 11.0, UiFont::Medium, s),
        scale_u32(first_tab.width.saturating_sub(14), s),
        11.0 * s,
        UiFont::Medium,
        palette.text_muted,
        label,
        s,
    );
}

#[allow(clippy::too_many_arguments)]
fn emit_tab_labels_gpu(
    scene: &mut SceneDrawList,
    shared_gpu: &GpuSharedContext,
    state: &ShellState,
    layout: &ShellLayout,
    palette: &ShellPalette,
    accent: [u8; 4],
    s: f32,
) {
    let Some(ws) = state.active_workspace() else {
        return;
    };
    if matches!(
        state.sidebar_mode,
        SidebarMode::VerticalCompact | SidebarMode::AutoHide
    ) {
        return;
    }
    let active_id = ws.active_tab_id;
    for (tab_id, rect) in &layout.tab_rects {
        if rect.width < 110 {
            continue;
        }
        let Some(tab) = ws.tabs.iter().find(|t| t.tab_id == *tab_id) else {
            continue;
        };
        let text_x = rect.x.saturating_add(34);
        let right_pad = if rect.width >= 76 { 24 } else { 8 };
        let max_w = rect
            .x
            .saturating_add(rect.width)
            .saturating_sub(text_x)
            .saturating_sub(right_pad);
        emit_text_run_gpu(
            scene,
            DrawLayer::Chrome,
            shared_gpu,
            scale_u32(text_x, s),
            centered_text_top_y(*rect, 13.0, UiFont::Regular, s),
            scale_u32(max_w, s),
            13.0 * s,
            UiFont::Regular,
            if active_id == Some(*tab_id) {
                accent
            } else {
                palette.text
            },
            &tab.title,
            s,
        );
    }
}

#[allow(clippy::too_many_arguments)]
fn emit_omnibox_selection_gpu(
    scene: &mut SceneDrawList,
    state: &ShellState,
    box_phys: PixelRect,
    text_x_phys: u32,
    max_w_phys: u32,
    text_px: f32,
    palette: &ShellPalette,
    s: f32,
) {
    if !state.omnibox.focused {
        return;
    }
    let Some((sel_start, sel_end)) = state.omnibox.input.selection_range() else {
        return;
    };
    let start = sel_start.min(state.omnibox.text.len());
    let end = sel_end.min(state.omnibox.text.len());
    if end <= start {
        return;
    }
    let (Some(pre), Some(upto)) = (
        state.omnibox.text.get(..start),
        state.omnibox.text.get(..end),
    ) else {
        return;
    };
    let x0_off = measure_text_styled(text_px, UiFont::Regular, pre).min(max_w_phys);
    let x1_off = measure_text_styled(text_px, UiFont::Regular, upto).min(max_w_phys);
    let sel_w = x1_off.saturating_sub(x0_off);
    if sel_w == 0 {
        return;
    }
    let sel_h = (18.0 * s).round().max(12.0);
    let sel_y = box_phys.y as f32 + (box_phys.height as f32 - sel_h) * 0.5;
    scene.push_sdf_rect(
        DrawLayer::Chrome,
        SdfRectInstance::rounded_rect(
            [
                text_x_phys.saturating_add(x0_off) as f32,
                sel_y,
                sel_w as f32,
                sel_h,
            ],
            3.0 * s,
            srgb_rgba_to_linear(palette.tint),
        ),
    );
}

#[allow(clippy::too_many_arguments)]
fn emit_omnibox_labels_gpu(
    scene: &mut SceneDrawList,
    shared_gpu: &GpuSharedContext,
    state: &ShellState,
    layout: &ShellLayout,
    box_rect: PixelRect,
    palette: &ShellPalette,
    accent: [u8; 4],
    interaction: &UiInteractionState,
    s: f32,
) -> Option<SdfRectInstance> {
    let mut caret_rect = None;
    if box_rect.width > 56 {
        let text_x = box_rect.x.saturating_add(32);
        let max_w = box_rect
            .x
            .saturating_add(box_rect.width)
            .saturating_sub(text_x)
            .saturating_sub(30);
        let text_px = 13.0 * s;
        let text_x_phys = scale_u32(text_x, s);
        let max_w_phys = scale_u32(max_w, s);
        let box_phys = scale_rect(box_rect, s);

        emit_omnibox_selection_gpu(
            scene,
            state,
            box_phys,
            text_x_phys,
            max_w_phys,
            text_px,
            palette,
            s,
        );

        let (display_text, display_color) = if state.omnibox.text.is_empty() {
            ("Search or enter address", palette.text_muted)
        } else {
            (state.omnibox.text.as_str(), palette.text)
        };
        emit_text_run_gpu(
            scene,
            DrawLayer::Chrome,
            shared_gpu,
            text_x_phys,
            centered_text_top_y(box_rect, 13.0, UiFont::Regular, s),
            max_w_phys,
            text_px,
            UiFont::Regular,
            display_color,
            display_text,
            s,
        );
        if state.omnibox.focused && interaction.caret_visible {
            let caret_byte = state.omnibox.input.caret().min(state.omnibox.text.len());
            let prefix = state
                .omnibox
                .text
                .get(..caret_byte)
                .unwrap_or(&state.omnibox.text);
            let caret_offset =
                measure_text_styled(text_px, UiFont::Regular, prefix).min(max_w_phys);
            let caret_h = (16.0 * s).round().max(10.0);
            let caret_y = box_phys.y as f32 + (box_phys.height as f32 - caret_h) * 0.5;
            caret_rect = Some(SdfRectInstance::rounded_rect(
                [
                    (text_x_phys.saturating_add(caret_offset)) as f32,
                    caret_y,
                    (1.5 * s).max(1.0),
                    caret_h,
                ],
                0.5,
                srgb_rgba_to_linear(accent),
            ));
        }
    }
    if layout.sidebar.is_none()
        && layout.profile_button.is_non_empty()
        && let Some(profile) = state.active_profile()
    {
        let prof = layout.profile_button;
        let badge_size = 24u32.min(prof.height.saturating_sub(6));
        let nx = prof.x.saturating_add(5 + badge_size + 8);
        let max_w = prof
            .x
            .saturating_add(prof.width)
            .saturating_sub(nx)
            .saturating_sub(22);
        emit_text_run_gpu(
            scene,
            DrawLayer::Chrome,
            shared_gpu,
            scale_u32(nx, s),
            centered_text_top_y(prof, 13.0, UiFont::SemiBold, s),
            scale_u32(max_w, s),
            13.0 * s,
            UiFont::SemiBold,
            palette.text,
            &profile.meta.display_name,
            s,
        );
    }
    caret_rect
}

fn emit_takeover_labels_gpu(
    scene: &mut SceneDrawList,
    shared_gpu: &GpuSharedContext,
    banner: PixelRect,
    palette: &ShellPalette,
    accent: [u8; 4],
    s: f32,
) {
    let bar = takeover_bar_rect(banner);
    if !bar.is_non_empty() {
        return;
    }
    let show_actions = bar.width >= 360 && bar.height >= 24;
    let actions = show_actions.then(|| takeover_action_rects(bar, s));
    let reserved_right = actions.map_or(20, |(act_rect, _, _)| {
        bar.x
            .saturating_add(bar.width)
            .saturating_sub(act_rect.x)
            .saturating_add(16)
    });
    let max_w = bar.width.saturating_sub(36 + reserved_right);
    emit_text_run_gpu(
        scene,
        DrawLayer::Chrome,
        shared_gpu,
        scale_u32(bar.x.saturating_add(34), s),
        centered_text_top_y(bar, 13.5, UiFont::SemiBold, s),
        scale_u32(max_w, s),
        13.5 * s,
        UiFont::SemiBold,
        accent,
        "Local assistant · Active",
        s,
    );
    if let Some((act_rect, pause_rect, take_rect)) = actions {
        for (rect, col, label) in [
            (take_rect, palette.on_accent, "Take over"),
            (pause_rect, accent, "Pause"),
            (act_rect, accent, "Activity"),
        ] {
            let px = 13.5 * s;
            let tw = measure_text_styled(px, UiFont::SemiBold, label) as f32;
            let lx = ((rect.x as f32 + rect.width as f32 * 0.5) * s - tw * 0.5)
                .round()
                .max(0.0) as u32;
            emit_text_run_gpu(
                scene,
                DrawLayer::Chrome,
                shared_gpu,
                lx,
                centered_text_top_y(rect, 13.5, UiFont::SemiBold, s),
                scale_u32(rect.width, s),
                px,
                UiFont::SemiBold,
                col,
                label,
                s,
            );
        }
    }
}
