//! Vector scene builder for all 15 `AGENT_ROUTES` (`browsr://connections` .. `browsr://takeover`).

use crate::agent_sessions::{AGENT_ROUTES, ActionReceipt, AgentLifecycle, agent_route_spec};
use crate::model::ShellState;
use crate::shell::font_vector::{UiFont, vertical_center_text_y};
use crate::shell::icons::{UiIcon, draw_icon};
use crate::shell::layout::PixelRect;
use crate::shell::paint::ShellPalette;
use crate::shell::vector::VectorPainter;

use super::actions::InternalHitTarget;
use super::manager_ui::{
    CARD_RADIUS, HEADER_TOP_Y, LIBRARY_MAX_W, NAV_ICON_SIZE, NAV_ICON_STROKE, NAV_PAD_X,
    NAV_WIDE_W, PILL_RADIUS, ROW_H, ROW_PAD_X, SMALL_RADIUS, StyledLabel, draw_rail_brand_header,
    emit_text, emit_text_centered,
};
use super::widgets::PageScene;

const NAV_ITEM_H: u32 = 34;
const BTN_H: u32 = 34;
const MAX_RECEIPT_ROWS: usize = 8;

const AGENT_NAV_ITEMS: &[(&str, &str, UiIcon)] = &[
    ("connections", "Connections", UiIcon::Network),
    ("discover", "Available sessions", UiIcon::Search),
    ("sessions-axp", "Agent sessions", UiIcon::Bot),
    ("headless", "Headless session", UiIcon::Code),
    ("activity-log", "Live activity", UiIcon::Activity),
    ("audit", "Activity receipts", UiIcon::FileText),
    ("active", "Active assistant", UiIcon::Check),
    ("paused", "Agent paused", UiIcon::Clock),
    ("takeover", "Human control", UiIcon::Lock),
];

fn lifecycle_label(lifecycle: AgentLifecycle) -> &'static str {
    match lifecycle {
        AgentLifecycle::Idle => "Idle",
        AgentLifecycle::Connecting => "Connecting",
        AgentLifecycle::ApprovalPending => "Approval pending",
        AgentLifecycle::Active => "Active",
        AgentLifecycle::Paused => "Paused",
        AgentLifecycle::HumanTakeover => "Human control",
        AgentLifecycle::Disconnected => "Disconnected",
    }
}

fn route_summary(route_id: &str) -> &'static str {
    match route_id {
        "connections" => "Manage local assistants and active AXP connections.",
        "discover" => "Discover waiting headless or local browser sessions.",
        "sessions-axp" => "Inspect current and recent agent session lifecycles.",
        "headless" => "Attach a visible window without reloading active tabs.",
        "activity-log" => "Live stream of authorized actions committed in this session.",
        "audit" => "Immutable receipts recorded for every committed agent action.",
        "connect" => "A local assistant is requesting a scoped session connection.",
        "grant" => "Approve exact origin, tab, and action permissions before execution.",
        "approve" => "Confirm this sensitive action before the assistant proceeds.",
        "attach" => "Subscribe a window to this session without reloading open pages.",
        "disconnect" => "Revoke all active grants and disconnect the assistant.",
        "receipt" => "Detailed view of the most recent committed action receipt.",
        "active" => "Assistant is active with scoped grants. You can pause or take over anytime.",
        "paused" => "Execution is suspended. Resume only after explicit review.",
        "takeover" => "Human operator holds exclusive control. Prior generations are invalidated.",
        _ => "Agent session controls and immutable activity receipts.",
    }
}

fn collect_receipts(state: &ShellState) -> Vec<ActionReceipt> {
    let mut out = Vec::new();
    for idx in 0..MAX_RECEIPT_ROWS {
        let Some(receipt) = state.agent_sessions.replay_step(idx) else {
            break;
        };
        out.push(receipt.clone());
    }
    out
}

