//! Permission prompt queue and persisted permission row models for shell chrome.

use std::sync::LazyLock;
use std::time::Instant;

use axp_browser_proto::{PermissionDecision, PermissionKind, ShellControlCommand};

use crate::model::ShellState;
use crate::shell::font_bitmap::{GLYPH_H, draw_text_rgba_scaled};
use crate::shell::layout::PixelRect;
use crate::shell::paint::ShellPalette;
use crate::shell::vector::{VectorPainter, clamp_scale_factor, scale_u32};

const PERMISSION_BAR_H: u32 = 36;
const PERMISSION_BTN_H: u32 = 24;
const PERMISSION_BTN_GAP: u32 = 8;
const PERMISSION_BTN_W_ALLOW: u32 = 64;
const PERMISSION_BTN_W_ALLOW_ONCE: u32 = 92;
const PERMISSION_BTN_W_BLOCK: u32 = 64;
const STATUS_PILL_H: u32 = 26;

/// Minimum time a permission prompt must stay visible before an Allow click is accepted.
///
/// Mitigates clickjacking where a page triggers a prompt directly under the user's cursor.
pub const PERMISSION_ALLOW_GUARD_MS: u64 = 400;

/// Maximum number of pending permission prompts queued simultaneously for a single tab.
pub const MAX_PENDING_PERMISSIONS_PER_TAB: usize = 4;

/// Active or queued permission prompt awaiting a human decision in the shell UI.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingPermissionPrompt {
    /// Opaque host request identifier used to correlate approvals or cancellations.
    pub request_id: String,
    /// Tab identifier that triggered the permission request.
    pub tab_id: u64,
    /// Requesting frame origin.
    pub origin: String,
    /// Top-level site owning the tab.
    pub top_site: String,
    /// Requested permission category.
    pub kind: PermissionKind,
    /// Monotonic timestamp (milliseconds) when the prompt was first shown.
    pub shown_at_ms: u64,
}

/// Display row for a persisted site permission decision on `browsr://settings`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredPermissionRow {
    /// Top-level site key.
    pub top_site: String,
    /// Requesting origin.
    pub origin: String,
    /// Permission category.
    pub kind: PermissionKind,
    /// Stored human decision.
    pub decision: PermissionDecision,
}

/// Bounded queue of pending human permission prompts across tabs.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PermissionQueue {
    prompts: Vec<PendingPermissionPrompt>,
}

impl PermissionQueue {
    /// Construct an empty permission queue.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            prompts: Vec::new(),
        }
    }

    /// Enqueue `prompt` unless a duplicate `(tab_id, origin, kind)` is already queued
    /// or `tab_id` has reached [`MAX_PENDING_PERMISSIONS_PER_TAB`].
    ///
    /// Returns `true` when the prompt was inserted.
    pub fn push(&mut self, prompt: PendingPermissionPrompt) -> bool {
        let duplicate = self.prompts.iter().any(|existing| {
            existing.tab_id == prompt.tab_id
                && existing.origin == prompt.origin
                && existing.kind == prompt.kind
        });
        if duplicate {
            return false;
        }
        let tab_count = self
            .prompts
            .iter()
            .filter(|existing| existing.tab_id == prompt.tab_id)
            .count();
        if tab_count >= MAX_PENDING_PERMISSIONS_PER_TAB {
            return false;
        }
        self.prompts.push(prompt);
        true
    }

    /// Cancel and remove the queued prompt matching `request_id`.
    ///
    /// Returns `true` when a matching prompt was removed.
    pub fn cancel_by_id(&mut self, request_id: &str) -> bool {
        let prev_len = self.prompts.len();
        self.prompts.retain(|p| p.request_id != request_id);
        self.prompts.len() != prev_len
    }

    /// Remove all queued prompts associated with `tab_id`.
    ///
    /// Returns the number of removed prompts.
    pub fn clear_tab(&mut self, tab_id: u64) -> usize {
        let prev_len = self.prompts.len();
        self.prompts.retain(|p| p.tab_id != tab_id);
        prev_len.saturating_sub(self.prompts.len())
    }

    /// Remove all queued prompts across all tabs.
    pub fn clear(&mut self) {
        self.prompts.clear();
    }

    /// Return the frontmost queued prompt for `tab_id`, if any.
    #[must_use]
    pub fn active_for_tab(&self, tab_id: u64) -> Option<&PendingPermissionPrompt> {
        self.prompts.iter().find(|p| p.tab_id == tab_id)
    }

    /// Return `true` when `prompt` has been visible for at least
    /// [`PERMISSION_ALLOW_GUARD_MS`] milliseconds.
    #[must_use]
    pub const fn can_accept_allow(prompt: &PendingPermissionPrompt, now_ms: u64) -> bool {
        now_ms.saturating_sub(prompt.shown_at_ms) >= PERMISSION_ALLOW_GUARD_MS
    }

    /// Return the total number of queued prompts across all tabs.
    #[must_use]
    pub fn pending_count(&self) -> usize {
        self.prompts.len()
    }
}

