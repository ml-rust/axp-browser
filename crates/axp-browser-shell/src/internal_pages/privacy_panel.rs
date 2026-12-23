//! Privacy and site permissions settings panel for `browsr://settings`.

use axp_browser_proto::{PermissionDecision, ShieldMode};

use crate::chrome::PixelRect;
use crate::chrome_paint::ChromePalette;
use crate::chrome_permissions::StoredPermissionRow;
use crate::chrome_vector::VectorPainter;
use crate::model::ShellState;

use super::actions::InternalHitTarget;
use super::widgets::{PageScene, build_toggle_row, paint_option_card};

const MAX_RENDERED_PERMISSION_ROWS: usize = 8;

/// Render the Privacy & Security panel including stored site permission rows
/// with Reset and Clear All cards.
#[allow(clippy::too_many_arguments)]
pub(super) fn build_privacy_panel(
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
            height: 38,
        },
        "Block ads, trackers and more",
        shield_on,
        InternalHitTarget::ToggleShield,
        palette,
        accent,
    );
    y = y.saturating_add(8);
    y = build_toggle_row(
        painter.as_deref_mut(),
        scene,
        PixelRect {
            x,
            y,
            width: w,
            height: 38,
        },
        "Check for updates",
        state.settings.check_for_updates,
        InternalHitTarget::ToggleCheckForUpdates,
        palette,
        accent,
    );
    y = y.saturating_add(16);
    let card = PixelRect {
        x,
        y,
        width: w,
        height: 54,
    };
    paint_option_card(painter.as_deref_mut(), card, false, palette, accent);
    scene.text(
        card.x + 14,
        card.y + 14,
        card.width.saturating_sub(28),
        1,
        palette.text,
        "Sandbox isolation active",
    );
    scene.text(
        card.x + 14,
        card.y + 30,
        card.width.saturating_sub(28),
        1,
        palette.text_muted,
        "Settings are stored atomically with symlink checks.",
    );
    y = y.saturating_add(66);
    build_stored_permissions_section(painter, scene, state, x, y, w, palette, accent);
}

#[allow(clippy::too_many_arguments)]
fn build_stored_permissions_section(
    mut painter: Option<&mut VectorPainter>,
    scene: &mut PageScene,
    state: &ShellState,
    x: u32,
    mut y: u32,
    w: u32,
    palette: &ChromePalette,
    accent: [u8; 4],
) {
    let header_card = PixelRect {
        x,
        y,
        width: w,
        height: 40,
    };
    paint_option_card(painter.as_deref_mut(), header_card, false, palette, accent);
    scene.text(
        header_card.x + 14,
        header_card.y + 13,
        header_card.width.saturating_sub(132),
        1,
        palette.text,
        "Site permissions",
    );
    let clear_w = 96u32.min(w.saturating_sub(24));
    let clear_card = PixelRect {
        x: header_card.x + header_card.width.saturating_sub(clear_w + 10),
        y: header_card.y + 6,
        width: clear_w,
        height: 28,
    };
    paint_option_card(painter.as_deref_mut(), clear_card, false, palette, accent);
    scene.text(
        clear_card.x + 12,
        clear_card.y + 8,
        clear_card.width.saturating_sub(24),
        1,
        palette.text,
        "Clear All",
    );
    scene.hit(clear_card, InternalHitTarget::ClearSitePermissions);
    y = y.saturating_add(48);

    if state.stored_permissions.is_empty() {
        let empty = PixelRect {
            x,
            y,
            width: w,
            height: 40,
        };
        paint_option_card(painter.as_deref_mut(), empty, false, palette, accent);
        scene.text(
            empty.x + 14,
            empty.y + 13,
            empty.width.saturating_sub(28),
            1,
            palette.text_muted,
            "No persisted site permissions.",
        );
        return;
    }

    for (idx, row) in state
        .stored_permissions
        .iter()
        .take(MAX_RENDERED_PERMISSION_ROWS)
        .enumerate()
    {
        draw_stored_permission_row(
            painter.as_deref_mut(),
            scene,
            idx,
            row,
            x,
            y,
            w,
            palette,
            accent,
        );
        y = y.saturating_add(54);
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_stored_permission_row(
    mut painter: Option<&mut VectorPainter>,
    scene: &mut PageScene,
    idx: usize,
    row: &StoredPermissionRow,
    x: u32,
    y: u32,
    w: u32,
    palette: &ChromePalette,
    accent: [u8; 4],
) {
    let card = PixelRect {
        x,
        y,
        width: w,
        height: 48,
    };
    paint_option_card(painter.as_deref_mut(), card, false, palette, accent);
    let reset_w = 72u32.min(w.saturating_sub(24));
    let text_w = card.width.saturating_sub(reset_w + 36);
    let decision = match row.decision {
        PermissionDecision::Allow => "Allow",
        PermissionDecision::Deny => "Deny",
        PermissionDecision::Prompt => "Prompt",
    };
    scene.text(
        card.x + 14,
        card.y + 10,
        text_w,
        1,
        palette.text,
        format!("{} ({})", row.origin, row.kind.as_str()),
    );
    scene.text(
        card.x + 14,
        card.y + 27,
        text_w,
        1,
        palette.text_muted,
        format!("Site: {} · {}", row.top_site, decision),
    );
    let reset_card = PixelRect {
        x: card.x + card.width.saturating_sub(reset_w + 10),
        y: card.y + 10,
        width: reset_w,
        height: 28,
    };
    paint_option_card(painter, reset_card, false, palette, accent);
    scene.text(
        reset_card.x + 14,
        reset_card.y + 8,
        reset_card.width.saturating_sub(20),
        1,
        palette.text,
        "Reset",
    );
    scene.hit(reset_card, InternalHitTarget::RevokeSitePermission(idx));
}