/// Build the responsive [`PageScene`] and styled text ops for an `AGENT_ROUTES` screen.
#[must_use]
pub(super) fn build_agent_page_styled(
    route_id: &str,
    state: &ShellState,
    rect: PixelRect,
    palette: &ShellPalette,
    mut painter: Option<&mut VectorPainter>,
    accent: [u8; 4],
) -> (PageScene, Vec<StyledLabel>) {
    let mut scene = PageScene::new();
    let mut styled = Vec::new();
    if !AGENT_ROUTES.contains(&route_id) {
        return (scene, styled);
    }
    let spec = agent_route_spec(route_id);
    let title = spec.map_or("Agent sessions", |s| s.title);
    let requires_approval = spec.is_some_and(|s| s.requires_approval);

    let nav_w = NAV_WIDE_W.min(rect.width / 3);
    let nav = PixelRect {
        x: rect.x,
        y: rect.y,
        width: nav_w,
        height: rect.height,
    };
    let main = PixelRect {
        x: rect.x.saturating_add(nav_w),
        y: rect.y,
        width: rect.width.saturating_sub(nav_w),
        height: rect.height,
    };
    if let Some(p) = painter.as_deref_mut() {
        p.fill_rounded_rect(main, 0.0, palette.content_bg);
    }
    paint_agent_nav(
        painter.as_deref_mut(),
        &mut scene,
        &mut styled,
        nav,
        route_id,
        palette,
        accent,
    );

    let col_w = main.width.saturating_sub(64).min(LIBRARY_MAX_W);
    let col_x = main.x.saturating_add(main.width.saturating_sub(col_w) / 2);
    let mut cy = main.y.saturating_add(HEADER_TOP_Y);

    emit_text(
        &mut scene,
        &mut styled,
        col_x,
        cy,
        col_w,
        30.0,
        UiFont::Bold,
        palette.text,
        title,
    );
    cy = cy.saturating_add(38);
    emit_text(
        &mut scene,
        &mut styled,
        col_x,
        cy,
        col_w,
        14.0,
        UiFont::Regular,
        palette.text_muted,
        route_summary(route_id),
    );
    cy = cy.saturating_add(30);

    cy = paint_status_card(
        painter.as_deref_mut(),
        &mut scene,
        &mut styled,
        col_x,
        cy,
        col_w,
        state,
        requires_approval,
        palette,
        accent,
    );
    cy = paint_action_buttons(
        painter.as_deref_mut(),
        &mut scene,
        &mut styled,
        col_x,
        cy,
        col_w,
        route_id,
        state,
        palette,
        accent,
    );
    paint_receipts_card(
        painter,
        &mut scene,
        &mut styled,
        col_x,
        cy,
        col_w,
        main.y.saturating_add(main.height),
        state,
        palette,
    );

    (scene, styled)
}

#[allow(clippy::too_many_arguments)]
fn paint_agent_nav(
    mut painter: Option<&mut VectorPainter>,
    scene: &mut PageScene,
    styled: &mut Vec<StyledLabel>,
    nav: PixelRect,
    active_id: &str,
    palette: &ShellPalette,
    accent: [u8; 4],
) {
    if let Some(p) = painter.as_deref_mut() {
        p.fill_rounded_rect(nav, 0.0, palette.panel);
        let div = PixelRect {
            x: nav.x.saturating_add(nav.width).saturating_sub(1),
            y: nav.y,
            width: 1,
            height: nav.height,
        };
        p.fill_rounded_rect(div, 0.0, palette.divider);
    }
    let mut cy = draw_rail_brand_header(
        painter.as_deref_mut(),
        scene,
        styled,
        nav,
        "AGENTS",
        palette,
        accent,
    );
    let max_y = nav.y.saturating_add(nav.height);
    let item_w = nav.width.saturating_sub(NAV_PAD_X.saturating_mul(2));
    for &(id, label, icon) in AGENT_NAV_ITEMS {
        if cy.saturating_add(NAV_ITEM_H) > max_y {
            break;
        }
        let r = PixelRect {
            x: nav.x.saturating_add(NAV_PAD_X),
            y: cy.saturating_add(1),
            width: item_w,
            height: NAV_ITEM_H.saturating_sub(2),
        };
        let active = id == active_id;
        let color = if active { accent } else { palette.text };
        if let Some(p) = painter.as_deref_mut() {
            if active {
                p.fill_rounded_rect(r, SMALL_RADIUS, palette.tint);
            }
            let icon_cx = f64::from(r.x.saturating_add(19));
            let icon_cy = f64::from(r.y) + f64::from(r.height) * 0.5;
            draw_icon(
                p,
                icon,
                icon_cx,
                icon_cy,
                NAV_ICON_SIZE,
                NAV_ICON_STROKE,
                color,
            );
        }
        let text_y = vertical_center_text_y(r.y, r.height, 13.5, UiFont::Regular);
        emit_text(
            scene,
            styled,
            r.x.saturating_add(38),
            text_y,
            item_w.saturating_sub(46),
            13.5,
            UiFont::Regular,
            color,
            label,
        );
        scene.hit(
            r,
            InternalHitTarget::NavigateUrl {
                url: format!("browsr://{id}"),
                title: label.to_owned(),
            },
        );
        cy = cy.saturating_add(NAV_ITEM_H);
    }
}