/// Hit-test target for buttons rendered inside the permission infobar.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PermissionBarHitTarget {
    /// Persist allow decision for the requesting origin and permission kind.
    Allow,
    /// Allow the permission request once without persisting.
    AllowOnce,
    /// Block the permission request.
    Block,
}

/// Compute the bounding rectangle of the permission infobar anchored inside `content`.
#[must_use]
pub fn permission_infobar_rect_in_content(content: PixelRect, top_y: f32) -> PixelRect {
    let margin = 8_u32;
    let bar_w = content.width.saturating_sub(margin * 2);
    let y = if top_y.is_finite() && top_y >= 0.0 {
        top_y as u32
    } else {
        0
    };
    PixelRect {
        x: content.x.saturating_add(margin),
        y: y.saturating_add(6),
        width: bar_w,
        height: PERMISSION_BAR_H,
    }
}

/// Compute the bounding rectangle of the permission infobar anchored at `top_y`.
#[must_use]
pub fn permission_infobar_rect(width: u32, top_y: f32) -> PixelRect {
    permission_infobar_rect_in_content(
        PixelRect {
            x: 0,
            y: 0,
            width,
            height: 0,
        },
        top_y,
    )
}

fn permission_button_rects(bar: PixelRect) -> (PixelRect, PixelRect, PixelRect) {
    let y = bar.y + (bar.height.saturating_sub(PERMISSION_BTN_H)) / 2;
    let right = bar.x + bar.width;
    let block_x = right.saturating_sub(10 + PERMISSION_BTN_W_BLOCK);
    let allow_once_x = block_x.saturating_sub(PERMISSION_BTN_GAP + PERMISSION_BTN_W_ALLOW_ONCE);
    let allow_x = allow_once_x.saturating_sub(PERMISSION_BTN_GAP + PERMISSION_BTN_W_ALLOW);
    (
        PixelRect {
            x: allow_x,
            y,
            width: PERMISSION_BTN_W_ALLOW,
            height: PERMISSION_BTN_H,
        },
        PixelRect {
            x: allow_once_x,
            y,
            width: PERMISSION_BTN_W_ALLOW_ONCE,
            height: PERMISSION_BTN_H,
        },
        PixelRect {
            x: block_x,
            y,
            width: PERMISSION_BTN_W_BLOCK,
            height: PERMISSION_BTN_H,
        },
    )
}

fn point_in_rect(r: PixelRect, x: f32, y: f32) -> bool {
    let rx = r.x as f32;
    let ry = r.y as f32;
    x >= rx && x < rx + r.width as f32 && y >= ry && y < ry + r.height as f32
}

/// Hit-test a coordinate `(x, y)` against the active permission infobar buttons.
#[must_use]
pub fn hit_test_permission_infobar(
    state: &ShellState,
    width: u32,
    top_y: f32,
    x: f32,
    y: f32,
) -> Option<PermissionBarHitTarget> {
    let tab_id = state.active_tab()?.tab_id;
    let _prompt = state.permissions.active_for_tab(tab_id)?;
    let bar = permission_infobar_rect(width, top_y);
    let (allow, allow_once, block) = permission_button_rects(bar);
    if point_in_rect(allow, x, y) {
        Some(PermissionBarHitTarget::Allow)
    } else if point_in_rect(allow_once, x, y) {
        Some(PermissionBarHitTarget::AllowOnce)
    } else if point_in_rect(block, x, y) {
        Some(PermissionBarHitTarget::Block)
    } else {
        None
    }
}

