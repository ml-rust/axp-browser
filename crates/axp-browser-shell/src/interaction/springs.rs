//! Damped harmonic spring physics and sub-pixel smooth scrolling for desktop chrome.

use std::time::Instant;

use crate::tokens::SIDEBAR_EXPANDED_WIDTH;

const MAX_SPRING_DT_SECS: f32 = 0.05;
const SUBSTEP_DT_SECS: f32 = 1.0 / 120.0;
pub(super) const UNIT_EPSILON: f32 = 0.001;
pub(super) const SIDEBAR_SETTLE_PX: f32 = 0.25;
const SCROLL_STOP_VELOCITY: f32 = 1.5;
const DEFAULT_SCROLL_DECAY: f32 = 10.0;

/// Damped harmonic oscillator driving smooth micro-interaction transitions.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Spring {
    /// Current animated position.
    pub position: f32,
    /// Current velocity in units per second.
    pub velocity: f32,
    /// Target resting position.
    pub target: f32,
    /// Spring stiffness constant (`k`).
    pub stiffness: f32,
    /// Damping coefficient (`c`).
    pub damping: f32,
    /// Position settle threshold.
    pub epsilon: f32,
}

impl Spring {
    /// Construct a spring with explicit stiffness, damping, and settle threshold.
    #[must_use]
    pub fn new(initial: f32, stiffness: f32, damping: f32, epsilon: f32) -> Self {
        let init = if initial.is_finite() { initial } else { 0.0 };
        Self {
            position: init,
            velocity: 0.0,
            target: init,
            stiffness: stiffness.max(1.0),
            damping: damping.max(0.1),
            epsilon: epsilon.max(1e-5),
        }
    }

    /// Construct a critically damped spring (`damping = 2 * sqrt(stiffness)`).
    #[must_use]
    pub fn critically_damped(initial: f32, stiffness: f32, epsilon: f32) -> Self {
        let k = stiffness.max(1.0);
        Self::new(initial, k, 2.0 * k.sqrt(), epsilon)
    }

    /// Construct an under-damped spring with `damping_ratio` in `(0.0, 1.0]`.
    #[must_use]
    pub fn underdamped(initial: f32, stiffness: f32, damping_ratio: f32, epsilon: f32) -> Self {
        let k = stiffness.max(1.0);
        Self::new(
            initial,
            k,
            2.0 * damping_ratio.clamp(0.1, 1.0) * k.sqrt(),
            epsilon,
        )
    }

    /// Update the spring target without resetting current velocity.
    pub fn set_target(&mut self, target: f32) {
        if target.is_finite() {
            self.target = target;
        }
    }

    /// Snap immediately to `value` and zero velocity.
    pub fn snap(&mut self, value: f32) {
        let v = if value.is_finite() { value } else { 0.0 };
        self.position = v;
        self.target = v;
        self.velocity = 0.0;
    }

    /// Return `true` when position and velocity have both settled at `target`.
    #[must_use]
    pub fn is_settled(&self) -> bool {
        (self.position - self.target).abs() <= self.epsilon
            && self.velocity.abs() <= self.epsilon * 12.0
    }

    /// Advance the spring by `dt_secs` (clamped to `50ms`). Returns `true` if still moving.
    pub fn step(&mut self, dt_secs: f32) -> bool {
        if self.is_settled() {
            self.snap(self.target);
            return false;
        }
        let mut remaining = dt_secs.clamp(0.0, MAX_SPRING_DT_SECS);
        while remaining > 0.0 {
            let h = remaining.min(SUBSTEP_DT_SECS);
            let accel =
                -self.stiffness * (self.position - self.target) - self.damping * self.velocity;
            self.velocity += accel * h;
            self.position += self.velocity * h;
            remaining -= h;
        }
        if self.is_settled() {
            self.snap(self.target);
            false
        } else {
            true
        }
    }
}

/// Sub-pixel smooth scroll offset with `dt`-independent exponential velocity decay.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SmoothScrollState {
    /// Current logical CSS pixel scroll offset.
    pub offset_px: f32,
    /// Current inertial velocity in logical CSS pixels per second.
    pub velocity_px_per_s: f32,
    /// Maximum clamped scroll offset in logical CSS pixels.
    pub max_offset_px: f32,
    /// Exponential decay rate (`1 / tau` in `s^-1`).
    pub decay_rate: f32,
}

impl Default for SmoothScrollState {
    fn default() -> Self {
        Self {
            offset_px: 0.0,
            velocity_px_per_s: 0.0,
            max_offset_px: 10_000.0,
            decay_rate: DEFAULT_SCROLL_DECAY,
        }
    }
}

impl SmoothScrollState {
    /// Apply a trackpad `PixelDelta` directly (1:1 CSS pixels, zero quantization).
    pub fn apply_pixel_delta(&mut self, delta_css_px: f32) {
        if delta_css_px.is_finite() {
            self.velocity_px_per_s = 0.0;
            self.offset_px =
                (self.offset_px + delta_css_px).clamp(0.0, self.max_offset_px.max(0.0));
        }
    }

    /// Inject smooth mouse-wheel momentum for a discrete `LineDelta`.
    pub fn apply_line_delta(&mut self, lines: f32, line_height_px: f32) {
        if lines.is_finite() && line_height_px.is_finite() {
            self.velocity_px_per_s += -lines * line_height_px * self.decay_rate.max(1.0);
        }
    }

    /// Return `true` when inertial scroll velocity is still active.
    #[must_use]
    pub fn is_moving(&self) -> bool {
        self.velocity_px_per_s.abs() > SCROLL_STOP_VELOCITY
    }