#[allow(clippy::too_many_arguments)]
fn paint_status_card(
    painter: Option<&mut VectorPainter>,
    scene: &mut PageScene,
    styled: &mut Vec<StyledLabel>,
    x: u32,
    y: u32,
    w: u32,
    state: &ShellState,
    requires_approval: bool,
    palette: &ShellPalette,
    accent: [u8; 4],
) -> u32 {
    let card = PixelRect {
        x,
        y,
        width: w,
        height: 82,
    };
    if let Some(p) = painter {
        p.fill_rounded_rect(card, CARD_RADIUS, palette.panel);
        p.stroke_rounded_rect(card, CARD_RADIUS, 1.0, palette.divider);
    }
    let lifecycle = state.agent_sessions.lifecycle();
    let generation = state.agent_sessions.generation();
    let banner = if state.agent_sessions.is_banner_visible() {
        "Banner visible"
    } else {
        "Banner hidden"
    };
    emit_text(
        scene,
        styled,
        x.saturating_add(ROW_PAD_X),
        y.saturating_add(16),
        w.saturating_sub(ROW_PAD_X * 2),
        12.0,
        UiFont::Medium,
        if requires_approval {
            accent
        } else {
            palette.text_muted
        },
        if requires_approval {
            "EXPLICIT APPROVAL REQUIRED"
        } else {
            "SESSION STATUS"
        },
    );
    let status = format!(
        "{}  ·  Generation {generation}  ·  {banner}",
        lifecycle_label(lifecycle)
    );
    emit_text(
        scene,
        styled,
        x.saturating_add(ROW_PAD_X),
        y.saturating_add(42),
        w.saturating_sub(ROW_PAD_X * 2),
        16.0,
        UiFont::SemiBold,
        palette.text,
        status,
    );
    y.saturating_add(card.height + 16)
}

#[allow(clippy::too_many_arguments)]
fn paint_action_buttons(
    mut painter: Option<&mut VectorPainter>,
    scene: &mut PageScene,
    styled: &mut Vec<StyledLabel>,
    x: u32,
    y: u32,
    w: u32,
    route_id: &str,
    state: &ShellState,
    palette: &ShellPalette,
    accent: [u8; 4],
) -> u32 {
    let buttons = action_buttons_for_route(route_id, state.agent_sessions.lifecycle());
    let mut cx = x;
    let max_x = x.saturating_add(w);
    for (idx, (label, target)) in buttons.into_iter().enumerate() {
        let bw = (label.len() as u32 * 8).saturating_add(36).clamp(112, w);
        if cx.saturating_add(bw) > max_x {
            break;
        }
        let btn = PixelRect {
            x: cx,
            y,
            width: bw,
            height: BTN_H,
        };
        let primary = idx == 0;
        if let Some(p) = painter.as_deref_mut() {
            if primary {
                p.fill_rounded_rect(btn, PILL_RADIUS, accent);
            } else {
                p.fill_rounded_rect(btn, PILL_RADIUS, palette.panel);
                p.stroke_rounded_rect(btn, PILL_RADIUS, 1.0, palette.divider);
            }
        }
        let color = if primary {
            palette.on_accent
        } else {
            palette.text
        };
        emit_text_centered(scene, styled, btn, 13.0, UiFont::Medium, color, label);
        scene.hit(btn, target);
        cx = cx.saturating_add(bw + 10);
    }
    y.saturating_add(BTN_H + 20)
}

