//! Vector painting helpers for the `browsr://settings#sync` panel.

use crate::model::ShellState;
use crate::shell::font_vector::{UiFont, measure_text_styled, vertical_center_text_y};
use crate::shell::icons::{UiIcon, draw_icon};
use crate::shell::layout::PixelRect;
use crate::shell::paint::ShellPalette;
use crate::shell::vector::{VectorPainter, lerp_rgba};

use super::actions::InternalHitTarget;
use super::manager_ui::{PILL_RADIUS, StyledLabel, emit_text, emit_text_centered};
use super::sync_settings::{SyncBackendOption, SyncSettingsUiState};
use super::widgets::PageScene;

fn backend_meta(opt: SyncBackendOption) -> (UiIcon, &'static str, &'static str) {
    match opt {
        SyncBackendOption::LocalDir => {
            (UiIcon::Folder, "Local Folder", "Encrypted local directory")
        }
        SyncBackendOption::WebDav => (UiIcon::Globe, "WebDAV", "HTTPS WebDAV server"),
        SyncBackendOption::Http => (UiIcon::Network, "Self-hosted HTTP", "Self-hosted HTTP API"),
        SyncBackendOption::LanPairing => {
            (UiIcon::Users, "LAN Pairing", "Direct local network sync")
        }
    }
}

fn backend_detail_meta(opt: SyncBackendOption) -> (&'static str, &'static str, &'static str) {
    match opt {
        SyncBackendOption::LocalDir => (
            "Local Folder Path",
            "~/.local/share/browsr/sync",
            "Configure Local Folder",
        ),
        SyncBackendOption::WebDav => (
            "WebDAV Server URL",
            "https://dav.example.com/sync",
            "Configure WebDAV",
        ),
        SyncBackendOption::Http => (
            "HTTP API Endpoint",
            "https://sync.example.com/v1",
            "Configure HTTP",
        ),
        SyncBackendOption::LanPairing => (
            "LAN Pairing Status",
            "Local network discovery ready",
            "Configure LAN Pairing",
        ),
    }
}

pub(super) fn rect(x: u32, y: u32, width: u32, height: u32) -> PixelRect {
    PixelRect {
        x,
        y,
        width,
        height,
    }
}

/// Build the vector scene for `SettingsCategory::Sync` / `browsr://settings#sync`.
#[allow(clippy::too_many_arguments)]
pub(super) fn build_sync_panel(
    mut p: Option<&mut VectorPainter>,
    sc: &mut PageScene,
    st: &mut Vec<StyledLabel>,
    state: &ShellState,
    x: u32,
    mut y: u32,
    w: u32,
    pal: &ShellPalette,
    acc: [u8; 4],
) {
    let sync = &state.sync_ui;
    y = build_sync_header(p.as_deref_mut(), sc, st, sync.enabled, x, y, w, pal, acc);
    y = build_encryption_card(p.as_deref_mut(), sc, st, sync.enabled, x, y, w, pal, acc);
    y = build_sync_backend_section(p.as_deref_mut(), sc, st, sync, x, y, w, pal, acc);
    y = build_sync_status_section(p.as_deref_mut(), sc, st, sync, x, y, w, pal, acc);
    build_sync_actions_section(p, sc, st, x, y, w, pal, acc);
}

