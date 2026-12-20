//! Damage-rect merging and adaptive FPS pacing (0 FPS when static).

use std::time::{Duration, Instant};

use crate::surface::DamageRect;

/// Merge a slice of damage rectangles, ignoring zero-area entries.
///
/// Returns `None` when `rects` is empty or contains only zero-area rectangles.
#[must_use]
pub fn merge_damage_rects(rects: &[DamageRect]) -> Option<DamageRect> {
    let mut merged: Option<DamageRect> = None;
    for &rect in rects {
        if rect.width == 0 || rect.height == 0 {
            continue;
        }
        merged = Some(match merged {
            Some(acc) => acc.union(rect),
            None => rect,
        });
    }
    merged
}

/// Configuration for [`AdaptiveFpsController`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AdaptiveFpsConfig {
    /// Maximum frame rate in frames per second while damaged.
    pub max_fps: u32,
    /// Duration after the last damage event before reporting `0` FPS.
    pub idle_after: Duration,
}

impl Default for AdaptiveFpsConfig {
    fn default() -> Self {
        Self {
            max_fps: 60,
            idle_after: Duration::from_millis(250),
        }
    }
}

/// Adaptive frame-rate controller that drops to `0` FPS on static surfaces
/// and paces dirty-region emission to `max_fps`.
#[derive(Debug, Clone)]
pub struct AdaptiveFpsController {
    config: AdaptiveFpsConfig,
    frame_interval: Duration,
    dirty: Option<DamageRect>,
    last_damage_at: Option<Instant>,
    last_frame_at: Option<Instant>,
}

impl AdaptiveFpsController {
    /// Construct a new controller, clamping `max_fps` to at least `1`.
    #[must_use]
    pub fn new(config: AdaptiveFpsConfig) -> Self {
        let max_fps = config.max_fps.max(1);
        let frame_interval = Duration::from_secs(1) / max_fps;
        Self {
            config: AdaptiveFpsConfig {
                max_fps,
                idle_after: config.idle_after,
            },
            frame_interval,
            dirty: None,
            last_damage_at: None,
            last_frame_at: None,
        }
    }

    /// Record a new damage rectangle at `now`.
    ///
    /// Zero-area rectangles are ignored and do not wake an idle surface.
    pub fn record_damage(&mut self, rect: DamageRect, now: Instant) {
        if rect.width == 0 || rect.height == 0 {
            return;
        }
        self.dirty = Some(match self.dirty {
            Some(existing) => existing.union(rect),
            None => rect,
        });
        self.last_damage_at = Some(now);
    }

    /// Return the effective FPS at `now`.
    ///
    /// Reports `0` when no damage is pending and either no damage has occurred
    /// or `now - last_damage_at >= idle_after`.
    #[must_use]
    pub fn effective_fps(&self, now: Instant) -> u32 {
        if self.dirty.is_some() {
            return self.config.max_fps;
        }
        match self.last_damage_at {
            Some(last) if now.saturating_duration_since(last) < self.config.idle_after => {
                self.config.max_fps
            }
            _ => 0,
        }
    }

    /// Poll whether a frame is due at `now`, consuming pending damage if emitted.
    ///
    /// Returns `None` when no damage is pending or the minimum frame interval
    /// has not yet elapsed since the previous emitted frame.
    pub fn poll_frame_due(&mut self, now: Instant) -> Option<DamageRect> {
        let dirty = self.dirty?;
        if let Some(last_frame) = self.last_frame_at
            && now.saturating_duration_since(last_frame) < self.frame_interval
        {
            return None;
        }
        self.dirty = None;
        self.last_frame_at = Some(now);
        Some(dirty)
    }

    /// Clear all pending damage and timing history.
    pub fn reset(&mut self) {
        self.dirty = None;
        self.last_damage_at = None;
        self.last_frame_at = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rect(x: u32, y: u32, width: u32, height: u32) -> DamageRect {
        DamageRect {
            x,
            y,
            width,
            height,
        }
    }

    #[test]
    fn merges_damage_rects_skipping_zero_area() {
        assert_eq!(merge_damage_rects(&[]), None);
        assert_eq!(
            merge_damage_rects(&[rect(1, 2, 0, 10), rect(5, 6, 10, 0)]),
            None
        );
        assert_eq!(
            merge_damage_rects(&[
                rect(0, 0, 0, 100),
                rect(10, 20, 30, 40),
                rect(5, 25, 10, 50),
            ]),
            Some(rect(5, 20, 35, 55))
        );
    }

    #[test]
    fn reports_zero_fps_when_static_and_after_idle() {
        let start = Instant::now();
        let mut ctrl = AdaptiveFpsController::new(AdaptiveFpsConfig {
            max_fps: 60,
            idle_after: Duration::from_millis(250),
        });
        assert_eq!(ctrl.effective_fps(start), 0);

        ctrl.record_damage(rect(0, 0, 0, 5), start);
        assert_eq!(ctrl.effective_fps(start), 0);

        ctrl.record_damage(rect(10, 10, 20, 20), start);
        assert_eq!(ctrl.effective_fps(start), 60);

        assert_eq!(ctrl.poll_frame_due(start), Some(rect(10, 10, 20, 20)));
        assert_eq!(ctrl.effective_fps(start + Duration::from_millis(100)), 60);
        assert_eq!(ctrl.effective_fps(start + Duration::from_millis(250)), 0);
    }

    #[test]
    fn paces_frames_to_max_fps_and_resets() {
        let start = Instant::now();
        let mut ctrl = AdaptiveFpsController::new(AdaptiveFpsConfig {
            max_fps: 10,
            idle_after: Duration::from_millis(250),
        });

        ctrl.record_damage(rect(0, 0, 10, 10), start);
        assert_eq!(ctrl.poll_frame_due(start), Some(rect(0, 0, 10, 10)));

        // Within 100ms frame interval, damage accumulates without firing.
        ctrl.record_damage(rect(2, 2, 10, 10), start + Duration::from_millis(20));
        ctrl.record_damage(rect(20, 30, 5, 5), start + Duration::from_millis(50));
        assert_eq!(ctrl.poll_frame_due(start + Duration::from_millis(50)), None);

        // Once interval passes, merged damage emits.
        assert_eq!(
            ctrl.poll_frame_due(start + Duration::from_millis(100)),
            Some(rect(2, 2, 23, 33))
        );

        ctrl.record_damage(rect(1, 1, 5, 5), start + Duration::from_millis(110));
        ctrl.reset();
        assert_eq!(ctrl.effective_fps(start + Duration::from_millis(110)), 0);
        assert_eq!(
            ctrl.poll_frame_due(start + Duration::from_millis(500)),
            None
        );
    }

    #[test]
    fn clamps_zero_max_fps_to_one() {
        let start = Instant::now();
        let mut ctrl = AdaptiveFpsController::new(AdaptiveFpsConfig {
            max_fps: 0,
            idle_after: Duration::from_millis(100),
        });
        ctrl.record_damage(rect(0, 0, 4, 4), start);
        assert_eq!(ctrl.effective_fps(start), 1);
    }
}