fn action_buttons_for_route(
    route_id: &str,
    lifecycle: AgentLifecycle,
) -> Vec<(&'static str, InternalHitTarget)> {
    match route_id {
        "paused" => vec![
            ("Resume agent", InternalHitTarget::AgentResume),
            ("Take over", InternalHitTarget::AgentTakeover),
            ("Disconnect", InternalHitTarget::AgentDisconnect),
        ],
        "takeover" => vec![
            ("Disconnect", InternalHitTarget::AgentDisconnect),
            (
                "Sessions",
                InternalHitTarget::NavigateUrl {
                    url: "browsr://sessions-axp".to_owned(),
                    title: "Agent sessions".to_owned(),
                },
            ),
        ],
        "disconnect" => vec![
            ("Disconnect now", InternalHitTarget::AgentDisconnect),
            (
                "Cancel",
                InternalHitTarget::NavigateUrl {
                    url: "browsr://connections".to_owned(),
                    title: "Agent connections".to_owned(),
                },
            ),
        ],
        "connect" | "grant" | "approve" | "attach" => vec![
            ("Take over", InternalHitTarget::AgentTakeover),
            ("Pause", InternalHitTarget::AgentPause),
            ("Disconnect", InternalHitTarget::AgentDisconnect),
        ],
        _ if lifecycle == AgentLifecycle::Active => vec![
            ("Pause", InternalHitTarget::AgentPause),
            ("Take over", InternalHitTarget::AgentTakeover),
            ("Disconnect", InternalHitTarget::AgentDisconnect),
        ],
        _ => vec![
            (
                "View receipts",
                InternalHitTarget::NavigateUrl {
                    url: "browsr://audit".to_owned(),
                    title: "Activity receipts".to_owned(),
                },
            ),
            (
                "AXP settings",
                InternalHitTarget::NavigateUrl {
                    url: "browsr://axp".to_owned(),
                    title: "AXP & agents".to_owned(),
                },
            ),
        ],
    }
}

#[allow(clippy::too_many_arguments)]
fn paint_receipts_card(
    mut painter: Option<&mut VectorPainter>,
    scene: &mut PageScene,
    styled: &mut Vec<StyledLabel>,
    x: u32,
    y: u32,
    w: u32,
    max_y: u32,
    state: &ShellState,
    palette: &ShellPalette,
) {
    let receipts = collect_receipts(state);
    emit_text(
        scene,
        styled,
        x,
        y,
        w,
        15.0,
        UiFont::SemiBold,
        palette.text,
        "Action receipts",
    );
    let card_y = y.saturating_add(28);
    if card_y.saturating_add(ROW_H) > max_y {
        return;
    }
    let rows = receipts.len().max(1) as u32;
    let card_h = rows.saturating_mul(ROW_H).min(max_y.saturating_sub(card_y));
    let card = PixelRect {
        x,
        y: card_y,
        width: w,
        height: card_h,
    };
    if let Some(p) = painter.as_deref_mut() {
        p.fill_rounded_rect(card, CARD_RADIUS, palette.panel);
        p.stroke_rounded_rect(card, CARD_RADIUS, 1.0, palette.divider);
    }
    if receipts.is_empty() {
        let ty = vertical_center_text_y(card_y, ROW_H, 13.5, UiFont::Regular);
        emit_text(
            scene,
            styled,
            x.saturating_add(ROW_PAD_X),
            ty,
            w.saturating_sub(ROW_PAD_X * 2),
            13.5,
            UiFont::Regular,
            palette.text_muted,
            "No committed agent actions yet.",
        );
        return;
    }
    for (idx, receipt) in receipts.iter().enumerate() {
        let ry = card_y.saturating_add((idx as u32).saturating_mul(ROW_H));
        if ry.saturating_add(ROW_H) > card_y.saturating_add(card_h) {
            break;
        }
        let line = format!(
            "#{}  {}  ·  {}  (gen {})",
            receipt.seq, receipt.action, receipt.origin, receipt.generation
        );
        let ty = vertical_center_text_y(ry, ROW_H, 13.5, UiFont::Regular);
        emit_text(
            scene,
            styled,
            x.saturating_add(ROW_PAD_X),
            ty,
            w.saturating_sub(ROW_PAD_X * 2),
            13.5,
            UiFont::Regular,
            palette.text,
            line,
        );
        if idx + 1 < receipts.len()
            && let Some(p) = painter.as_deref_mut()
        {
            let div = PixelRect {
                x,
                y: ry.saturating_add(ROW_H).saturating_sub(1),
                width: w,
                height: 1,
            };
            p.fill_rounded_rect(div, 0.0, palette.divider);
        }
    }
}
