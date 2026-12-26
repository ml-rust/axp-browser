//! GPU [`SceneDrawList`] (`DrawLayer::Overlay`) emitters for popovers, context menus,
//! find bar, command palette, profile switcher, modal dialogs, and toasts.

use crate::interaction::UiInteractionState;
use crate::model::ShellState;
use crate::shell::control_hit::{
    POPOVER_HEADER_H_PX, POPOVER_PAD_PX, POPOVER_ROW_H_PX, POPOVER_SEP_H_PX, active_popover_rect,
};
use crate::shell::font_vector::{UiFont, vertical_center_text_y};
use crate::shell::icons::{UiIcon, draw_icon};
use crate::shell::layout::{PixelRect, ShellHitTarget, ShellLayout};
use crate::shell::paint::ShellPalette;
use crate::shell::vector::{VectorPainter, scale_u32};
use crate::tokens::{ICON_STROKE_PX, POPOVER_RADIUS_PX, RADIUS_CONTROL_PX, RADIUS_PANEL_PX};

use super::context::GpuSharedContext;
use super::draw_list::{DrawLayer, SceneDrawList};
use super::scene_text::{emit_text_run_gpu, flush_vector_recorder_to_scene};

/// Emit all active floating overlays into `scene` (`DrawLayer::Overlay`).
#[allow(clippy::too_many_arguments)]
pub(crate) fn emit_overlays_gpu(
    scene: &mut SceneDrawList,
    shared_gpu: &GpuSharedContext,
    state: &ShellState,
    layout: &ShellLayout,
    palette: &ShellPalette,
    accent: [u8; 4],
    interaction: &UiInteractionState,
    s: f32,
) {
    if state.find_bar.open && layout.content.is_non_empty() {
        emit_find_bar_gpu(scene, shared_gpu, state, layout.content, palette, accent, s);
    }
    if state.command_palette.open && layout.content.is_non_empty() {
        emit_command_palette_gpu(
            scene,
            shared_gpu,
            state,
            layout.content,
            palette,
            accent,
            interaction,
            s,
        );
    }
    if layout.profile_switcher_popover.is_some() {
        emit_profile_switcher_gpu(
            scene,
            shared_gpu,
            state,
            layout,
            palette,
            accent,
            interaction,
            s,
        );
    }
    if state.context_menu.open {
        emit_context_menu_gpu(scene, shared_gpu, state, palette, accent, s);
    }
    if let Some(active_id) = state.popovers.active_id() {
        emit_active_popover_gpu(
            scene, shared_gpu, active_id, state, layout, palette, accent, s,
        );
    }
    if state.modal_dialog.is_open() {
        emit_modal_dialog_gpu(scene, shared_gpu, state, layout, palette, accent, s);
    }
    if let Some(toast) = state.toasts.active() {
        emit_toast_gpu(scene, shared_gpu, toast, layout, palette, accent, s);
    }
}

#[allow(clippy::too_many_arguments)]
fn emit_find_bar_gpu(
    scene: &mut SceneDrawList,
    shared_gpu: &GpuSharedContext,
    state: &ShellState,
    content: PixelRect,
    palette: &ShellPalette,
    accent: [u8; 4],
    s: f32,
) {
    let find_w = 300u32.min(content.width.saturating_sub(16));
    let rect = PixelRect {
        x: content
            .x
            .saturating_add(content.width.saturating_sub(find_w + 12)),
        y: content.y.saturating_add(8),
        width: find_w,
        height: 36,
    };
    let mut vp = VectorPainter::new_sdf_recorder(s);
    vp.draw_shadow_stack(rect, f64::from(RADIUS_PANEL_PX), 0.9);
    vp.fill_rounded_rect(rect, f64::from(RADIUS_PANEL_PX), palette.panel);
    vp.stroke_rounded_rect(rect, f64::from(RADIUS_PANEL_PX), 1.0, accent);
    draw_icon(
        &mut vp,
        UiIcon::Search,
        f64::from(rect.x.saturating_add(16)),
        f64::from(rect.y) + f64::from(rect.height) * 0.5,
        14.0,
        f64::from(ICON_STROKE_PX),
        palette.text_muted,
    );
    flush_vector_recorder_to_scene(vp, scene, DrawLayer::Overlay, shared_gpu, s);
    let label = if state.find_bar.query.is_empty() {
        "Find in page..."
    } else {
        state.find_bar.query.as_str()
    };
    let color = if state.find_bar.query.is_empty() {
        palette.text_muted
    } else {
        palette.text
    };
    let ty = vertical_center_text_y(
        scale_u32(rect.y, s),
        scale_u32(rect.height, s),
        13.0 * s,
        UiFont::Regular,
    );
    emit_text_run_gpu(
        scene,
        DrawLayer::Overlay,
        shared_gpu,
        scale_u32(rect.x.saturating_add(32), s),
        ty,
        scale_u32(rect.width.saturating_sub(44), s),
        13.0 * s,
        UiFont::Regular,
        color,
        label,
        s,
    );
}

