//! Interactive hover, press, focus, and smooth transition state for browser chrome.

use std::time::Instant;

use crate::chrome::ChromeHitTarget;
use crate::model::{ShellState, SidebarMode};
use crate::tokens::{
    MOTION_MENU_MS, MOTION_SHEET_MS, SIDEBAR_COMPACT_WIDTH, SIDEBAR_EXPANDED_WIDTH, ease_standard,
};

const SETTLE_EPSILON: f32 = 0.005;
const SIDEBAR_SETTLE_PX: f32 = 0.25;

/// Tracks hover/press targets and animated transition values for desktop chrome.
#[derive(Debug, Clone, PartialEq)]
pub struct UiInteractionState {
    /// Currently hovered chrome target, if any.
    pub hovered: Option<ChromeHitTarget>,
    /// Currently pressed chrome target, if any.
    pub pressed: Option<ChromeHitTarget>,
    /// Animated sidebar width in logical pixels.
    pub sidebar_width_px: f32,
    /// Animated popover opacity in `[0.0, 1.0]`.
    pub popover_alpha: f32,
    /// Animated omnibox focus interpolation factor in `[0.0, 1.0]`.
    pub omnibox_focus_t: f32,
    /// Timestamp of the previous animation tick.
    pub last_tick: Option<Instant>,
    /// Disable transition interpolation and snap immediately when true.
    pub reduced_motion: bool,
    /// Active asynchronous file dialog request identifier, if one is in flight.
    pub active_dialog_request: Option<u64>,
    target_sidebar_width_px: f32,
    target_popover_alpha: f32,
    target_omnibox_focus_t: f32,
}

impl Default for UiInteractionState {
    fn default() -> Self {
        Self {
            hovered: None,
            pressed: None,
            sidebar_width_px: SIDEBAR_EXPANDED_WIDTH as f32,
            popover_alpha: 0.0,
            omnibox_focus_t: 0.0,
            last_tick: None,
            reduced_motion: false,
            active_dialog_request: None,
            target_sidebar_width_px: SIDEBAR_EXPANDED_WIDTH as f32,
            target_popover_alpha: 0.0,
            target_omnibox_focus_t: 0.0,
        }
    }
}

impl UiInteractionState {
    /// Construct a settled interaction state matching `state` with no active animations.
    #[must_use]
    pub fn settled_for(state: &ShellState) -> Self {
        let sidebar_w = target_sidebar_width(state.sidebar_mode);
        let popover = if state.profile_switcher.open || state.command_palette.open {
            1.0
        } else {
            0.0
        };
        let focus = if state.omnibox.focused { 1.0 } else { 0.0 };
        Self {
            hovered: None,
            pressed: None,
            sidebar_width_px: sidebar_w,
            popover_alpha: popover,
            omnibox_focus_t: focus,
            last_tick: None,
            reduced_motion: false,
            active_dialog_request: None,
            target_sidebar_width_px: sidebar_w,
            target_popover_alpha: popover,
            target_omnibox_focus_t: focus,
        }
    }

    /// Update animation target values. When `reduced_motion` is enabled, values snap immediately.
    pub fn set_targets(&mut self, sidebar_width_px: f32, popover_alpha: f32, omnibox_focus_t: f32) {
        self.target_sidebar_width_px = if sidebar_width_px.is_finite() {
            sidebar_width_px.max(0.0)
        } else {
            0.0
        };
        self.target_popover_alpha = if popover_alpha.is_finite() {
            popover_alpha.clamp(0.0, 1.0)
        } else {
            0.0
        };
        self.target_omnibox_focus_t = if omnibox_focus_t.is_finite() {
            omnibox_focus_t.clamp(0.0, 1.0)
        } else {
            0.0
        };
        if self.reduced_motion {
            self.sidebar_width_px = self.target_sidebar_width_px;
            self.popover_alpha = self.target_popover_alpha;
            self.omnibox_focus_t = self.target_omnibox_focus_t;
            self.last_tick = None;
        }
    }

    /// Sync animation targets from the current [`ShellState`].
    pub fn sync_from_state(&mut self, state: &ShellState) {
        let sidebar_w = target_sidebar_width(state.sidebar_mode);
        let popover = if state.profile_switcher.open || state.command_palette.open {
            1.0
        } else {
            0.0
        };
        let focus = if state.omnibox.focused { 1.0 } else { 0.0 };
        self.set_targets(sidebar_w, popover, focus);
    }

    /// Return `true` when any animated property has not yet settled to its target.
    #[must_use]
    pub fn is_animating(&self) -> bool {
        if self.reduced_motion {
            return false;
        }
        (self.sidebar_width_px - self.target_sidebar_width_px).abs() > SIDEBAR_SETTLE_PX
            || (self.popover_alpha - self.target_popover_alpha).abs() > SETTLE_EPSILON
            || (self.omnibox_focus_t - self.target_omnibox_focus_t).abs() > SETTLE_EPSILON
    }