#[allow(clippy::too_many_arguments)]
fn build_sync_header(
    p: Option<&mut VectorPainter>,
    sc: &mut PageScene,
    st: &mut Vec<StyledLabel>,
    enabled: bool,
    x: u32,
    y: u32,
    w: u32,
    pal: &ShellPalette,
    acc: [u8; 4],
) -> u32 {
    let row_h = 34u32;
    let title = "Sync";
    let tx = x.saturating_add(32);
    let ty = vertical_center_text_y(y, row_h, 28.0, UiFont::Bold);
    let tw = measure_text_styled(28.0, UiFont::Bold, title);
    emit_text(
        sc,
        st,
        tx,
        ty,
        w.saturating_sub(32),
        28.0,
        UiFont::Bold,
        pal.text,
        title,
    );

    let pill_text = if enabled {
        "Fully Encrypted & Synced"
    } else {
        "Sync Disabled"
    };
    let ptw = measure_text_styled(12.0, UiFont::Medium, pill_text);
    let pill = rect(
        tx.saturating_add(tw + 14),
        y.saturating_add((row_h - 24) / 2),
        ptw + 34,
        24,
    );
    if let Some(vp) = p {
        let cy = f64::from(y) + f64::from(row_h) * 0.5;
        draw_icon(
            vp,
            UiIcon::RotateCcw,
            f64::from(x + 11),
            cy,
            22.0,
            1.8,
            pal.text,
        );
        vp.fill_rounded_rect(pill, PILL_RADIUS, pal.tint);
        vp.fill_circle(f64::from(pill.x + 12), f64::from(pill.y) + 12.0, 3.0, acc);
    }
    let pty = vertical_center_text_y(pill.y, pill.height, 12.0, UiFont::Medium);
    emit_text(
        sc,
        st,
        pill.x + 22,
        pty,
        pill.width.saturating_sub(28),
        12.0,
        UiFont::Medium,
        acc,
        pill_text,
    );

    let sub_y = y.saturating_add(row_h + 8);
    let sub = "Synchronize bookmarks, tabs, history, passwords, and extensions across your devices with zero-knowledge encryption.";
    emit_text(
        sc,
        st,
        x,
        sub_y,
        w,
        13.0,
        UiFont::Regular,
        pal.text_muted,
        sub,
    );
    sub_y.saturating_add(36)
}

#[allow(clippy::too_many_arguments)]
fn build_encryption_card(
    p: Option<&mut VectorPainter>,
    sc: &mut PageScene,
    st: &mut Vec<StyledLabel>,
    enabled: bool,
    x: u32,
    y: u32,
    w: u32,
    pal: &ShellPalette,
    acc: [u8; 4],
) -> u32 {
    let card = rect(x, y, w, 128);
    let badge = rect(card.x + 20, card.y + 46, 40, 40);
    let sw = rect(card.x + card.width.saturating_sub(56), badge.y + 9, 36, 21);
    if let Some(vp) = p {
        vp.fill_rounded_rect(card, 14.0, lerp_rgba(pal.panel, pal.tint, 0.25));
        vp.stroke_rounded_rect(card, 14.0, 1.0, pal.divider);
        vp.fill_rounded_rect(badge, 10.0, pal.tint);
        draw_icon(
            vp,
            UiIcon::Lock,
            f64::from(badge.x + 20),
            f64::from(badge.y + 20),
            18.0,
            1.8,
            acc,
        );
        let track = if enabled { acc } else { pal.divider };
        let knob = if enabled { pal.on_accent } else { pal.text };
        let kcx = if enabled {
            f64::from(sw.x + sw.width) - 10.5
        } else {
            f64::from(sw.x) + 10.5
        };
        vp.fill_rounded_rect(sw, PILL_RADIUS, track);
        vp.fill_circle(kcx, f64::from(sw.y) + 10.5, 7.5, knob);
    }
    sc.hit(sw, InternalHitTarget::ToggleSyncEnabled);

    let tx = card.x + 74;
    let tw = sw.x.saturating_sub(tx + 16);
    emit_text(
        sc,
        st,
        card.x + 20,
        card.y + 16,
        card.width.saturating_sub(40),
        14.0,
        UiFont::SemiBold,
        pal.text,
        "Encryption & Privacy",
    );
    emit_text(
        sc,
        st,
        tx,
        card.y + 48,
        tw,
        13.5,
        UiFont::SemiBold,
        pal.text,
        "End-to-End Encryption (E2E)",
    );
    emit_text(
        sc,
        st,
        tx,
        card.y + 68,
        tw,
        12.0,
        UiFont::Regular,
        pal.text_muted,
        "All sync data is encrypted on your device before sending. Browsr cannot read your data.",
    );
    emit_text(
        sc,
        st,
        tx,
        card.y + 98,
        card.width.saturating_sub(94),
        12.0,
        UiFont::Medium,
        pal.text,
        "View Encryption Key   \u{00b7}   Recovery Backup",
    );
    card.y.saturating_add(card.height + 22)
}

#[allow(clippy::too_many_arguments)]
fn build_sync_backend_section(
    mut p: Option<&mut VectorPainter>,
    sc: &mut PageScene,
    st: &mut Vec<StyledLabel>,
    sync: &SyncSettingsUiState,
    x: u32,
    mut y: u32,
    w: u32,
    pal: &ShellPalette,
    acc: [u8; 4],
) -> u32 {
    emit_text(
        sc,
        st,
        x,
        y,
        w,
        11.0,
        UiFont::SemiBold,
        pal.text_muted,
        "SYNC BACKEND",
    );
    y = y.saturating_add(16);
    emit_text(
        sc,
        st,
        x,
        y,
        w,
        12.0,
        UiFont::Regular,
        pal.text_muted,
        "Choose where your synchronized data is stored",
    );
    y = y.saturating_add(26);
    y = build_sync_backend_cards(p.as_deref_mut(), sc, st, sync.backend, x, y, w, pal, acc);
    build_backend_detail_strip(p, sc, st, sync, x, y, w, pal, acc)
}

