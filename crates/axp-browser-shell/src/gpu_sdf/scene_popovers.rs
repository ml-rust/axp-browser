//! GPU [`SceneDrawList`] (`DrawLayer::Overlay`) emitter for active popover menus.

use crate::model::ShellState;
use crate::popovers::{MenuRowKind, MenuSpec};
use crate::shell::control_hit::{
    POPOVER_HEADER_H_PX, POPOVER_PAD_PX, POPOVER_ROW_H_PX, POPOVER_SEP_H_PX, active_popover_rect,
};
use crate::shell::font_vector::{UiFont, measure_text_styled, vertical_center_text_y};
use crate::shell::icons::{UiIcon, draw_icon};
use crate::shell::layout::{PixelRect, ShellLayout};
use crate::shell::paint::ShellPalette;
use crate::shell::vector::{VectorPainter, scale_u32};
use crate::tokens::{ICON_STROKE_PX, POPOVER_RADIUS_PX, RADIUS_CONTROL_PX};

use super::context::GpuSharedContext;
use super::draw_list::{DrawLayer, SceneDrawList};
use super::scene_text::{emit_text_run_gpu, flush_vector_recorder_to_scene};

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
    let is_switcher = matches!(spec.id, "profile" | "space");
    let mut vp = VectorPainter::new_sdf_recorder(s);
    vp.draw_shadow_stack(rect, f64::from(POPOVER_RADIUS_PX), 1.0);
    vp.fill_rounded_rect(rect, f64::from(POPOVER_RADIUS_PX), palette.panel);
    vp.stroke_rounded_rect(rect, f64::from(POPOVER_RADIUS_PX), 1.0, palette.divider);

    let selected = state.popovers.selected_idx();
    let mut cy = rect
        .y
        .saturating_add(POPOVER_PAD_PX)
        .saturating_add(header_h);
    for (idx, row) in spec.rows.iter().enumerate() {
        match *row {
            MenuRowKind::Action { icon, submenu, .. } => {
                let rr = PixelRect {
                    x: inner_x,
                    y: cy,
                    width: inner_w,
                    height: POPOVER_ROW_H_PX,
                };
                emit_popover_action_row_gpu(
                    &mut vp,
                    rr,
                    icon,
                    submenu,
                    selected == idx,
                    is_switcher,
                    palette,
                    accent,
                );
                cy = cy.saturating_add(POPOVER_ROW_H_PX);
            }
            MenuRowKind::Separator => {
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
    emit_popover_labels_gpu(
        scene,
        shared_gpu,
        rect,
        header_h,
        &spec,
        selected,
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
    is_sel: bool,
    is_switcher: bool,
    palette: &ShellPalette,
    accent: [u8; 4],
) {
    let row_cy = f64::from(rr.y) + f64::from(rr.height) * 0.5;
    let fg = if is_sel {
        let fill = if is_switcher {
            palette.tint
        } else {
            palette.panel
        };
        vp.fill_rounded_rect(rr, f64::from(RADIUS_CONTROL_PX), fill);
        vp.stroke_rounded_rect(rr, f64::from(RADIUS_CONTROL_PX), 1.5, accent);
        if is_switcher { accent } else { palette.text }
    } else {
        palette.text_muted
    };
    let icon_col = if is_sel && is_switcher {
        accent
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
    header_h: u32,
    spec: &MenuSpec,
    selected: usize,
    is_switcher: bool,
    palette: &ShellPalette,
    accent: [u8; 4],
    s: f32,
) {
    let inner_x = rect.x.saturating_add(POPOVER_PAD_PX);
    let inner_w = rect.width.saturating_sub(POPOVER_PAD_PX.saturating_mul(2));
    if header_h > 0 {
        let hy = vertical_center_text_y(
            scale_u32(rect.y.saturating_add(POPOVER_PAD_PX), s),
            scale_u32(header_h, s),
            13.5 * s,
            UiFont::Bold,
        );
        emit_text_run_gpu(
            scene,
            DrawLayer::Overlay,
            shared_gpu,
            scale_u32(rect.x.saturating_add(14), s),
            hy,
            scale_u32(rect.width.saturating_sub(28), s),
            13.5 * s,
            UiFont::Bold,
            palette.text,
            spec.title,
            s,
        );
    }
    let mut cy = rect
        .y
        .saturating_add(POPOVER_PAD_PX)
        .saturating_add(header_h);
    for (idx, row) in spec.rows.iter().enumerate() {
        let MenuRowKind::Action {
            label,
            shortcut,
            submenu,
            ..
        } = *row
        else {
            cy = cy.saturating_add(POPOVER_SEP_H_PX);
            continue;
        };
        let is_sel = selected == idx;
        let row_y_phys = scale_u32(cy, s);
        let row_h_phys = scale_u32(POPOVER_ROW_H_PX, s);
        let sc_w_opt = shortcut.map(|sc| measure_text_styled(11.5, UiFont::Mono, sc));
        let trail_reserve = if submenu { 24u32 } else { 12u32 }
            .saturating_add(sc_w_opt.map_or(0, |w| w.saturating_add(16)));
        let ty = vertical_center_text_y(row_y_phys, row_h_phys, 13.0 * s, UiFont::Regular);
        emit_text_run_gpu(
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
        );
        if let (Some(sc), Some(sc_w)) = (shortcut, sc_w_opt) {
            let sc_x = inner_x
                .saturating_add(inner_w)
                .saturating_sub(12)
                .saturating_sub(sc_w);
            let sc_y = vertical_center_text_y(row_y_phys, row_h_phys, 11.5 * s, UiFont::Mono);
            emit_text_run_gpu(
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
            );
        }
        cy = cy.saturating_add(POPOVER_ROW_H_PX);
    }
}