fn command_palette_rects(
    content: PixelRect,
    visible_count: usize,
) -> (PixelRect, PixelRect, u32, u32, u32) {
    let (header_h, row_h, footer_h) = (44u32, 37u32, 36u32);
    let desired_h = 16 + header_h + (visible_count as u32) * row_h + footer_h;
    let pct_w = (content.width.saturating_mul(76) / 100).max(1);
    let w = 680u32
        .min(pct_w)
        .min(content.width.saturating_sub(16).max(1));
    let h = desired_h.min(content.height.saturating_sub(16).max(1));
    let card = PixelRect {
        x: content
            .x
            .saturating_add((content.width.saturating_sub(w)) / 2),
        y: content
            .y
            .saturating_add(12.min(content.height.saturating_sub(h))),
        width: w,
        height: h,
    };
    let search = PixelRect {
        x: card.x.saturating_add(8),
        y: card.y.saturating_add(8),
        width: card.width.saturating_sub(16),
        height: header_h.min(card.height.saturating_sub(16)),
    };
    let divider_y = search.y.saturating_add(search.height);
    let bottom_limit = card.y.saturating_add(card.height).saturating_sub(footer_h);
    (card, search, divider_y, row_h, bottom_limit)
}

#[allow(clippy::too_many_arguments)]
fn emit_command_palette_gpu(
    scene: &mut SceneDrawList,
    shared_gpu: &GpuSharedContext,
    state: &ShellState,
    content: PixelRect,
    palette: &ShellPalette,
    accent: [u8; 4],
    interaction: &UiInteractionState,
    s: f32,
) {
    let entries = state.command_palette.matching_entries(state);
    let visible_count = entries.len().min(6);
    let (card, search, divider_y, row_h, bottom_limit) =
        command_palette_rects(content, visible_count);
    let selected_idx = state
        .command_palette
        .selected_index
        .min(visible_count.saturating_sub(1));

    let mut vp = VectorPainter::new_sdf_recorder(s);
    let panel_r = f64::from(RADIUS_PANEL_PX);
    let row_r = f64::from(RADIUS_CONTROL_PX);
    vp.draw_shadow_stack(card, panel_r, 1.0);
    vp.fill_rounded_rect(
        card,
        panel_r,
        [
            palette.overlay_bg[0],
            palette.overlay_bg[1],
            palette.overlay_bg[2],
            255,
        ],
    );
    vp.stroke_rounded_rect(card, panel_r, 1.25, accent);
    draw_icon(
        &mut vp,
        UiIcon::Search,
        f64::from(search.x.saturating_add(14)),
        f64::from(search.y) + f64::from(search.height) * 0.5,
        16.0,
        f64::from(ICON_STROKE_PX),
        palette.text_muted,
    );
    vp.fill_rounded_rect(
        PixelRect {
            x: search.x,
            y: divider_y,
            width: search.width,
            height: 1,
        },
        0.0,
        palette.divider,
    );
    for idx in 0..visible_count {
        let ry = divider_y
            .saturating_add(4)
            .saturating_add((idx as u32) * row_h);
        if ry.saturating_add(row_h) > bottom_limit {
            break;
        }
        let rr = PixelRect {
            x: card.x.saturating_add(8),
            y: ry,
            width: card.width.saturating_sub(16),
            height: row_h.saturating_sub(2),
        };
        if interaction.press_slot.popover_row == Some(idx) {
            vp.fill_rounded_rect(rr, row_r, palette.press_bg);
        } else if idx == selected_idx {
            vp.fill_rounded_rect(rr, row_r, palette.tint);
            vp.stroke_rounded_rect(rr, row_r, 1.5, accent);
        } else if interaction.hover_slot.popover_row == Some(idx) {
            vp.fill_rounded_rect(rr, row_r, palette.hover_bg);
        }
    }
    flush_vector_recorder_to_scene(vp, scene, DrawLayer::Overlay, shared_gpu, s);
    emit_command_palette_labels_gpu(
        scene,
        shared_gpu,
        &state.command_palette.query,
        &entries[..visible_count],
        card,
        search,
        divider_y,
        row_h,
        bottom_limit,
        selected_idx,
        palette,
        accent,
        s,
    );
}