/// Paint the vector chrome for the active tab's permission infobar.
#[allow(clippy::too_many_arguments)]
pub(crate) fn paint_permission_infobar(
    painter: &mut VectorPainter,
    state: &ShellState,
    content: PixelRect,
    top_y: f32,
    palette: &ShellPalette,
    accent: [u8; 4],
    now_ms: u64,
) {
    let Some(tab_id) = state.active_tab().map(|t| t.tab_id) else {
        return;
    };
    let Some(prompt) = state.permissions.active_for_tab(tab_id) else {
        return;
    };
    let bar = permission_infobar_rect_in_content(content, top_y);
    if bar.width == 0 {
        return;
    }
    painter.fill_rounded_rect(bar, 8.0, palette.overlay_bg);
    painter.stroke_rounded_rect(bar, 8.0, 1.0, palette.overlay_border);

    let (allow, allow_once, block) = permission_button_rects(bar);
    let allow_ready = PermissionQueue::can_accept_allow(prompt, now_ms);
    let allow_bg = if allow_ready {
        accent
    } else {
        [accent[0], accent[1], accent[2], 100]
    };
    let once_bg = if allow_ready {
        palette.hover_bg
    } else {
        [
            palette.hover_bg[0],
            palette.hover_bg[1],
            palette.hover_bg[2],
            120,
        ]
    };
    painter.fill_rounded_rect(allow, 6.0, allow_bg);
    painter.fill_rounded_rect(allow_once, 6.0, once_bg);
    painter.stroke_rounded_rect(allow_once, 6.0, 1.0, palette.overlay_border);
    painter.fill_rounded_rect(block, 6.0, palette.hover_bg);
    painter.stroke_rounded_rect(block, 6.0, 1.0, palette.overlay_border);
}

/// Draw text labels inside the active tab's permission infobar.
#[allow(clippy::too_many_arguments)]
pub(crate) fn paint_permission_infobar_labels(
    buf: &mut [u8],
    width: u32,
    height: u32,
    content: PixelRect,
    state: &ShellState,
    top_y: f32,
    palette: &ShellPalette,
    now_ms: u64,
    s: f32,
) {
    let Some(tab_id) = state.active_tab().map(|t| t.tab_id) else {
        return;
    };
    let Some(prompt) = state.permissions.active_for_tab(tab_id) else {
        return;
    };
    let bar = permission_infobar_rect_in_content(content, top_y);
    if bar.width == 0 {
        return;
    }
    let text_y = bar.y + (bar.height.saturating_sub(GLYPH_H)) / 2;
    let label = format!("{} requests {:?}", prompt.origin, prompt.kind);
    draw_text_rgba_scaled(
        buf,
        width,
        height,
        scale_u32(bar.x + 12, s),
        scale_u32(text_y, s),
        scale_u32(bar.width.saturating_sub(260), s),
        s,
        palette.text,
        &label,
    );

    let (allow, allow_once, block) = permission_button_rects(bar);
    let allow_ready = PermissionQueue::can_accept_allow(prompt, now_ms);
    let btn_y = allow.y + (allow.height.saturating_sub(GLYPH_H)) / 2;
    let allow_fg = if allow_ready {
        palette.on_accent
    } else {
        palette.text_muted
    };
    let once_fg = if allow_ready {
        palette.text
    } else {
        palette.text_muted
    };
    draw_text_rgba_scaled(
        buf,
        width,
        height,
        scale_u32(allow.x + 12, s),
        scale_u32(btn_y, s),
        scale_u32(allow.width, s),
        s,
        allow_fg,
        "Allow",
    );
    draw_text_rgba_scaled(
        buf,
        width,
        height,
        scale_u32(allow_once.x + 8, s),
        scale_u32(btn_y, s),
        scale_u32(allow_once.width, s),
        s,
        once_fg,
        "Allow Once",
    );
    draw_text_rgba_scaled(
        buf,
        width,
        height,
        scale_u32(block.x + 12, s),
        scale_u32(btn_y, s),
        scale_u32(block.width, s),
        s,
        palette.text,
        "Block",
    );
}

