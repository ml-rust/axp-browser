//! GPU [`SceneDrawList`] (`DrawLayer::Overlay`) emitters for the Find-in-Page bar and DevTools dock.

use crate::model::ShellState;
use crate::shell::font_vector::{UiFont, vertical_center_text_y};
use crate::shell::icons::{UiIcon, draw_icon};
use crate::shell::layout::PixelRect;
use crate::shell::paint::ShellPalette;
use crate::shell::vector::{VectorPainter, scale_u32};
use crate::tokens::ICON_STROKE_PX;

use super::context::GpuSharedContext;
use super::draw_list::{DrawLayer, SceneDrawList};
use super::scene_text::{
    emit_text_run_gpu, emit_text_run_gpu_clipped, flush_vector_recorder_to_scene,
};

const FIND_BAR_W: u32 = 336;
const FIND_BAR_H: u32 = 38;
const FIND_BAR_RADIUS: f64 = 10.0;
const HIGHLIGHT_ALPHA: u8 = 72;
const ACTIVE_HIGHLIGHT_ALPHA: u8 = 128;

fn clip_pixel_rect(rect: PixelRect, bounds: PixelRect) -> PixelRect {
    let x0 = rect.x.max(bounds.x);
    let y0 = rect.y.max(bounds.y);
    let x1 = rect
        .x
        .saturating_add(rect.width)
        .min(bounds.x.saturating_add(bounds.width));
    let y1 = rect
        .y
        .saturating_add(rect.height)
        .min(bounds.y.saturating_add(bounds.height));
    PixelRect {
        x: x0,
        y: y0,
        width: x1.saturating_sub(x0),
        height: y1.saturating_sub(y0),
    }
}

/// Emit Find-in-Page highlights and floating Find bar aligned with `shell/find_bar.rs`.
#[allow(clippy::too_many_arguments)]
pub(super) fn emit_find_bar_gpu(
    scene: &mut SceneDrawList,
    shared_gpu: &GpuSharedContext,
    state: &ShellState,
    content: PixelRect,
    palette: &ShellPalette,
    accent: [u8; 4],
    s: f32,
) {
    let mut vp = VectorPainter::new_sdf_recorder(s);
    emit_find_highlights_gpu(&mut vp, state, content, accent);

    let w = FIND_BAR_W.min(content.width.saturating_sub(16));
    let h = FIND_BAR_H.min(content.height.saturating_sub(8));
    if w == 0 || h == 0 {
        flush_vector_recorder_to_scene(vp, scene, DrawLayer::Overlay, shared_gpu, s);
        return;
    }
    let card = PixelRect {
        x: content
            .x
            .saturating_add(content.width)
            .saturating_sub(w)
            .saturating_sub(12.min(content.width.saturating_sub(w))),
        y: content
            .y
            .saturating_add(56.min(content.height.saturating_sub(h))),
        width: w,
        height: h,
    };
    vp.draw_shadow_stack(card, FIND_BAR_RADIUS, 0.9);
    vp.fill_rounded_rect(card, FIND_BAR_RADIUS, palette.overlay_bg);
    vp.stroke_rounded_rect(card, FIND_BAR_RADIUS, 1.0, palette.overlay_border);

    let icon_cy = f64::from(card.y) + f64::from(card.height) * 0.5;
    draw_icon(
        &mut vp,
        UiIcon::Search,
        f64::from(card.x.saturating_add(16)),
        icon_cy,
        13.0,
        1.5,
        palette.text_muted,
    );
    if card.width > 120 {
        let close_cx = f64::from(card.x.saturating_add(card.width)) - 14.0;
        let next_cx = close_cx - 20.0;
        let prev_cx = next_cx - 20.0;
        draw_icon(
            &mut vp,
            UiIcon::Back,
            prev_cx,
            icon_cy,
            11.0,
            1.4,
            palette.text_muted,
        );
        draw_icon(
            &mut vp,
            UiIcon::ChevronRight,
            next_cx,
            icon_cy,
            12.0,
            1.5,
            palette.text_muted,
        );
        draw_icon(
            &mut vp,
            UiIcon::Close,
            close_cx,
            icon_cy,
            12.0,
            1.5,
            palette.text_muted,
        );
    }
    flush_vector_recorder_to_scene(vp, scene, DrawLayer::Overlay, shared_gpu, s);
    emit_find_bar_text_gpu(scene, shared_gpu, state, card, palette, s);
}