    /// Advance animations to `now`.
    ///
    /// Returns `false` when all properties are settled within `0.005` (`0.25px` for sidebar width),
    /// allowing `winit` to return to `ControlFlow::Wait`.
    pub fn step(&mut self, now: Instant) -> bool {
        if self.reduced_motion {
            self.sidebar_width_px = self.target_sidebar_width_px;
            self.popover_alpha = self.target_popover_alpha;
            self.omnibox_focus_t = self.target_omnibox_focus_t;
            self.last_tick = None;
            return false;
        }
        let dt_ms = match self.last_tick {
            Some(prev) => now.saturating_duration_since(prev).as_secs_f32() * 1000.0,
            None => 0.0,
        };
        self.last_tick = Some(now);
        if dt_ms > 0.0 {
            let sidebar_k = ease_standard((dt_ms / MOTION_SHEET_MS).clamp(0.0, 1.0));
            let menu_k = ease_standard((dt_ms / MOTION_MENU_MS).clamp(0.0, 1.0));
            self.sidebar_width_px = approach(
                self.sidebar_width_px,
                self.target_sidebar_width_px,
                sidebar_k,
                SIDEBAR_SETTLE_PX,
            );
            self.popover_alpha = approach(
                self.popover_alpha,
                self.target_popover_alpha,
                menu_k,
                SETTLE_EPSILON,
            );
            self.omnibox_focus_t = approach(
                self.omnibox_focus_t,
                self.target_omnibox_focus_t,
                menu_k,
                SETTLE_EPSILON,
            );
        }
        let active = self.is_animating();
        if !active {
            self.sidebar_width_px = self.target_sidebar_width_px;
            self.popover_alpha = self.target_popover_alpha;
            self.omnibox_focus_t = self.target_omnibox_focus_t;
            self.last_tick = None;
        }
        active
    }

    /// Return `true` when `target` is currently hovered.
    #[must_use]
    pub fn is_hovered(&self, target: &ChromeHitTarget) -> bool {
        self.hovered.as_ref() == Some(target)
    }

    /// Return `true` when `target` is currently pressed.
    #[must_use]
    pub fn is_pressed(&self, target: &ChromeHitTarget) -> bool {
        self.pressed.as_ref() == Some(target)
    }

    /// Update hovered chrome target (ignoring content panes). Returns `true` if it changed.
    pub fn update_hover(&mut self, hit: Option<&ChromeHitTarget>) -> bool {
        let next = hit
            .filter(|t| !matches!(t, ChromeHitTarget::ContentPane { .. }))
            .cloned();
        if self.hovered != next {
            self.hovered = next;
            true
        } else {
            false
        }
    }

    /// Update pressed chrome target (ignoring content panes). Returns `true` if it changed.
    pub fn update_press(&mut self, hit: Option<&ChromeHitTarget>, pressed: bool) -> bool {
        let next = if pressed {
            hit.filter(|t| !matches!(t, ChromeHitTarget::ContentPane { .. }))
                .cloned()
        } else {
            None
        };
        if self.pressed != next {
            self.pressed = next;
            true
        } else {
            false
        }
    }
}

fn target_sidebar_width(mode: SidebarMode) -> f32 {
    match mode {
        SidebarMode::VerticalExpanded => SIDEBAR_EXPANDED_WIDTH as f32,
        SidebarMode::VerticalCompact => SIDEBAR_COMPACT_WIDTH as f32,
        SidebarMode::TopTabStrip | SidebarMode::AutoHide => 0.0,
    }
}

fn approach(current: f32, target: f32, k: f32, epsilon: f32) -> f32 {
    let delta = target - current;
    if delta.abs() <= epsilon {
        return target;
    }
    let next = current + delta * k;
    if (target - next).abs() <= epsilon {
        target
    } else {
        next
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    #[test]
    fn ease_standard_bounds_and_curve() {
        assert_eq!(ease_standard(-0.5), 0.0);
        assert_eq!(ease_standard(0.0), 0.0);
        assert_eq!(ease_standard(1.0), 1.0);
        assert_eq!(ease_standard(1.5), 1.0);
        assert_eq!(ease_standard(f32::NAN), 0.0);

        let early = ease_standard(0.2);
        let mid = ease_standard(0.5);
        let late = ease_standard(0.8);
        // Fast-out deceleration curve stays well above linear y=t.
        assert!(early > 0.2, "expected early > 0.2, got {early}");
        assert!(mid > early && mid > 0.5, "expected mid > 0.5, got {mid}");
        assert!(
            late > mid && late < 1.0,
            "expected late in (mid, 1), got {late}"
        );
    }

    #[test]
    fn step_converges_and_reports_settled() {
        let mut ui = UiInteractionState::default();
        ui.set_targets(SIDEBAR_COMPACT_WIDTH as f32, 1.0, 1.0);
        assert!(ui.is_animating());

        let mut now = Instant::now();
        let mut still_running = ui.step(now);
        assert!(still_running);

        for _ in 0..40 {
            now += Duration::from_millis(16);
            still_running = ui.step(now);
            if !still_running {
                break;
            }
        }
        assert!(!still_running, "expected animation to settle");
        assert!((ui.popover_alpha - 1.0).abs() <= SETTLE_EPSILON);
        assert!((ui.omnibox_focus_t - 1.0).abs() <= SETTLE_EPSILON);
        assert!((ui.sidebar_width_px - SIDEBAR_COMPACT_WIDTH as f32).abs() <= SIDEBAR_SETTLE_PX);
        assert!(ui.last_tick.is_none());
    }

    #[test]
    fn reduced_motion_snaps_immediately() {
        let mut ui = UiInteractionState {
            reduced_motion: true,
            ..UiInteractionState::default()
        };
        ui.set_targets(SIDEBAR_COMPACT_WIDTH as f32, 1.0, 1.0);
        assert_eq!(ui.sidebar_width_px, SIDEBAR_COMPACT_WIDTH as f32);
        assert_eq!(ui.popover_alpha, 1.0);
        assert_eq!(ui.omnibox_focus_t, 1.0);
        assert!(!ui.step(Instant::now()));
    }
}
