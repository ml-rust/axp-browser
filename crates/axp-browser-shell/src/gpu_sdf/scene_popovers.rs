//! GPU [`SceneDrawList`] (`DrawLayer::Overlay`) emitters for active popover menus and modal dialogs.

use crate::interaction::UiInteractionState;
use crate::model::ShellState;
use crate::popovers::{DynamicMenuRowKind, DynamicMenuSpec};
use crate::shell::control_hit::{
    POPOVER_HEADER_H_PX, POPOVER_PAD_PX, POPOVER_ROW_H_PX, POPOVER_SEP_H_PX,
    active_popover_rect_for_state,
};
use crate::shell::font_vector::{UiFont, measure_text_styled, vertical_center_text_y};
use crate::shell::icons::{UiIcon, draw_icon};
use crate::shell::layout::{PixelRect, ShellLayout};
use crate::shell::paint::ShellPalette;
use crate::shell::vector::{VectorPainter, scale_u32};
use crate::tokens::{ICON_STROKE_PX, POPOVER_RADIUS_PX, RADIUS_CONTROL_PX, RADIUS_PANEL_PX};

use super::context::GpuSharedContext;
use super::draw_list::{DrawLayer, SceneDrawList};
use super::scene_text::{
    emit_text_run_gpu, emit_text_run_gpu_clipped, flush_vector_recorder_to_scene,
    flush_vector_recorder_to_scene_clipped,
};

/// Visual highlight state for one popover menu row.
#[derive(Clone, Copy, PartialEq, Eq)]
enum PopoverRowState {
    Normal,
    Hovered,
    Pressed,
    KeyboardSelected,
}

fn popover_row_state(
    idx: usize,
    selected: usize,
    interaction: &UiInteractionState,
) -> PopoverRowState {
    if interaction.press_slot.popover_row == Some(idx) {
        PopoverRowState::Pressed
    } else if interaction.hover_slot.popover_row == Some(idx) {
        PopoverRowState::Hovered
    } else if interaction.hover_slot.popover_row.is_none()
        && interaction.press_slot.popover_row.is_none()
        && selected == idx
    {
        PopoverRowState::KeyboardSelected
    } else {
        PopoverRowState::Normal
    }
}

