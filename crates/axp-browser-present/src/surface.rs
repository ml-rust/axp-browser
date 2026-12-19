//! Presentation modes, damage merging, and `MAX_IN_FLIGHT = 2` retain-newest queue.

use serde::{Deserialize, Serialize};

use crate::error::PresentError;

/// Default logical viewport width in CSS pixels.
pub const DEFAULT_VIEWPORT_WIDTH: u32 = 1280;

/// Default logical viewport height in CSS pixels.
pub const DEFAULT_VIEWPORT_HEIGHT: u32 = 720;

/// Maximum unacknowledged frames allowed in flight on the viewer sideband.
pub const MAX_IN_FLIGHT_FRAMES: usize = 2;

/// Live presentation and execution mode for a browser tab.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PresentationMode {
    /// Headless semantic mode: real layout runs while viewer paint readback is skipped.
    Unwatched,
    /// Read-only visual surface streaming to an attached viewer.
    Watched,
    /// Visual surface active with direct human input and revoked agent dispatch.
    HumanControl,
    /// Tab frozen or discarded by idle policy.
    Suspended,
}

/// Axis-aligned pixel damage rectangle inside a surface.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct DamageRect {
    /// Left pixel coordinate.
    pub x: u32,
    /// Top pixel coordinate.
    pub y: u32,
    /// Width in pixels.
    pub width: u32,
    /// Height in pixels.
    pub height: u32,
}

impl DamageRect {
    /// Return the bounding rectangle covering both `self` and `other`.
    #[must_use]
    pub fn union(self, other: Self) -> Self {
        let min_x = self.x.min(other.x);
        let min_y = self.y.min(other.y);
        let max_x = self
            .x
            .saturating_add(self.width)
            .max(other.x.saturating_add(other.width));
        let max_y = self
            .y
            .saturating_add(self.height)
            .max(other.y.saturating_add(other.height));
        Self {
            x: min_x,
            y: min_y,
            width: max_x.saturating_sub(min_x),
            height: max_y.saturating_sub(min_y),
        }
    }
}

/// Metadata for a painted frame awaiting transmission to a viewer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PendingFrame {
    /// Monotonic frame sequence number.
    pub frame_id: u64,
    /// Viewport geometry revision captured by this frame.
    pub viewport_revision: u64,
    /// Merged damage rectangle covered by this frame.
    pub damage: DamageRect,
}

/// Bounded retain-newest frame queue capping unacknowledged frames at `MAX_IN_FLIGHT_FRAMES`.
///
/// While congested, newer frames overwrite the single pending slot and merge
/// damage rects so a slow viewer never stalls agent execution.
#[derive(Debug, Default)]
pub struct LatestFrameQueue {
    in_flight: usize,
    pending: Option<PendingFrame>,
}

impl LatestFrameQueue {
    /// Number of unacknowledged frames currently in flight.
    #[must_use]
    pub const fn in_flight(&self) -> usize {
        self.in_flight
    }

    /// Enqueue a newly painted frame.
    ///
    /// Returns `Some(frame)` when capacity allows immediate transmission;
    /// returns `None` when congested and retained in the latest-frame slot.
    pub fn push(&mut self, frame: PendingFrame) -> Option<PendingFrame> {
        if self.in_flight < MAX_IN_FLIGHT_FRAMES {
            self.in_flight += 1;
            return Some(frame);
        }

        self.pending = Some(match self.pending {
            Some(prev) if prev.viewport_revision == frame.viewport_revision => PendingFrame {
                frame_id: frame.frame_id,
                viewport_revision: frame.viewport_revision,
                damage: prev.damage.union(frame.damage),
            },
            _ => frame,
        });
        None
    }

    /// Record a viewer acknowledgement and release the newest pending frame if present.
    pub fn ack(&mut self) -> Result<Option<PendingFrame>, PresentError> {
        if self.in_flight == 0 {
            return Err(PresentError::UnexpectedAck);
        }
        self.in_flight -= 1;

        if let Some(next) = self.pending.take() {
            self.in_flight += 1;
            return Ok(Some(next));
        }
        Ok(None)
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
    fn retains_newest_frame_and_merges_damage_under_backpressure() -> Result<(), PresentError> {
        let mut queue = LatestFrameQueue::default();

        let f1 = PendingFrame {
            frame_id: 1,
            viewport_revision: 1,
            damage: rect(0, 0, 10, 10),
        };
        let f2 = PendingFrame {
            frame_id: 2,
            viewport_revision: 1,
            damage: rect(10, 10, 10, 10),
        };
        let f3 = PendingFrame {
            frame_id: 3,
            viewport_revision: 1,
            damage: rect(0, 0, 20, 20),
        };
        let f4 = PendingFrame {
            frame_id: 4,
            viewport_revision: 1,
            damage: rect(10, 15, 20, 20),
        };
        let f5 = PendingFrame {
            frame_id: 5,
            viewport_revision: 1,
            damage: rect(0, 0, 10, 10),
        };
        let f6 = PendingFrame {
            frame_id: 6,
            viewport_revision: 2,
            damage: rect(20, 20, 30, 30),
        };

        assert_eq!(queue.push(f1), Some(f1));
        assert_eq!(queue.push(f2), Some(f2));
        assert_eq!(queue.in_flight(), MAX_IN_FLIGHT_FRAMES);

        // Same viewport revision merges damage rects.
        assert_eq!(queue.push(f3), None);
        assert_eq!(queue.push(f4), None);
        assert_eq!(
            queue.ack()?,
            Some(PendingFrame {
                frame_id: 4,
                viewport_revision: 1,
                damage: rect(0, 0, 30, 35),
            })
        );

        // Cross-revision frame replaces pending entry without merging damage.
        assert_eq!(queue.push(f5), None);
        assert_eq!(queue.push(f6), None);
        assert_eq!(queue.ack()?, Some(f6));

        assert_eq!(queue.ack()?, None);
        assert_eq!(queue.ack()?, None);
        assert_eq!(queue.ack(), Err(PresentError::UnexpectedAck));
        Ok(())
    }
}