#[allow(clippy::too_many_arguments)]
fn build_sync_backend_cards(
    mut p: Option<&mut VectorPainter>,
    sc: &mut PageScene,
    st: &mut Vec<StyledLabel>,
    selected: SyncBackendOption,
    x: u32,
    y: u32,
    w: u32,
    pal: &ShellPalette,
    acc: [u8; 4],
) -> u32 {
    let (gap_x, gap_y, card_h) = (14u32, 12u32, 64u32);
    let card_w = w.saturating_sub(gap_x) / 2;
    for (idx, &opt) in SyncBackendOption::ALL.iter().enumerate() {
        let (col, row) = ((idx as u32) % 2, (idx as u32) / 2);
        let card = rect(
            x + col * (card_w + gap_x),
            y + row * (card_h + gap_y),
            card_w,
            card_h,
        );
        let active = selected == opt;
        let (icon, label, desc) = backend_meta(opt);
        let ibox = rect(card.x + 14, card.y + (card_h - 34) / 2, 34, 34);
        let right_res = if active { 92 } else { 14 };
        if let Some(vp) = p.as_deref_mut() {
            let (bg, border, bw, box_bg, ic_fg) = if active {
                (
                    lerp_rgba(pal.panel, pal.tint, 0.35),
                    acc,
                    1.5,
                    pal.tint,
                    acc,
                )
            } else {
                (pal.panel, pal.divider, 1.0, pal.bg, pal.text_muted)
            };
            vp.fill_rounded_rect(card, 12.0, bg);
            vp.stroke_rounded_rect(card, 12.0, bw, border);
            vp.fill_rounded_rect(ibox, 8.0, box_bg);
            draw_icon(
                vp,
                icon,
                f64::from(ibox.x + 17),
                f64::from(ibox.y + 17),
                16.0,
                1.75,
                ic_fg,
            );
            if active {
                paint_active_badge(vp, sc, st, card, pal, acc);
            }
        } else if active {
            let pill = rect(card.x + card.width.saturating_sub(90), card.y + 21, 48, 22);
            emit_text_centered(sc, st, pill, 11.5, UiFont::Medium, acc, "Active");
        }
        let tx = ibox.x + ibox.width + 12;
        let tw = (card.x + card.width).saturating_sub(tx + right_res);
        emit_text(
            sc,
            st,
            tx,
            card.y + 15,
            tw,
            13.0,
            UiFont::SemiBold,
            pal.text,
            label,
        );
        emit_text(
            sc,
            st,
            tx,
            card.y + 34,
            tw,
            11.5,
            UiFont::Regular,
            pal.text_muted,
            desc,
        );
        sc.hit(card, InternalHitTarget::SelectSyncBackend(opt));
    }
    y.saturating_add(card_h * 2 + gap_y + 12)
}

fn paint_active_badge(
    vp: &mut VectorPainter,
    sc: &mut PageScene,
    st: &mut Vec<StyledLabel>,
    card: PixelRect,
    pal: &ShellPalette,
    acc: [u8; 4],
) {
    let cx = f64::from((card.x + card.width).saturating_sub(24));
    let cy = f64::from(card.y) + f64::from(card.height) * 0.5;
    vp.fill_circle(cx, cy, 10.0, acc);
    draw_icon(vp, UiIcon::Check, cx, cy, 12.0, 2.2, pal.on_accent);
    let pill = rect(
        (card.x + card.width).saturating_sub(90),
        card.y + (card.height - 22) / 2,
        48,
        22,
    );
    vp.fill_rounded_rect(pill, PILL_RADIUS, pal.tint);
    emit_text_centered(sc, st, pill, 11.5, UiFont::Medium, acc, "Active");
}

