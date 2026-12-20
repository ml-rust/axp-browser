//! Vector scene builder for `browsr://welcome`.

use axp_browser_proto::ShieldMode;

use crate::chrome::PixelRect;
use crate::chrome_font::GLYPH_H;
use crate::chrome_icons::draw_browsr_logo;
use crate::chrome_paint::ChromePalette;
use crate::chrome_vector::VectorPainter;
use crate::model::ShellState;

use super::actions::InternalHitTarget;
use super::widgets::{
    PageScene, build_accent_swatches, build_layout_cards, build_search_grid, build_toggle_row,
};

const PILL_RADIUS: f64 = 999.0;

pub(super) fn build_welcome_scene(
    mut painter: Option<&mut VectorPainter>,
    scene: &mut PageScene,
    state: &ShellState,
    rect: PixelRect,
    palette: &ChromePalette,
    accent: [u8; 4],
) {
    let col_w = 680u32.min(rect.width.saturating_sub(32));
    let col_x = rect.x.saturating_add(rect.width.saturating_sub(col_w) / 2);
    let mut y = build_welcome_header(
        painter.as_deref_mut(),
        scene,
        col_x,
        rect.y.saturating_add(22),
        col_w,
        palette,
    );

    scene.text(col_x, y, col_w, 1, palette.text, "SEARCH ENGINE (OPTIONAL)");
    y = y.saturating_add(14);
    y = build_search_grid(
        painter.as_deref_mut(),
        scene,
        state,
        col_x,
        y,
        col_w,
        palette,
        accent,
    );
    y = y.saturating_add(8);
    y = build_toggle_row(
        painter.as_deref_mut(),
        scene,
        PixelRect {
            x: col_x,
            y,
            width: col_w,
            height: 34,
        },
        "Show search suggestions",
        state.settings.search_suggestions,
        InternalHitTarget::ToggleSearchSuggestions,
        palette,
        accent,
    );
    y = y.saturating_add(14);

    scene.text(col_x, y, col_w, 1, palette.text, "LAYOUT");
    y = y.saturating_add(14);
    y = build_layout_cards(
        painter.as_deref_mut(),
        scene,
        state,
        col_x,
        y,
        col_w,
        palette,
        accent,
    );
    y = y.saturating_add(14);

    scene.text(col_x, y, col_w, 1, palette.text, "COLOR");
    y = y.saturating_add(14);
    y = build_accent_swatches(painter.as_deref_mut(), scene, state, col_x, y, palette);
    y = y.saturating_add(14);

    build_welcome_privacy_cta(painter, scene, state, col_x, y, col_w, palette, accent);
}

fn build_welcome_header(
    painter: Option<&mut VectorPainter>,
    scene: &mut PageScene,
    col_x: u32,
    mut y: u32,
    col_w: u32,
    palette: &ChromePalette,
) -> u32 {
    if let Some(p) = painter {
        draw_browsr_logo(p, f64::from(col_x + col_w / 2), f64::from(y + 24), 48.0);
    }
    y = y.saturating_add(56);
    let title = "Welcome to Browsr";
    let title_w = (title.len() as u32).saturating_mul(12);
    scene.text(
        col_x.saturating_add(col_w.saturating_sub(title_w) / 2),
        y,
        col_w,
        2,
        palette.text,
        title,
    );
    y = y.saturating_add(22);
    let sub = "You can change any of this later in Settings.";
    let sub_w = (sub.len() as u32).saturating_mul(6);
    scene.text(
        col_x.saturating_add(col_w.saturating_sub(sub_w) / 2),
        y,
        col_w,
        1,
        palette.text_muted,
        sub,
    );
    y.saturating_add(22)
}

#[allow(clippy::too_many_arguments)]
fn build_welcome_privacy_cta(
    mut painter: Option<&mut VectorPainter>,
    scene: &mut PageScene,
    state: &ShellState,
    col_x: u32,
    mut y: u32,
    col_w: u32,
    palette: &ChromePalette,
    accent: [u8; 4],
) {
    let shield_on = state.settings.content_blocking.shield_mode != ShieldMode::Off;
    y = build_toggle_row(
        painter.as_deref_mut(),
        scene,
        PixelRect {
            x: col_x,
            y,
            width: col_w,
            height: 34,
        },
        "Block ads, trackers and more",
        shield_on,
        InternalHitTarget::ToggleShield,
        palette,
        accent,
    );
    y = y.saturating_add(6);
    y = build_toggle_row(
        painter.as_deref_mut(),
        scene,
        PixelRect {
            x: col_x,
            y,
            width: col_w,
            height: 34,
        },
        "Check for updates",
        state.settings.check_for_updates,
        InternalHitTarget::ToggleCheckForUpdates,
        palette,
        accent,
    );
    y = y.saturating_add(18);

    let btn_w = 180u32.min(col_w);
    let btn = PixelRect {
        x: col_x.saturating_add(col_w.saturating_sub(btn_w) / 2),
        y,
        width: btn_w,
        height: 36,
    };
    if let Some(p) = painter {
        p.fill_rounded_rect(btn, PILL_RADIUS, accent);
    }
    let btn_label = "Start browsing";
    let bw = (btn_label.len() as u32).saturating_mul(6);
    scene.text(
        btn.x.saturating_add(btn.width.saturating_sub(bw) / 2),
        btn.y.saturating_add(btn.height.saturating_sub(GLYPH_H) / 2),
        btn.width.saturating_sub(12),
        1,
        [255, 255, 255, 255],
        btn_label,
    );
    scene.hit(btn, InternalHitTarget::StartBrowsing);
}