    /// Advance inertial scroll using `dt`-independent exponential decay.
    pub fn step(&mut self, dt_secs: f32) -> bool {
        if !self.is_moving() {
            self.velocity_px_per_s = 0.0;
            return false;
        }
        let dt = dt_secs.clamp(0.0, MAX_SPRING_DT_SECS);
        let rate = self.decay_rate.max(0.1);
        let decay = (-rate * dt).exp();
        let max_off = self.max_offset_px.max(0.0);
        let next = self.offset_px + self.velocity_px_per_s * (1.0 - decay) / rate;
        if next <= 0.0 || next >= max_off {
            self.offset_px = next.clamp(0.0, max_off);
            self.velocity_px_per_s = 0.0;
            return false;
        }
        self.offset_px = next;
        self.velocity_px_per_s *= decay;
        if !self.is_moving() {
            self.velocity_px_per_s = 0.0;
            false
        } else {
            true
        }
    }
}

/// Collection of damped springs and smooth scroll state for one desktop window.
#[derive(Debug, Clone, PartialEq)]
pub struct SpringAnimator {
    /// Hover highlight opacity factor in `[0.0, 1.0]`.
    pub hover_t: Spring,
    /// Press inset/darken factor in `[0.0, 1.0]`.
    pub press_t: Spring,
    /// Sidebar logical width in CSS pixels.
    pub sidebar_width: Spring,
    /// Popover opacity in `[0.0, 1.0]`.
    pub popover_alpha: Spring,
    /// Popover scale factor in `[0.94, 1.0]`.
    pub popover_scale: Spring,
    /// Omnibox focus ring progress in `[0.0, 1.0]`.
    pub omnibox_focus_t: Spring,
    /// Active tab indicator slide position in CSS pixels.
    pub active_tab_pos: Spring,
    /// Smooth sub-pixel scroll offset for internal pages and scrollable chrome lists.
    pub scroll: SmoothScrollState,
    /// When true, all springs snap immediately to their targets.
    pub reduced_motion: bool,
    /// Timestamp of the previous monotonic animation tick.
    pub last_tick: Option<Instant>,
}

impl Default for SpringAnimator {
    fn default() -> Self {
        Self::new(SIDEBAR_EXPANDED_WIDTH as f32, 0.0, 0.0)
    }
}

impl SpringAnimator {
    /// Construct a settled [`SpringAnimator`] with initial sidebar, popover, and focus values.
    #[must_use]
    pub fn new(sidebar_width_px: f32, popover_alpha: f32, omnibox_focus_t: f32) -> Self {
        let scale = if popover_alpha > 0.5 { 1.0 } else { 0.94 };
        Self {
            hover_t: Spring::critically_damped(0.0, 420.0, UNIT_EPSILON),
            press_t: Spring::critically_damped(0.0, 520.0, UNIT_EPSILON),
            sidebar_width: Spring::critically_damped(sidebar_width_px, 260.0, SIDEBAR_SETTLE_PX),
            popover_alpha: Spring::critically_damped(popover_alpha, 340.0, UNIT_EPSILON),
            popover_scale: Spring::underdamped(scale, 360.0, 0.88, UNIT_EPSILON),
            omnibox_focus_t: Spring::critically_damped(omnibox_focus_t, 380.0, UNIT_EPSILON),
            active_tab_pos: Spring::critically_damped(0.0, 320.0, SIDEBAR_SETTLE_PX),
            scroll: SmoothScrollState::default(),
            reduced_motion: false,
            last_tick: None,
        }
    }

    /// Return `true` when any spring or smooth scroll is currently active.
    #[must_use]
    pub fn is_animating(&self) -> bool {
        !self.reduced_motion
            && (!self.hover_t.is_settled()
                || !self.press_t.is_settled()
                || !self.sidebar_width.is_settled()
                || !self.popover_alpha.is_settled()
                || !self.popover_scale.is_settled()
                || !self.omnibox_focus_t.is_settled()
                || !self.active_tab_pos.is_settled()
                || self.scroll.is_moving())
    }

    /// Snap every spring directly to its target and stop inertial scroll.
    pub fn snap_all(&mut self) {
        self.hover_t.snap(self.hover_t.target);
        self.press_t.snap(self.press_t.target);
        self.sidebar_width.snap(self.sidebar_width.target);
        self.popover_alpha.snap(self.popover_alpha.target);
        self.popover_scale.snap(self.popover_scale.target);
        self.omnibox_focus_t.snap(self.omnibox_focus_t.target);
        self.active_tab_pos.snap(self.active_tab_pos.target);
        self.scroll.velocity_px_per_s = 0.0;
        self.last_tick = None;
    }

    /// Advance all springs and smooth scroll to monotonic `now` (clamping `dt` to `50ms`).
    pub fn step(&mut self, now: Instant) -> bool {
        if self.reduced_motion {
            self.snap_all();
            return false;
        }
        let dt = self
            .last_tick
            .map_or(0.0, |prev| {
                now.saturating_duration_since(prev).as_secs_f32()
            })
            .clamp(0.0, MAX_SPRING_DT_SECS);
        self.last_tick = Some(now);
        if dt > 0.0 {
            self.hover_t.step(dt);
            self.press_t.step(dt);
            self.sidebar_width.step(dt);
            self.popover_alpha.step(dt);
            self.popover_scale.step(dt);
            self.omnibox_focus_t.step(dt);
            self.active_tab_pos.step(dt);
            self.scroll.step(dt);
        }
        let active = self.is_animating();
        if !active {
            self.snap_all();
        }
        active
    }
}