#[allow(clippy::too_many_arguments)]
fn build_backend_detail_strip(
    p: Option<&mut VectorPainter>,
    sc: &mut PageScene,
    st: &mut Vec<StyledLabel>,
    sync: &SyncSettingsUiState,
    x: u32,
    y: u32,
    w: u32,
    pal: &ShellPalette,
    acc: [u8; 4],
) -> u32 {
    let strip = rect(x, y, w, 58);
    let (label, value, action) = backend_detail_meta(sync.backend);
    let vw = measure_text_styled(13.0, UiFont::Medium, value);
    let dot_x = strip.x + 18 + vw + 12;
    let (status_lbl, status_fg) = if sync.enabled {
        ("Connected", acc)
    } else {
        ("Standby", pal.text_muted)
    };
    if let Some(vp) = p {
        vp.fill_rounded_rect(strip, 12.0, pal.panel);
        vp.stroke_rounded_rect(strip, 12.0, 1.0, pal.divider);
        vp.fill_circle(f64::from(dot_x), f64::from(strip.y + 37), 3.0, status_fg);
    }
    let aw = measure_text_styled(12.5, UiFont::Medium, action);
    let ax = (strip.x + strip.width).saturating_sub(aw + 18);
    let ay = vertical_center_text_y(strip.y, strip.height, 12.5, UiFont::Medium);
    emit_text(sc, st, ax, ay, aw + 4, 12.5, UiFont::Medium, acc, action);
    emit_text(
        sc,
        st,
        strip.x + 18,
        strip.y + 11,
        ax.saturating_sub(strip.x + 32),
        11.5,
        UiFont::Regular,
        pal.text_muted,
        label,
    );
    emit_text(
        sc,
        st,
        strip.x + 18,
        strip.y + 29,
        vw + 4,
        13.0,
        UiFont::Medium,
        pal.text,
        value,
    );
    emit_text(
        sc,
        st,
        dot_x + 8,
        strip.y + 30,
        ax.saturating_sub(dot_x + 16),
        12.0,
        UiFont::Medium,
        status_fg,
        status_lbl,
    );
    strip.y.saturating_add(strip.height + 22)
}

#[allow(clippy::too_many_arguments)]
fn build_sync_status_section(
    mut p: Option<&mut VectorPainter>,
    sc: &mut PageScene,
    st: &mut Vec<StyledLabel>,
    sync: &SyncSettingsUiState,
    x: u32,
    mut y: u32,
    w: u32,
    pal: &ShellPalette,
    acc: [u8; 4],
) -> u32 {
    emit_text(
        sc,
        st,
        x,
        y,
        w,
        11.0,
        UiFont::SemiBold,
        pal.text_muted,
        "SYNC STATUS & CONNECTED DEVICES",
    );
    y = y.saturating_add(24);
    let card = rect(x, y, w, 88);
    let div_x = card.x + 185;
    if let Some(vp) = p.as_deref_mut() {
        vp.fill_rounded_rect(card, 12.0, pal.panel);
        vp.stroke_rounded_rect(card, 12.0, 1.0, pal.divider);
        vp.fill_rounded_rect_f64(
            f64::from(div_x),
            f64::from(card.y + 14),
            1.0,
            f64::from(card.height - 28),
            0.0,
            pal.divider,
        );
    }
    let headline = if sync.enabled {
        "Last Synced 2m ago"
    } else {
        "Sync Paused"
    };
    emit_text(
        sc,
        st,
        card.x + 18,
        card.y + 18,
        157,
        14.5,
        UiFont::SemiBold,
        pal.text,
        headline,
    );
    emit_text(
        sc,
        st,
        card.x + 18,
        card.y + 41,
        157,
        11.5,
        UiFont::Regular,
        pal.text_muted,
        format!("{} manual runs today", sync.sync_now_count),
    );
    emit_text(
        sc,
        st,
        card.x + 18,
        card.y + 58,
        157,
        11.5,
        UiFont::Regular,
        pal.text_muted,
        "4 Connected Devices",
    );

    let rx = div_x + 18;
    let max_r = (card.x + card.width).saturating_sub(16);
    paint_device_chips(p.as_deref_mut(), sc, st, rx, card.y + 16, max_r, pal);
    paint_syncing_items_row(p, sc, st, rx, card.y + 54, max_r, pal, acc);
    card.y.saturating_add(card.height + 20)
}