/// Hit-test target for compact status pills rendered below the chrome or permission bar.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StatusBannerHitTarget {
    /// Apply a downloaded update on restart.
    ApplyUpdate,
    /// Dismiss the update-ready status banner.
    DismissUpdate,
    /// Allow autoplay for the blocked site.
    AllowAutoplay,
    /// Dismiss the autoplay-blocked status banner.
    DismissAutoplay,
}

fn status_banner_rects(
    state: &ShellState,
    width: u32,
    top_y: f32,
) -> (Option<PixelRect>, Option<PixelRect>) {
    let mut y = if top_y.is_finite() && top_y >= 0.0 {
        (top_y as u32).saturating_add(6)
    } else {
        6
    };
    let update = if state.update_ready.is_some() {
        let pill = PixelRect {
            x: 12,
            y,
            width: 260.min(width.saturating_sub(24)),
            height: STATUS_PILL_H,
        };
        y = y.saturating_add(STATUS_PILL_H + 6);
        Some(pill)
    } else {
        None
    };
    let autoplay = state.autoplay_blocked.as_ref().map(|_| PixelRect {
        x: 12,
        y,
        width: 150.min(width.saturating_sub(24)),
        height: STATUS_PILL_H,
    });
    (update, autoplay)
}

/// Hit-test a coordinate `(x, y)` against the active status banner pills.
#[must_use]
pub fn hit_test_status_banners(
    state: &ShellState,
    width: u32,
    top_y: f32,
    x: f32,
    y: f32,
) -> Option<StatusBannerHitTarget> {
    let (update, autoplay) = status_banner_rects(state, width, top_y);
    if let Some(pill) = update
        && point_in_rect(pill, x, y)
    {
        let dismiss_x = (pill.x + pill.width).saturating_sub(24) as f32;
        return Some(if x >= dismiss_x {
            StatusBannerHitTarget::DismissUpdate
        } else {
            StatusBannerHitTarget::ApplyUpdate
        });
    }
    if let Some(pill) = autoplay
        && point_in_rect(pill, x, y)
    {
        let dismiss_x = (pill.x + pill.width).saturating_sub(24) as f32;
        return Some(if x >= dismiss_x {
            StatusBannerHitTarget::DismissAutoplay
        } else {
            StatusBannerHitTarget::AllowAutoplay
        });
    }
    None
}

/// Handle a left click against active status banner pills.
///
/// Returns `None` if the click missed all banners, `Some(Some(cmd))` when a control
/// command should be sent, or `Some(None)` when a banner was dismissed without a command.
pub fn take_status_banner_click(
    state: &mut ShellState,
    width: u32,
    top_y: f32,
    x: f32,
    y: f32,
) -> Option<Option<ShellControlCommand>> {
    match hit_test_status_banners(state, width, top_y, x, y)? {
        StatusBannerHitTarget::ApplyUpdate => {
            state.update_ready = None;
            Some(Some(ShellControlCommand::ApplyUpdateOnRestart))
        }
        StatusBannerHitTarget::DismissUpdate => {
            state.update_ready = None;
            Some(None)
        }
        StatusBannerHitTarget::AllowAutoplay => {
            let (tab_id, top_site, origin) = state.autoplay_blocked.take()?;
            Some(Some(ShellControlCommand::SetSitePermission {
                tab_id: Some(tab_id),
                top_site,
                origin,
                kind: PermissionKind::Autoplay,
                decision: PermissionDecision::Allow,
            }))
        }
        StatusBannerHitTarget::DismissAutoplay => {
            state.autoplay_blocked = None;
            Some(None)
        }
    }
}

