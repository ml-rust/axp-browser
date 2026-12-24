//! Vector scene builder for `browsr://welcome`.

use axp_browser_proto::ShieldMode;

use crate::model::ShellState;
use crate::shell::icons::draw_browsr_logo;
use crate::shell::layout::PixelRect;
use crate::shell::paint::ShellPalette;
use crate::shell::vector::VectorPainter;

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
    palette: &ShellPalette,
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
    palette: &ShellPalette,
) -> u32 {
    if let Some(p) = painter {
        draw_browsr_logo(p, f64::from(col_x + col_w / 2), f64::from(y + 24), 48.0);
    }
    y = y.saturating_add(56);
    scene.text_centered(
        PixelRect {
            x: col_x,
            y,
            width: col_w,
            height: 16,
        },
        2,
        palette.text,
        "Welcome to Browsr",
    );
    y = y.saturating_add(22);
    scene.text_centered(
        PixelRect {
            x: col_x,
            y,
            width: col_w,
            height: 12,
        },
        1,
        palette.text_muted,
        "You can change any of this later in Settings.",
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
    palette: &ShellPalette,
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
    scene.text_centered(btn, 1, [255, 255, 255, 255], "Start browsing");
    scene.hit(btn, InternalHitTarget::StartBrowsing);
}