fn emit_find_highlights_gpu(
    vp: &mut VectorPainter,
    state: &ShellState,
    content: PixelRect,
    accent: [u8; 4],
) {
    for (idx, rel) in state.find_bar.highlights.iter().enumerate() {
        let is_active = idx == state.find_bar.active_match;
        let color = if is_active {
            [245, 178, 36, ACTIVE_HIGHLIGHT_ALPHA]
        } else {
            [accent[0], accent[1], accent[2], HIGHLIGHT_ALPHA]
        };
        let clipped = clip_pixel_rect(
            PixelRect {
                x: content.x.saturating_add(rel.x),
                y: content.y.saturating_add(rel.y),
                width: rel.width,
                height: rel.height,
            },
            content,
        );
        if clipped.width > 0 && clipped.height > 0 {
            vp.fill_rounded_rect(clipped, 3.0, color);
        }
    }
}

fn emit_find_bar_text_gpu(
    scene: &mut SceneDrawList,
    shared_gpu: &GpuSharedContext,
    state: &ShellState,
    card: PixelRect,
    palette: &ShellPalette,
    s: f32,
) {
    let btns_w = 66u32.min(card.width / 2);
    let counter_w = 48u32.min(card.width / 4);
    let text_x = card.x.saturating_add(30);
    let query_w = card.width.saturating_sub(30 + btns_w + counter_w + 14);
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
    let counter = if state.find_bar.match_count == 0 {
        "0 / 0".to_owned()
    } else {
        format!(
            "{} / {}",
            state.find_bar.active_match + 1,
            state.find_bar.match_count
        )
    };
    let ty = vertical_center_text_y(
        scale_u32(card.y, s),
        scale_u32(card.height, s),
        13.0 * s,
        UiFont::Regular,
    );
    emit_text_run_gpu(
        scene,
        DrawLayer::Overlay,
        shared_gpu,
        scale_u32(text_x, s),
        ty,
        scale_u32(query_w, s),
        13.0 * s,
        UiFont::Regular,
        color,
        label,
        s,
    );
    emit_text_run_gpu(
        scene,
        DrawLayer::Overlay,
        shared_gpu,
        scale_u32(text_x.saturating_add(query_w).saturating_add(6), s),
        ty,
        scale_u32(counter_w, s),
        12.0 * s,
        UiFont::Regular,
        palette.text_muted,
        &counter,
        s,
    );
}

/// Emit the DevTools dock background, header icons (close `×`, dock toggle, settings, picker),
/// tab strip, and clipped diagnostic rows.
#[allow(clippy::too_many_arguments)]
pub(super) fn emit_devtools_dock_gpu(
    scene: &mut SceneDrawList,
    shared_gpu: &GpuSharedContext,
    state: &ShellState,
    dock: PixelRect,
    tab_rects: &[(crate::devtools::DevToolsTab, PixelRect)],
    palette: &ShellPalette,
    accent: [u8; 4],
    s: f32,
) {
    if !dock.is_non_empty() {
        return;
    }
    let header_h = 34u32.min(dock.height);
    let tabs_right = dock
        .x
        .saturating_add(dock.width)
        .saturating_sub(if dock.width >= 300 { 96 } else { 56 });
    let mut vp = VectorPainter::new_sdf_recorder(s);
    vp.fill_rounded_rect(dock, 0.0, palette.panel);
    vp.fill_rounded_rect(
        PixelRect {
            x: dock.x,
            y: dock.y,
            width: dock.width,
            height: 1,
        },
        0.0,
        palette.divider,
    );
    vp.fill_rounded_rect(
        PixelRect {
            x: dock.x,
            y: dock.y.saturating_add(header_h),
            width: dock.width,
            height: 1,
        },
        0.0,
        palette.divider,
    );
    emit_devtools_header_icons_gpu(&mut vp, state, dock, header_h, palette, accent);
    for &(tab, rect) in tab_rects {
        if rect.x.saturating_add(rect.width) > tabs_right {
            continue;
        }
        if tab == state.devtools.active_tab {
            vp.fill_rounded_rect(rect, 6.0, palette.tint);
            vp.fill_rounded_rect(
                PixelRect {
                    x: rect.x.saturating_add(4),
                    y: rect.y.saturating_add(rect.height.saturating_sub(2)),
                    width: rect.width.saturating_sub(8),
                    height: 2,
                },
                1.0,
                accent,
            );
        }
    }
    flush_vector_recorder_to_scene(vp, scene, DrawLayer::Overlay, shared_gpu, s);
    emit_devtools_tabs_and_body_gpu(
        scene, shared_gpu, state, dock, header_h, tabs_right, tab_rects, palette, accent, s,
    );
}