fn paint_device_chips(
    mut p: Option<&mut VectorPainter>,
    sc: &mut PageScene,
    st: &mut Vec<StyledLabel>,
    mut cx: u32,
    cy: u32,
    max_r: u32,
    pal: &ShellPalette,
) {
    let devices = [
        "MacBook Pro",
        "iPhone 15",
        "Linux Workstation",
        "iPad Air",
        "+ Pair New Device",
    ];
    for label in devices {
        let cw = measure_text_styled(11.5, UiFont::Regular, label) + 20;
        if cx + cw > max_r {
            break;
        }
        let chip = rect(cx, cy, cw, 26);
        if let Some(vp) = p.as_deref_mut() {
            vp.fill_rounded_rect(chip, 7.0, pal.bg);
            vp.stroke_rounded_rect(chip, 7.0, 1.0, pal.divider);
        }
        emit_text_centered(sc, st, chip, 11.5, UiFont::Regular, pal.text, label);
        cx += cw + 8;
    }
}

#[allow(clippy::too_many_arguments)]
fn paint_syncing_items_row(
    mut p: Option<&mut VectorPainter>,
    sc: &mut PageScene,
    st: &mut Vec<StyledLabel>,
    mut cx: u32,
    cy: u32,
    max_r: u32,
    pal: &ShellPalette,
    acc: [u8; 4],
) {
    let pw = measure_text_styled(11.5, UiFont::Regular, "Syncing:");
    emit_text(
        sc,
        st,
        cx,
        cy,
        max_r.saturating_sub(cx),
        11.5,
        UiFont::Regular,
        pal.text_muted,
        "Syncing:",
    );
    cx += pw + 10;
    let items = [
        "Bookmarks",
        "Tabs",
        "Passwords",
        "History",
        "Settings",
        "Extensions",
    ];
    for (idx, item) in items.iter().enumerate() {
        let tw = measure_text_styled(11.5, UiFont::Regular, item);
        if cx + tw + if idx == 0 { 14 } else { 26 } > max_r {
            break;
        }
        if idx > 0 {
            emit_text(
                sc,
                st,
                cx,
                cy,
                10,
                11.5,
                UiFont::Regular,
                pal.text_muted,
                "\u{00b7}",
            );
            cx += 10;
        }
        emit_text(
            sc,
            st,
            cx,
            cy,
            tw + 2,
            11.5,
            UiFont::Regular,
            pal.text_muted,
            *item,
        );
        cx += tw + 8;
        if let Some(vp) = p.as_deref_mut() {
            draw_icon(
                vp,
                UiIcon::Check,
                f64::from(cx),
                f64::from(cy + 7),
                10.0,
                2.0,
                acc,
            );
        }
        cx += 10;
    }
}

#[allow(clippy::too_many_arguments)]
fn build_sync_actions_section(
    p: Option<&mut VectorPainter>,
    sc: &mut PageScene,
    st: &mut Vec<StyledLabel>,
    x: u32,
    mut y: u32,
    w: u32,
    pal: &ShellPalette,
    acc: [u8; 4],
) {
    emit_text(
        sc,
        st,
        x,
        y,
        w,
        11.0,
        UiFont::SemiBold,
        pal.text_muted,
        "ACTIONS",
    );
    y = y.saturating_add(24);
    let primary = rect(x, y, 114, 36);
    let reset_btn = rect(primary.x + primary.width + 10, y, 132, 36);
    let export_btn = rect(reset_btn.x + reset_btn.width + 10, y, 148, 36);
    if let Some(vp) = p {
        vp.fill_rounded_rect(primary, 9.0, acc);
        draw_icon(
            vp,
            UiIcon::RotateCcw,
            f64::from(primary.x + 20),
            f64::from(primary.y) + 18.0,
            14.0,
            1.8,
            pal.on_accent,
        );
        for btn in [reset_btn, export_btn] {
            vp.fill_rounded_rect(btn, 9.0, pal.panel);
            vp.stroke_rounded_rect(btn, 9.0, 1.0, pal.divider);
        }
    }
    let sy = vertical_center_text_y(primary.y, primary.height, 13.0, UiFont::Bold);
    emit_text(
        sc,
        st,
        primary.x + 34,
        sy,
        primary.width - 42,
        13.0,
        UiFont::Bold,
        pal.on_accent,
        "Sync Now",
    );
    sc.hit(primary, InternalHitTarget::SyncNow);
    emit_text_centered(
        sc,
        st,
        reset_btn,
        13.0,
        UiFont::Regular,
        pal.text,
        "Reset Sync Data",
    );
    emit_text_centered(
        sc,
        st,
        export_btn,
        13.0,
        UiFont::Regular,
        pal.text,
        "Export Sync Config",
    );
}