#[allow(clippy::too_many_arguments)]
fn emit_command_palette_labels_gpu(
    scene: &mut SceneDrawList,
    shared_gpu: &GpuSharedContext,
    query: &str,
    entries: &[crate::palette::PaletteEntry],
    card: PixelRect,
    search: PixelRect,
    divider_y: u32,
    row_h: u32,
    bottom_limit: u32,
    selected_idx: usize,
    palette: &ShellPalette,
    accent: [u8; 4],
    s: f32,
) {
    let q = if query.is_empty() {
        "Search commands or tabs..."
    } else {
        query
    };
    let q_col = if query.is_empty() {
        palette.text_muted
    } else {
        palette.text
    };
    let sy = vertical_center_text_y(
        scale_u32(search.y, s),
        scale_u32(search.height, s),
        13.5 * s,
        UiFont::Regular,
    );
    emit_text_run_gpu(
        scene,
        DrawLayer::Overlay,
        shared_gpu,
        scale_u32(search.x.saturating_add(30), s),
        sy,
        scale_u32(search.width.saturating_sub(40), s),
        13.5 * s,
        UiFont::Regular,
        q_col,
        q,
        s,
    );
    for (idx, entry) in entries.iter().enumerate() {
        let ry = divider_y
            .saturating_add(4)
            .saturating_add((idx as u32) * row_h);
        if ry.saturating_add(row_h) > bottom_limit {
            break;
        }
        let ty = vertical_center_text_y(
            scale_u32(ry, s),
            scale_u32(row_h, s),
            13.0 * s,
            UiFont::Regular,
        );
        let col = if idx == selected_idx {
            accent
        } else {
            palette.text
        };
        emit_text_run_gpu(
            scene,
            DrawLayer::Overlay,
            shared_gpu,
            scale_u32(card.x.saturating_add(18), s),
            ty,
            scale_u32(card.width.saturating_sub(36), s),
            13.0 * s,
            UiFont::Regular,
            col,
            &entry.label,
            s,
        );
    }
}