/// Paint compact status pills for ready updates and blocked autoplay.
pub(crate) fn paint_status_banners(
    painter: &mut VectorPainter,
    state: &ShellState,
    width: u32,
    top_y: f32,
    palette: &ShellPalette,
    accent: [u8; 4],
) {
    let (update, autoplay) = status_banner_rects(state, width, top_y);
    if let Some(pill) = update {
        painter.fill_rounded_rect(pill, 13.0, accent);
    }
    if let Some(pill) = autoplay {
        painter.fill_rounded_rect(pill, 13.0, palette.banner_bg);
        painter.stroke_rounded_rect(pill, 13.0, 1.0, palette.overlay_border);
    }
}

/// Draw text labels for compact status pills.
#[allow(clippy::too_many_arguments)]
pub(crate) fn paint_status_banner_labels(
    buf: &mut [u8],
    width: u32,
    height: u32,
    state: &ShellState,
    top_y: f32,
    palette: &ShellPalette,
    s: f32,
) {
    let mut y = if top_y.is_finite() && top_y >= 0.0 {
        (top_y as u32).saturating_add(6)
    } else {
        6
    };
    if let Some((version, _)) = state.update_ready.as_ref() {
        let msg = format!("Update v{version} ready — restart to apply");
        let text_y = y + (STATUS_PILL_H.saturating_sub(GLYPH_H)) / 2;
        draw_text_rgba_scaled(
            buf,
            width,
            height,
            scale_u32(22, s),
            scale_u32(text_y, s),
            scale_u32(240, s),
            s,
            [255, 255, 255, 255],
            &msg,
        );
        y = y.saturating_add(STATUS_PILL_H + 6);
    }
    if state.autoplay_blocked.is_some() {
        let text_y = y + (STATUS_PILL_H.saturating_sub(GLYPH_H)) / 2;
        draw_text_rgba_scaled(
            buf,
            width,
            height,
            scale_u32(22, s),
            scale_u32(text_y, s),
            scale_u32(130, s),
            s,
            palette.banner_text,
            "Autoplay blocked",
        );
    }
}

/// Paint permission infobar and status banners when active on the current frame.
#[allow(clippy::too_many_arguments)]
pub(crate) fn draw_permission_and_status_bars(
    buf: &mut [u8],
    width: u32,
    height: u32,
    content: PixelRect,
    state: &ShellState,
    top_y: f32,
    palette: &ShellPalette,
    accent: [u8; 4],
    scale: f32,
) {
    let has_perm = state
        .active_tab()
        .is_some_and(|t| state.permissions.active_for_tab(t.tab_id).is_some());
    let has_banner = state.update_ready.is_some() || state.autoplay_blocked.is_some();
    if !has_perm && !has_banner {
        return;
    }
    let s = clamp_scale_factor(scale);
    let logical_w = (width as f32 / s).round().max(1.0) as u32;
    let now_ms = monotonic_now_ms();
    let mut bar_vec = VectorPainter::new(width, height);
    bar_vec.set_scale(s);
    paint_permission_infobar(&mut bar_vec, state, content, top_y, palette, accent, now_ms);
    let banner_y = if has_perm { top_y + 42.0 } else { top_y };
    paint_status_banners(&mut bar_vec, state, logical_w, banner_y, palette, accent);
    bar_vec.render_into_rgba(buf, width, height);
    paint_permission_infobar_labels(
        buf, width, height, content, state, top_y, palette, now_ms, s,
    );
    paint_status_banner_labels(buf, width, height, state, banner_y, palette, s);
}

/// Handle a left click against the active permission infobar.
///
/// Returns `Some(ApprovePermission)` when a decision should be sent,
/// or `None` if the click missed or was blocked by the allow guard.
pub(crate) fn take_permission_bar_click(
    state: &mut ShellState,
    width: u32,
    top_y: f32,
    cx: f32,
    cy: f32,
) -> Option<axp_browser_proto::ShellControlCommand> {
    let btn = hit_test_permission_infobar(state, width, top_y, cx, cy)?;
    let tab_id = state.active_tab().map(|t| t.tab_id)?;
    let prompt = state.permissions.active_for_tab(tab_id)?;
    let now_ms = monotonic_now_ms();
    let is_allow = matches!(
        btn,
        PermissionBarHitTarget::Allow | PermissionBarHitTarget::AllowOnce
    );
    if is_allow && !PermissionQueue::can_accept_allow(prompt, now_ms) {
        return None;
    }
    let (allow, persist) = match btn {
        PermissionBarHitTarget::Allow => (true, true),
        PermissionBarHitTarget::AllowOnce => (true, false),
        PermissionBarHitTarget::Block => (false, true),
    };
    let (request_id, kind) = (prompt.request_id.clone(), prompt.kind);
    state.permissions.cancel_by_id(&request_id);
    Some(axp_browser_proto::ShellControlCommand::ApprovePermission {
        request_id,
        kind,
        allow,
        persist,
    })
}