/// Emit the active popover menu (background, row icons, chevrons, labels, shortcuts) into `scene`.
#[allow(clippy::too_many_arguments)]
pub(super) fn emit_active_popover_gpu(
    scene: &mut SceneDrawList,
    shared_gpu: &GpuSharedContext,
    active_id: &str,
    state: &ShellState,
    layout: &ShellLayout,
    palette: &ShellPalette,
    accent: [u8; 4],
    interaction: &UiInteractionState,
    s: f32,
) {
    let Some(spec) = crate::popovers::menu_spec_for_state(active_id, state) else {
        return;
    };
    let Some(rect) = active_popover_rect_for_state(active_id, state, layout) else {
        return;
    };
    let header_h = if spec.title.is_empty() || spec.id == "tooltip" {
        0
    } else {
        POPOVER_HEADER_H_PX
    };
    let inner_x = rect.x.saturating_add(POPOVER_PAD_PX);
    let inner_w = rect.width.saturating_sub(POPOVER_PAD_PX.saturating_mul(2));
    let is_switcher = matches!(spec.id, "profile" | "space");
    let rect_bottom = rect.y.saturating_add(rect.height);
    let clip_phys = [
        scale_u32(rect.x, s) as f32,
        scale_u32(rect.y, s) as f32,
        scale_u32(rect.width, s) as f32,
        scale_u32(rect.height, s) as f32,
    ];

    let mut frame_vp = VectorPainter::new_sdf_recorder(s);
    frame_vp.draw_shadow_stack(rect, f64::from(POPOVER_RADIUS_PX), 1.0);
    frame_vp.fill_rounded_rect(rect, f64::from(POPOVER_RADIUS_PX), palette.panel);
    frame_vp.stroke_rounded_rect(rect, f64::from(POPOVER_RADIUS_PX), 1.0, palette.divider);
    flush_vector_recorder_to_scene(frame_vp, scene, DrawLayer::Overlay, shared_gpu, s);

    let mut rows_vp = VectorPainter::new_sdf_recorder(s);
    let selected = state.popovers.selected_idx();
    let mut cy = rect
        .y
        .saturating_add(POPOVER_PAD_PX)
        .saturating_add(header_h);
    for (idx, row) in spec.rows.iter().enumerate() {
        if cy >= rect_bottom {
            break;
        }
        match row {
            DynamicMenuRowKind::Action { icon, submenu, .. } => {
                let rr = PixelRect {
                    x: inner_x,
                    y: cy,
                    width: inner_w,
                    height: POPOVER_ROW_H_PX,
                };
                emit_popover_action_row_gpu(
                    &mut rows_vp,
                    rr,
                    *icon,
                    *submenu,
                    popover_row_state(idx, selected, interaction),
                    is_switcher,
                    palette,
                    accent,
                );
                cy = cy.saturating_add(POPOVER_ROW_H_PX);
            }
            DynamicMenuRowKind::Separator => {
                rows_vp.fill_rounded_rect(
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
    flush_vector_recorder_to_scene_clipped(
        rows_vp,
        scene,
        DrawLayer::Overlay,
        shared_gpu,
        s,
        clip_phys,
    );
    emit_popover_labels_gpu(
        scene,
        shared_gpu,
        rect,
        clip_phys,
        header_h,
        &spec,
        selected,
        interaction,
        is_switcher,
        palette,
        accent,
        s,
    );
}

#[allow(clippy::too_many_arguments)]
fn emit_popover_action_row_gpu(
    vp: &mut VectorPainter,
    rr: PixelRect,
    icon: UiIcon,
    submenu: bool,
    row_state: PopoverRowState,
    is_switcher: bool,
    palette: &ShellPalette,
    accent: [u8; 4],
) {
    let row_cy = f64::from(rr.y) + f64::from(rr.height) * 0.5;
    let highlighted = row_state != PopoverRowState::Normal;
    match row_state {
        PopoverRowState::Pressed => {
            vp.fill_rounded_rect(rr, f64::from(RADIUS_CONTROL_PX), palette.press_bg);
        }
        PopoverRowState::Hovered => {
            let fill = if is_switcher {
                palette.tint
            } else {
                palette.hover_bg
            };
            vp.fill_rounded_rect(rr, f64::from(RADIUS_CONTROL_PX), fill);
        }
        PopoverRowState::KeyboardSelected => {
            let fill = if is_switcher {
                palette.tint
            } else {
                palette.hover_bg
            };
            vp.fill_rounded_rect(rr, f64::from(RADIUS_CONTROL_PX), fill);
            vp.stroke_rounded_rect(rr, f64::from(RADIUS_CONTROL_PX), 1.5, accent);
        }
        PopoverRowState::Normal => {}
    }
    let fg = if highlighted {
        if is_switcher { accent } else { palette.text }
    } else {
        palette.text_muted
    };
    let icon_col = if highlighted && is_switcher {
        accent
    } else if highlighted {
        palette.text
    } else {
        palette.text_muted
    };
    draw_icon(
        vp,
        icon,
        f64::from(rr.x.saturating_add(18)),
        row_cy,
        16.0,
        f64::from(ICON_STROKE_PX),
        icon_col,
    );
    if submenu {
        draw_icon(
            vp,
            UiIcon::ChevronRight,
            f64::from(rr.x.saturating_add(rr.width).saturating_sub(14)),
            row_cy,
            15.0,
            f64::from(ICON_STROKE_PX),
            fg,
        );
    }
}

#[allow(clippy::too_many_arguments)]
fn emit_popover_labels_gpu(
    scene: &mut SceneDrawList,
    shared_gpu: &GpuSharedContext,
    rect: PixelRect,
    clip_phys: [f32; 4],
    header_h: u32,
    spec: &DynamicMenuSpec,
    selected: usize,
    interaction: &UiInteractionState,
    is_switcher: bool,
    palette: &ShellPalette,
    accent: [u8; 4],
    s: f32,
) {
    let inner_x = rect.x.saturating_add(POPOVER_PAD_PX);
    let inner_w = rect.width.saturating_sub(POPOVER_PAD_PX.saturating_mul(2));
    let rect_bottom = rect.y.saturating_add(rect.height);
    if header_h > 0 {
        let hy = vertical_center_text_y(
            scale_u32(rect.y.saturating_add(POPOVER_PAD_PX), s),
            scale_u32(header_h, s),
            13.5 * s,
            UiFont::Bold,
        );
        emit_text_run_gpu_clipped(
            scene,
            DrawLayer::Overlay,
            shared_gpu,
            scale_u32(rect.x.saturating_add(14), s),
            hy,
            scale_u32(rect.width.saturating_sub(28), s),
            13.5 * s,
            UiFont::Bold,
            palette.text,
            &spec.title,
            s,
            clip_phys,
        );
    }
    let mut cy = rect
        .y
        .saturating_add(POPOVER_PAD_PX)
        .saturating_add(header_h);
    for (idx, row) in spec.rows.iter().enumerate() {
        if cy >= rect_bottom {
            break;
        }
        let DynamicMenuRowKind::Action {
            label,
            shortcut,
            submenu,
            ..
        } = row
        else {
            cy = cy.saturating_add(POPOVER_SEP_H_PX);
            continue;
        };
        let is_sel = popover_row_state(idx, selected, interaction) != PopoverRowState::Normal;
        let row_y_phys = scale_u32(cy, s);
        let row_h_phys = scale_u32(POPOVER_ROW_H_PX, s);
        let sc_w_opt = shortcut
            .as_deref()
            .map(|sc| measure_text_styled(11.5, UiFont::Mono, sc));
        let trail_reserve = if *submenu { 24u32 } else { 12u32 }
            .saturating_add(sc_w_opt.map_or(0, |w| w.saturating_add(16)));
        let ty = vertical_center_text_y(row_y_phys, row_h_phys, 13.0 * s, UiFont::Regular);
        emit_text_run_gpu_clipped(
            scene,
            DrawLayer::Overlay,
            shared_gpu,
            scale_u32(inner_x.saturating_add(36), s),
            ty,
            scale_u32(inner_w.saturating_sub(36).saturating_sub(trail_reserve), s),
            13.0 * s,
            UiFont::Regular,
            if is_switcher && is_sel {
                accent
            } else {
                palette.text
            },
            label,
            s,
            clip_phys,
        );
        if let (Some(sc), Some(sc_w)) = (shortcut.as_deref(), sc_w_opt) {
            let sc_x = inner_x
                .saturating_add(inner_w)
                .saturating_sub(12)
                .saturating_sub(sc_w);
            let sc_y = vertical_center_text_y(row_y_phys, row_h_phys, 11.5 * s, UiFont::Mono);
            emit_text_run_gpu_clipped(
                scene,
                DrawLayer::Overlay,
                shared_gpu,
                scale_u32(sc_x, s),
                sc_y,
                scale_u32(sc_w.saturating_add(4), s),
                11.5 * s,
                UiFont::Mono,
                palette.text_muted,
                sc,
                s,
                clip_phys,
            );
        }
        cy = cy.saturating_add(POPOVER_ROW_H_PX);
    }
}

/// Emit the active modal dialog (scrim, card, title, body, editable fields, and buttons) into `scene`.
#[allow(clippy::too_many_arguments)]
pub(super) fn emit_modal_dialog_gpu(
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
    let Some(spec) = crate::dialogs::dialog_spec_for_state(id, state) else {
        return;
    };
    let Some(base_spec) = crate::dialog_specs::dialog_spec(id) else {
        return;
    };
    let safety = state.modal_dialog.effective_safety(&base_spec);
    let vp_rect = PixelRect {
        x: 0,
        y: 0,
        width: layout.window_w,
        height: layout.window_h,
    };
    let dlg = crate::dialogs::compute_dynamic_dialog_layout(vp_rect, &spec, safety);
    let focused = state.modal_dialog.focused_index();
    let mut vp = VectorPainter::new_sdf_recorder(s);
    vp.draw_backdrop_veil(layout.window_w, layout.window_h, 1.0);
    vp.draw_shadow_stack(dlg.card, f64::from(RADIUS_PANEL_PX), 1.0);
    vp.fill_rounded_rect(dlg.card, f64::from(RADIUS_PANEL_PX), palette.panel);
    vp.stroke_rounded_rect(dlg.card, f64::from(RADIUS_PANEL_PX), 1.0, palette.divider);
    emit_modal_field_boxes_gpu(&mut vp, &dlg, &spec.fields, state, focused, palette, accent);
    vp.fill_rounded_rect(dlg.cancel_btn, f64::from(RADIUS_CONTROL_PX), palette.raised);
    if focused == spec.fields.len() {
        vp.stroke_rounded_rect(dlg.cancel_btn, f64::from(RADIUS_CONTROL_PX), 1.5, accent);
    }
    vp.fill_rounded_rect(dlg.primary_btn, f64::from(RADIUS_CONTROL_PX), accent);
    if focused == spec.fields.len() + 1 {
        vp.stroke_rounded_rect(
            dlg.primary_btn,
            f64::from(RADIUS_CONTROL_PX),
            2.0,
            palette.text,
        );
    }
    flush_vector_recorder_to_scene(vp, scene, DrawLayer::Overlay, shared_gpu, s);
    emit_modal_header_and_buttons_gpu(scene, shared_gpu, &dlg, &spec, palette, s);
    emit_modal_fields_text_gpu(scene, shared_gpu, &dlg, &spec, state, palette, s);
}

fn emit_modal_field_boxes_gpu(
    vp: &mut VectorPainter,
    dlg: &crate::dialogs::DialogLayout,
    fields: &[crate::dialogs::DynamicDialogField],
    state: &ShellState,
    focused: usize,
    palette: &ShellPalette,
    accent: [u8; 4],
) {
    use crate::dialogs::{
        DialogFieldKind, FIELD_INPUT_H_PX, FIELD_LABEL_H_PX, FIELD_ROW_GAP_PX, TOGGLE_ROW_H_PX,
        field_row_height,
    };
    let mut y = dlg.fields_y;
    for (idx, field) in fields.iter().enumerate() {
        let cur_val = state
            .modal_dialog
            .field_value(idx)
            .unwrap_or(field.value.as_str());
        if field.kind == DialogFieldKind::Toggle {
            let cb = PixelRect {
                x: dlg.inner_x,
                y: y.saturating_add(TOGGLE_ROW_H_PX.saturating_sub(16) / 2),
                width: 16,
                height: 16,
            };
            if cur_val == "true" {
                vp.fill_rounded_rect(cb, 4.0, accent);
                draw_icon(
                    vp,
                    UiIcon::Check,
                    f64::from(cb.x) + 8.0,
                    f64::from(cb.y) + 8.0,
                    11.0,
                    f64::from(ICON_STROKE_PX),
                    palette.on_accent,
                );
            } else {
                vp.fill_rounded_rect(cb, 4.0, palette.input_bg);
                vp.stroke_rounded_rect(cb, 4.0, 1.25, palette.divider);
            }
            if idx == focused {
                vp.stroke_rounded_rect(
                    PixelRect {
                        x: cb.x.saturating_sub(2),
                        y: cb.y.saturating_sub(2),
                        width: cb.width.saturating_add(4),
                        height: cb.height.saturating_add(4),
                    },
                    6.0,
                    1.5,
                    accent,
                );
            }
        } else {
            let input_rect = PixelRect {
                x: dlg.inner_x,
                y: y.saturating_add(FIELD_LABEL_H_PX),
                width: dlg.inner_w,
                height: FIELD_INPUT_H_PX,
            };
            vp.fill_rounded_rect(input_rect, f64::from(RADIUS_CONTROL_PX), palette.input_bg);
            let (sw, col) = if idx == focused {
                (2.0, accent)
            } else {
                (1.0, palette.divider)
            };
            vp.stroke_rounded_rect(input_rect, f64::from(RADIUS_CONTROL_PX), sw, col);
            if field.kind == DialogFieldKind::Select {
                draw_icon(
                    vp,
                    UiIcon::ChevronDown,
                    f64::from(input_rect.x.saturating_add(input_rect.width)) - 18.0,
                    f64::from(input_rect.y) + f64::from(input_rect.height) * 0.5,
                    14.0,
                    f64::from(ICON_STROKE_PX),
                    palette.text_muted,
                );
            }
        }
        y = y
            .saturating_add(field_row_height(field.kind))
            .saturating_add(FIELD_ROW_GAP_PX);
    }
}

fn emit_modal_header_and_buttons_gpu(
    scene: &mut SceneDrawList,
    shared_gpu: &GpuSharedContext,
    dlg: &crate::dialogs::DialogLayout,
    spec: &crate::dialogs::DynamicDialogSpec,
    palette: &ShellPalette,
    s: f32,
) {
    use crate::dialogs::{BODY_FONT_PX, BODY_LINE_H_PX};
    emit_text_run_gpu(
        scene,
        DrawLayer::Overlay,
        shared_gpu,
        scale_u32(dlg.inner_x, s),
        scale_u32(dlg.title_y, s),
        scale_u32(dlg.inner_w, s),
        18.0 * s,
        UiFont::Bold,
        palette.text,
        &spec.title,
        s,
    );
    for (idx, line) in dlg.body_lines.iter().enumerate() {
        let by = dlg
            .body_y
            .saturating_add((idx as u32).saturating_mul(BODY_LINE_H_PX));
        emit_text_run_gpu(
            scene,
            DrawLayer::Overlay,
            shared_gpu,
            scale_u32(dlg.inner_x, s),
            scale_u32(by, s),
            scale_u32(dlg.inner_w, s),
            BODY_FONT_PX * s,
            UiFont::Regular,
            palette.text_muted,
            line,
            s,
        );
    }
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
        &spec.cancel_label,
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
        &spec.primary_label,
        s,
    );
}

fn emit_modal_fields_text_gpu(
    scene: &mut SceneDrawList,
    shared_gpu: &GpuSharedContext,
    dlg: &crate::dialogs::DialogLayout,
    spec: &crate::dialogs::DynamicDialogSpec,
    state: &ShellState,
    palette: &ShellPalette,
    s: f32,
) {
    use crate::dialogs::{
        DialogFieldKind, FIELD_INPUT_H_PX, FIELD_LABEL_H_PX, FIELD_ROW_GAP_PX, TOGGLE_ROW_H_PX,
        field_row_height,
    };
    let mut fy = dlg.fields_y;
    for (idx, field) in spec.fields.iter().enumerate() {
        let cur_val = state
            .modal_dialog
            .field_value(idx)
            .unwrap_or(field.value.as_str());
        if field.kind == DialogFieldKind::Toggle {
            let ty = vertical_center_text_y(
                scale_u32(fy, s),
                scale_u32(TOGGLE_ROW_H_PX, s),
                13.5 * s,
                UiFont::Regular,
            );
            emit_text_run_gpu(
                scene,
                DrawLayer::Overlay,
                shared_gpu,
                scale_u32(dlg.inner_x.saturating_add(28), s),
                ty,
                scale_u32(dlg.inner_w.saturating_sub(28), s),
                13.5 * s,
                UiFont::Regular,
                palette.text,
                &field.label,
                s,
            );
        } else {
            emit_text_run_gpu(
                scene,
                DrawLayer::Overlay,
                shared_gpu,
                scale_u32(dlg.inner_x, s),
                scale_u32(fy, s),
                scale_u32(dlg.inner_w, s),
                12.5 * s,
                UiFont::Medium,
                palette.text_muted,
                &field.label,
                s,
            );
            let display = if field.kind == DialogFieldKind::Password {
                "•".repeat(cur_val.chars().count())
            } else {
                cur_val.to_owned()
            };
            let trail = if field.kind == DialogFieldKind::Select {
                34
            } else {
                12
            };
            let vy = vertical_center_text_y(
                scale_u32(fy.saturating_add(FIELD_LABEL_H_PX), s),
                scale_u32(FIELD_INPUT_H_PX, s),
                13.5 * s,
                UiFont::Regular,
            );
            emit_text_run_gpu(
                scene,
                DrawLayer::Overlay,
                shared_gpu,
                scale_u32(dlg.inner_x.saturating_add(12), s),
                vy,
                scale_u32(dlg.inner_w.saturating_sub(12 + trail), s),
                13.5 * s,
                UiFont::Regular,
                palette.text,
                &display,
                s,
            );
        }
        fy = fy
            .saturating_add(field_row_height(field.kind))
            .saturating_add(FIELD_ROW_GAP_PX);
    }
}