#[allow(clippy::too_many_arguments)]
fn emit_profile_switcher_gpu(
    scene: &mut SceneDrawList,
    shared_gpu: &GpuSharedContext,
    state: &ShellState,
    layout: &ShellLayout,
    palette: &ShellPalette,
    accent: [u8; 4],
    interaction: &UiInteractionState,
    s: f32,
) {
    let Some(popover) = layout.profile_switcher_popover else {
        return;
    };
    let filtered = state.filtered_profiles();
    let alpha = interaction.popover_alpha.clamp(0.0, 1.0);
    let mut vp = VectorPainter::new_sdf_recorder(s);
    vp.draw_backdrop_veil(layout.window_w, layout.window_h, alpha);
    vp.draw_shadow_stack(popover, f64::from(POPOVER_RADIUS_PX), alpha);
    vp.fill_rounded_rect(popover, f64::from(POPOVER_RADIUS_PX), palette.omnibox_bg);
    vp.stroke_rounded_rect(popover, f64::from(POPOVER_RADIUS_PX), 1.0, palette.divider);
    for (pid, rect) in &layout.profile_switcher_rows {
        let is_active = state.active_profile_id == *pid;
        let target = ShellHitTarget::ProfileSwitcherItem(pid.clone());
        if interaction.is_pressed(&target) {
            vp.fill_rounded_rect(*rect, 8.0, palette.press_bg);
        } else if is_active || interaction.is_hovered(&target) {
            vp.fill_rounded_rect(*rect, 8.0, palette.hover_bg);
        }
        if is_active {
            draw_icon(
                &mut vp,
                UiIcon::Check,
                f64::from(rect.x.saturating_add(rect.width).saturating_sub(18)),
                f64::from(rect.y) + f64::from(rect.height) * 0.5,
                13.0,
                1.75,
                accent,
            );
        }
    }
    flush_vector_recorder_to_scene(vp, scene, DrawLayer::Overlay, shared_gpu, s);
    for (pid, rect) in &layout.profile_switcher_rows {
        if let Some(meta) = filtered.iter().find(|m| m.id == *pid) {
            let ty = vertical_center_text_y(
                scale_u32(rect.y, s),
                scale_u32(rect.height, s),
                13.0 * s,
                UiFont::Medium,
            );
            emit_text_run_gpu(
                scene,
                DrawLayer::Overlay,
                shared_gpu,
                scale_u32(rect.x.saturating_add(16), s),
                ty,
                scale_u32(rect.width.saturating_sub(40), s),
                13.0 * s,
                UiFont::Medium,
                palette.text,
                &meta.display_name,
                s,
            );
        }
    }
}