fn emit_devtools_header_icons_gpu(
    vp: &mut VectorPainter,
    state: &ShellState,
    dock: PixelRect,
    header_h: u32,
    palette: &ShellPalette,
    accent: [u8; 4],
) {
    let header_cy = f64::from(dock.y) + f64::from(header_h) * 0.5;
    let stroke = f64::from(ICON_STROKE_PX);
    if dock.width >= 160 {
        let pick_col = if state.devtools.active_tab == crate::devtools::DevToolsTab::Dom {
            accent
        } else {
            palette.text_muted
        };
        draw_icon(
            vp,
            UiIcon::Crosshair,
            f64::from(dock.x.saturating_add(18)),
            header_cy,
            14.5,
            stroke,
            pick_col,
        );
        let emul_col = if state.devtools.device_emulation {
            accent
        } else {
            palette.text_muted
        };
        draw_icon(
            vp,
            UiIcon::Smartphone,
            f64::from(dock.x.saturating_add(44)),
            header_cy,
            14.5,
            stroke,
            emul_col,
        );
        vp.fill_rounded_rect(
            PixelRect {
                x: dock.x.saturating_add(62),
                y: dock.y.saturating_add(8),
                width: 1,
                height: header_h.saturating_sub(16),
            },
            0.0,
            palette.divider,
        );
    }
    let dock_right = dock.x.saturating_add(dock.width);
    if dock.width >= 300 {
        for (icon, offset) in [
            (UiIcon::SplitPane, 76u32),
            (UiIcon::Settings, 48u32),
            (UiIcon::Close, 20u32),
        ] {
            draw_icon(
                vp,
                icon,
                f64::from(dock_right.saturating_sub(offset)),
                header_cy,
                14.0,
                stroke,
                palette.text_muted,
            );
        }
    } else if dock.width >= 120 {
        for (icon, offset) in [(UiIcon::SplitPane, 44u32), (UiIcon::Close, 20u32)] {
            draw_icon(
                vp,
                icon,
                f64::from(dock_right.saturating_sub(offset)),
                header_cy,
                14.0,
                stroke,
                palette.text_muted,
            );
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn emit_devtools_tabs_and_body_gpu(
    scene: &mut SceneDrawList,
    shared_gpu: &GpuSharedContext,
    state: &ShellState,
    dock: PixelRect,
    header_h: u32,
    tabs_right: u32,
    tab_rects: &[(crate::devtools::DevToolsTab, PixelRect)],
    palette: &ShellPalette,
    accent: [u8; 4],
    s: f32,
) {
    let dock_clip = [
        scale_u32(dock.x, s) as f32,
        scale_u32(dock.y, s) as f32,
        scale_u32(dock.width, s) as f32,
        scale_u32(dock.height, s) as f32,
    ];
    for &(tab, rect) in tab_rects {
        if rect.x.saturating_add(rect.width) > tabs_right {
            continue;
        }
        let title = crate::shell::devtools_paint::devtools_tab_title(tab);
        let col = if tab == state.devtools.active_tab {
            accent
        } else {
            palette.text_muted
        };
        let ty = vertical_center_text_y(
            scale_u32(rect.y, s),
            scale_u32(rect.height, s),
            12.0 * s,
            UiFont::Medium,
        );
        emit_text_run_gpu_clipped(
            scene,
            DrawLayer::Overlay,
            shared_gpu,
            scale_u32(rect.x.saturating_add(8), s),
            ty,
            scale_u32(rect.width.saturating_sub(12), s),
            12.0 * s,
            UiFont::Medium,
            col,
            title,
            s,
            dock_clip,
        );
    }

    let body_y = dock.y.saturating_add(header_h).saturating_add(8);
    let body_h = dock.height.saturating_sub(header_h.saturating_add(16));
    let row_h = 20u32;
    let max_rows = (body_h / row_h) as usize;
    let rows = state.devtools.visible_rows_for_active_tab();
    if rows.is_empty() && max_rows > 0 {
        emit_text_run_gpu_clipped(
            scene,
            DrawLayer::Overlay,
            shared_gpu,
            scale_u32(dock.x.saturating_add(14), s),
            scale_u32(body_y, s),
            scale_u32(dock.width.saturating_sub(28), s),
            12.0 * s,
            UiFont::Regular,
            palette.text_muted,
            "Waiting for live page diagnostics...",
            s,
            dock_clip,
        );
        return;
    }
    let start = state.devtools.scroll_offset.min(rows.len());
    for (idx, line) in rows.iter().skip(start).take(max_rows).enumerate() {
        let ry = body_y.saturating_add((idx as u32).saturating_mul(row_h));
        emit_text_run_gpu_clipped(
            scene,
            DrawLayer::Overlay,
            shared_gpu,
            scale_u32(dock.x.saturating_add(14), s),
            scale_u32(ry, s),
            scale_u32(dock.width.saturating_sub(28), s),
            12.0 * s,
            UiFont::Regular,
            palette.text,
            line,
            s,
            dock_clip,
        );
    }
}