/// Return a monotonic timestamp in milliseconds relative to process initialization.
///
/// Offset by [`PERMISSION_ALLOW_GUARD_MS`] so prompts explicitly constructed with
/// `shown_at_ms = 0` (such as deterministic screenshot scenes) render enabled while
/// live prompts enqueued with `monotonic_now_ms()` keep the full clickjacking guard.
#[must_use]
pub fn monotonic_now_ms() -> u64 {
    static START: LazyLock<Instant> = LazyLock::new(Instant::now);
    u64::try_from(START.elapsed().as_millis())
        .unwrap_or(u64::MAX)
        .saturating_add(PERMISSION_ALLOW_GUARD_MS)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_prompt(
        request_id: &str,
        tab_id: u64,
        origin: &str,
        kind: PermissionKind,
        shown_at_ms: u64,
    ) -> PendingPermissionPrompt {
        PendingPermissionPrompt {
            request_id: request_id.to_owned(),
            tab_id,
            origin: origin.to_owned(),
            top_site: origin.to_owned(),
            kind,
            shown_at_ms,
        }
    }

    #[test]
    fn allow_guard_enforces_400ms_delay() {
        let prompt = sample_prompt("r1", 1, "https://a.example", PermissionKind::Camera, 1_000);
        assert!(!PermissionQueue::can_accept_allow(&prompt, 999));
        assert!(!PermissionQueue::can_accept_allow(&prompt, 1_000));
        assert!(!PermissionQueue::can_accept_allow(&prompt, 1_399));
        assert!(PermissionQueue::can_accept_allow(&prompt, 1_400));
        assert!(PermissionQueue::can_accept_allow(&prompt, 2_000));
    }

    #[test]
    fn queue_deduplicates_by_tab_origin_and_kind() {
        let mut q = PermissionQueue::new();
        assert!(q.push(sample_prompt(
            "r1",
            1,
            "https://a.example",
            PermissionKind::Camera,
            10,
        )));
        // Exact same (tab, origin, kind) with a different request_id is rejected.
        assert!(!q.push(sample_prompt(
            "r2",
            1,
            "https://a.example",
            PermissionKind::Camera,
            20,
        )));
        // Different kind on the same tab/origin is accepted.
        assert!(q.push(sample_prompt(
            "r3",
            1,
            "https://a.example",
            PermissionKind::Microphone,
            30,
        )));
        // Same origin and kind on a different tab is accepted.
        assert!(q.push(sample_prompt(
            "r4",
            2,
            "https://a.example",
            PermissionKind::Camera,
            40,
        )));
        assert_eq!(q.pending_count(), 3);
        assert_eq!(
            q.active_for_tab(1).map(|p| p.request_id.as_str()),
            Some("r1")
        );
        assert_eq!(
            q.active_for_tab(2).map(|p| p.request_id.as_str()),
            Some("r4")
        );
    }

    #[test]
    fn queue_caps_pending_prompts_at_four_per_tab() {
        let mut q = PermissionQueue::new();
        let kinds = [
            PermissionKind::Camera,
            PermissionKind::Microphone,
            PermissionKind::Notifications,
            PermissionKind::Geolocation,
        ];
        for (idx, kind) in kinds.into_iter().enumerate() {
            assert!(q.push(sample_prompt(
                &format!("r{idx}"),
                7,
                "https://cap.example",
                kind,
                100,
            )));
        }
        assert!(!q.push(sample_prompt(
            "r-overflow",
            7,
            "https://cap.example",
            PermissionKind::ClipboardRead,
            100,
        )));
        // Other tabs are unaffected by tab 7's cap.
        assert!(q.push(sample_prompt(
            "r-other-tab",
            8,
            "https://cap.example",
            PermissionKind::ClipboardRead,
            100,
        )));
        assert_eq!(q.pending_count(), MAX_PENDING_PERMISSIONS_PER_TAB + 1);
    }

    #[test]
    fn cancel_by_id_and_clear_tab_remove_expected_prompts() {
        let mut q = PermissionQueue::new();
        q.push(sample_prompt(
            "r1",
            1,
            "https://a.example",
            PermissionKind::Camera,
            10,
        ));
        q.push(sample_prompt(
            "r2",
            1,
            "https://b.example",
            PermissionKind::Microphone,
            20,
        ));
        q.push(sample_prompt(
            "r3",
            2,
            "https://a.example",
            PermissionKind::Camera,
            30,
        ));

        assert!(q.cancel_by_id("r1"));
        assert!(!q.cancel_by_id("missing"));
        assert_eq!(
            q.active_for_tab(1).map(|p| p.request_id.as_str()),
            Some("r2")
        );

        assert_eq!(q.clear_tab(1), 1);
        assert_eq!(q.clear_tab(1), 0);
        assert!(q.active_for_tab(1).is_none());
        assert_eq!(q.pending_count(), 1);
    }

    #[test]
    fn hit_test_permission_infobar_hits_all_buttons() {
        let mut state = ShellState::new("default", Some("https://example.com"));
        state.apply_host_tab_sync(
            &[(10, "Example".to_owned(), "https://example.com".to_owned())],
            Some(10),
        );
        let tab_id = 10;
        state.permissions.push(sample_prompt(
            "req-1",
            tab_id,
            "https://example.com",
            PermissionKind::Camera,
            100,
        ));
        let bar = permission_infobar_rect(800, 72.0);
        let (allow, allow_once, block) = permission_button_rects(bar);
        assert_eq!(
            hit_test_permission_infobar(
                &state,
                800,
                72.0,
                (allow.x + allow.width / 2) as f32,
                (allow.y + allow.height / 2) as f32,
            ),
            Some(PermissionBarHitTarget::Allow)
        );
        assert_eq!(
            hit_test_permission_infobar(
                &state,
                800,
                72.0,
                (allow_once.x + allow_once.width / 2) as f32,
                (allow_once.y + allow_once.height / 2) as f32,
            ),
            Some(PermissionBarHitTarget::AllowOnce)
        );
        assert_eq!(
            hit_test_permission_infobar(
                &state,
                800,
                72.0,
                (block.x + block.width / 2) as f32,
                (block.y + block.height / 2) as f32,
            ),
            Some(PermissionBarHitTarget::Block)
        );
        assert_eq!(
            hit_test_permission_infobar(&state, 800, 72.0, 20.0, 80.0),
            None
        );
    }

    #[test]
    fn take_status_banner_click_dispatches_apply_and_allow() {
        let mut state = ShellState::new("default", Some("https://example.com"));
        state.update_ready = Some(("2.0.0".to_owned(), "https://dl.example/2.0.0".to_owned()));
        let cmd = take_status_banner_click(&mut state, 800, 0.0, 40.0, 16.0);
        assert_eq!(cmd, Some(Some(ShellControlCommand::ApplyUpdateOnRestart)));
        assert!(state.update_ready.is_none());

        state.autoplay_blocked = Some((
            7,
            "https://example.com".to_owned(),
            "https://example.com".to_owned(),
        ));
        let cmd = take_status_banner_click(&mut state, 800, 0.0, 40.0, 16.0);
        assert_eq!(
            cmd,
            Some(Some(ShellControlCommand::SetSitePermission {
                tab_id: Some(7),
                top_site: "https://example.com".to_owned(),
                origin: "https://example.com".to_owned(),
                kind: PermissionKind::Autoplay,
                decision: PermissionDecision::Allow,
            }))
        );
        assert!(state.autoplay_blocked.is_none());

        assert_eq!(
            take_status_banner_click(&mut state, 800, 0.0, 40.0, 16.0),
            None
        );
    }
}