fn emit_context_menu_gpu(
    scene: &mut SceneDrawList,
    shared_gpu: &GpuSharedContext,
    state: &ShellState,
    palette: &ShellPalette,
    accent: [u8; 4],
    s: f32,
) {
    let menu = &state.context_menu;
    let Some(bounds) = menu.menu_rect() else {
        return;
    };
    let mut vp = VectorPainter::new_sdf_recorder(s);
    vp.draw_shadow_stack(bounds, f64::from(POPOVER_RADIUS_PX), 1.0);
    vp.fill_rounded_rect(bounds, f64::from(POPOVER_RADIUS_PX), palette.panel);
    vp.stroke_rounded_rect(bounds, f64::from(POPOVER_RADIUS_PX), 1.0, palette.divider);
    for idx in 0..menu.items.len() {
        if let Some(rr) = menu.item_rect(idx)
            && (menu.hovered_index == Some(idx) || menu.pressed_index == Some(idx))
        {
            vp.fill_rounded_rect(rr, f64::from(RADIUS_CONTROL_PX), palette.hover_bg);
        }
    }
    flush_vector_recorder_to_scene(vp, scene, DrawLayer::Overlay, shared_gpu, s);
    for (idx, item) in menu.items.iter().enumerate() {
        if let Some(rr) = menu.item_rect(idx) {
            let ty = vertical_center_text_y(
                scale_u32(rr.y, s),
                scale_u32(rr.height, s),
                13.0 * s,
                UiFont::Regular,
            );
            let col = if menu.pressed_index == Some(idx) {
                accent
            } else {
                palette.text
            };
            emit_text_run_gpu(
                scene,
                DrawLayer::Overlay,
                shared_gpu,
                scale_u32(rr.x.saturating_add(12), s),
                ty,
                scale_u32(rr.width.saturating_sub(24), s),
                13.0 * s,
                UiFont::Regular,
                col,
                item.label(),
                s,
            );
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn emit_active_popover_gpu(
    scene: &mut SceneDrawList,
    shared_gpu: &GpuSharedContext,
    active_id: &str,
    state: &ShellState,
    layout: &ShellLayout,
    palette: &ShellPalette,
    accent: [u8; 4],
    s: f32,
) {
    let Some(spec) = crate::popovers::menu_spec(active_id) else {
        return;
    };
    let Some(rect) = active_popover_rect(active_id, layout) else {
        return;
    };
    let header_h = if spec.title.is_empty() || spec.id == "tooltip" {
        0
    } else {
        POPOVER_HEADER_H_PX
    };
    let inner_x = rect.x.saturating_add(POPOVER_PAD_PX);
    let inner_w = rect.width.saturating_sub(POPOVER_PAD_PX.saturating_mul(2));
    let mut vp = VectorPainter::new_sdf_recorder(s);
    vp.draw_shadow_stack(rect, f64::from(POPOVER_RADIUS_PX), 1.0);
    vp.fill_rounded_rect(rect, f64::from(POPOVER_RADIUS_PX), palette.panel);
    vp.stroke_rounded_rect(rect, f64::from(POPOVER_RADIUS_PX), 1.0, palette.divider);

    let selected = state.popovers.selected_idx();
    let mut cy = rect
        .y
        .saturating_add(POPOVER_PAD_PX)
        .saturating_add(header_h);
    let mut labels: Vec<(PixelRect, &str, bool)> = Vec::new();
    for (idx, row) in spec.rows.iter().enumerate() {
        match *row {
            crate::popovers::MenuRowKind::Action { label, .. } => {
                let rr = PixelRect {
                    x: inner_x,
                    y: cy,
                    width: inner_w,
                    height: POPOVER_ROW_H_PX,
                };
                let is_sel = selected == idx;
                if is_sel {
                    vp.fill_rounded_rect(rr, f64::from(RADIUS_CONTROL_PX), palette.tint);
                }
                labels.push((rr, label, is_sel));
                cy = cy.saturating_add(POPOVER_ROW_H_PX);
            }
            crate::popovers::MenuRowKind::Separator => {
                vp.fill_rounded_rect(
                    PixelRect {
                        x: inner_x,
                        y: cy.saturating_add(4),
                        width: inner_w,
                        height: 1,
                    },
                    0.0,
                    palette.divider,
                );
                cy = cy.saturating_add(POPOVER_SEP_H_PX);
            }
        }
    }
    flush_vector_recorder_to_scene(vp, scene, DrawLayer::Overlay, shared_gpu, s);
    if header_h > 0 {
        let hy = vertical_center_text_y(
            scale_u32(rect.y.saturating_add(POPOVER_PAD_PX), s),
            scale_u32(header_h, s),
            12.5 * s,
            UiFont::SemiBold,
        );
        emit_text_run_gpu(
            scene,
            DrawLayer::Overlay,
            shared_gpu,
            scale_u32(inner_x.saturating_add(10), s),
            hy,
            scale_u32(inner_w.saturating_sub(20), s),
            12.5 * s,
            UiFont::SemiBold,
            palette.text_muted,
            spec.title,
            s,
        );
    }
    for (rr, label, is_sel) in labels {
        let ty = vertical_center_text_y(
            scale_u32(rr.y, s),
            scale_u32(rr.height, s),
            13.0 * s,
            UiFont::Regular,
        );
        emit_text_run_gpu(
            scene,
            DrawLayer::Overlay,
            shared_gpu,
            scale_u32(rr.x.saturating_add(10), s),
            ty,
            scale_u32(rr.width.saturating_sub(20), s),
            13.0 * s,
            UiFont::Regular,
            if is_sel { accent } else { palette.text },
            label,
            s,
        );
    }
}

fn emit_modal_dialog_gpu(
    scene: &mut SceneDrawList,
    shared_gpu: &GpuSharedContext,
    state: &ShellState,
    layout: &ShellLayout,
    palette: &ShellPalette,
    accent: [u8; 4],
    s: f32,
) {
    let Some(id) = state.modal_dialog.active_id() else {
        return;
    };
    let Some(spec) = crate::dialog_specs::dialog_spec(id) else {
        return;
    };
    let vp_rect = PixelRect {
        x: 0,
        y: 0,
        width: layout.window_w,
        height: layout.window_h,
    };
    let dlg = crate::dialogs::compute_dialog_layout(
        vp_rect,
        &spec,
        state.modal_dialog.effective_safety(&spec),
    );
    let mut vp = VectorPainter::new_sdf_recorder(s);
    vp.draw_backdrop_veil(layout.window_w, layout.window_h, 1.0);
    vp.draw_shadow_stack(dlg.card, f64::from(RADIUS_PANEL_PX), 1.0);
    vp.fill_rounded_rect(dlg.card, f64::from(RADIUS_PANEL_PX), palette.panel);
    vp.stroke_rounded_rect(dlg.card, f64::from(RADIUS_PANEL_PX), 1.0, palette.divider);
    vp.fill_rounded_rect(dlg.cancel_btn, f64::from(RADIUS_CONTROL_PX), palette.raised);
    vp.fill_rounded_rect(dlg.primary_btn, f64::from(RADIUS_CONTROL_PX), accent);
    flush_vector_recorder_to_scene(vp, scene, DrawLayer::Overlay, shared_gpu, s);

    emit_text_run_gpu(
        scene,
        DrawLayer::Overlay,
        shared_gpu,
        scale_u32(dlg.card.x.saturating_add(20), s),
        scale_u32(dlg.card.y.saturating_add(18), s),
        scale_u32(dlg.card.width.saturating_sub(40), s),
        16.0 * s,
        UiFont::SemiBold,
        palette.text,
        spec.title,
        s,
    );
    let cy = vertical_center_text_y(
        scale_u32(dlg.cancel_btn.y, s),
        scale_u32(dlg.cancel_btn.height, s),
        13.0 * s,
        UiFont::Medium,
    );
    emit_text_run_gpu(
        scene,
        DrawLayer::Overlay,
        shared_gpu,
        scale_u32(dlg.cancel_btn.x.saturating_add(12), s),
        cy,
        scale_u32(dlg.cancel_btn.width.saturating_sub(24), s),
        13.0 * s,
        UiFont::Medium,
        palette.text,
        crate::dialogs::CANCEL_LABEL,
        s,
    );
    let py = vertical_center_text_y(
        scale_u32(dlg.primary_btn.y, s),
        scale_u32(dlg.primary_btn.height, s),
        13.0 * s,
        UiFont::SemiBold,
    );
    emit_text_run_gpu(
        scene,
        DrawLayer::Overlay,
        shared_gpu,
        scale_u32(dlg.primary_btn.x.saturating_add(12), s),
        py,
        scale_u32(dlg.primary_btn.width.saturating_sub(24), s),
        13.0 * s,
        UiFont::SemiBold,
        palette.on_accent,
        spec.primary_label,
        s,
    );
}

fn emit_toast_gpu(
    scene: &mut SceneDrawList,
    shared_gpu: &GpuSharedContext,
    toast: &crate::exceptions::ToastItem,
    layout: &ShellLayout,
    palette: &ShellPalette,
    accent: [u8; 4],
    s: f32,
) {
    let w = 360u32.min(layout.window_w.saturating_sub(32));
    let h = 44u32;
    let rect = PixelRect {
        x: layout.window_w.saturating_sub(w).saturating_sub(16),
        y: layout.window_h.saturating_sub(h).saturating_sub(16),
        width: w,
        height: h,
    };
    let mut vp = VectorPainter::new_sdf_recorder(s);
    vp.draw_shadow_stack(rect, f64::from(RADIUS_PANEL_PX), 0.9);
    vp.fill_rounded_rect(rect, f64::from(RADIUS_PANEL_PX), palette.panel);
    vp.stroke_rounded_rect(rect, f64::from(RADIUS_PANEL_PX), 1.0, accent);
    flush_vector_recorder_to_scene(vp, scene, DrawLayer::Overlay, shared_gpu, s);
    let ty = vertical_center_text_y(
        scale_u32(rect.y, s),
        scale_u32(rect.height, s),
        13.0 * s,
        UiFont::Regular,
    );
    emit_text_run_gpu(
        scene,
        DrawLayer::Overlay,
        shared_gpu,
        scale_u32(rect.x.saturating_add(14), s),
        ty,
        scale_u32(rect.width.saturating_sub(28), s),
        13.0 * s,
        UiFont::Regular,
        palette.text,
        &toast.message,
        s,
    );
}
