//! Canvas memory budgets, DPR viewport transforms, and the 3-phase capture
//! epoch barrier (`B08`).

use crate::error::PresentError;

/// Maximum width or height (in physical pixels) permitted for a capture canvas.
pub const MAX_CANVAS_DIM: u32 = 4_096;

/// Maximum RGBA8 byte footprint permitted for a capture canvas (`64 MiB`).
pub const MAX_CANVAS_BYTES: u64 = 64 * 1024 * 1024;

/// Check that a `width x height` RGBA8 capture canvas fits within dimension and byte limits.
///
/// Returns the computed RGBA8 byte size (`width * height * 4`) when valid.
pub fn validate_canvas_budget(width: u32, height: u32) -> Result<u64, PresentError> {
    if width == 0 || height == 0 {
        return Err(PresentError::CanvasBudgetExceeded {
            width,
            height,
            bytes: 0,
            reason: "canvas dimension must be greater than zero",
        });
    }

    let bytes = u64::from(width)
        .saturating_mul(u64::from(height))
        .saturating_mul(4);

    if width > MAX_CANVAS_DIM || height > MAX_CANVAS_DIM {
        return Err(PresentError::CanvasBudgetExceeded {
            width,
            height,
            bytes,
            reason: "canvas dimension exceeds MAX_CANVAS_DIM (4096)",
        });
    }

    if bytes > MAX_CANVAS_BYTES {
        return Err(PresentError::CanvasBudgetExceeded {
            width,
            height,
            bytes,
            reason: "RGBA byte size exceeds MAX_CANVAS_BYTES (64 MiB)",
        });
    }

    Ok(bytes)
}

/// Snapshot of viewport geometry and device pixel ratio for DPR coordinate conversion (`B08`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ViewportTransform {
    /// Monotonic viewport revision matching compositor frames and capture barriers.
    pub viewport_revision: u64,
    /// Device pixel ratio scaling factor (physical pixels per CSS pixel).
    pub scale: f32,
    /// Horizontal scroll offset in CSS pixels.
    pub scroll_x: f32,
    /// Vertical scroll offset in CSS pixels.
    pub scroll_y: f32,
    /// Logical viewport width in CSS pixels.
    pub width: u32,
    /// Logical viewport height in CSS pixels.
    pub height: u32,
}

impl ViewportTransform {
    /// Construct a validated [`ViewportTransform`] enforcing finite coordinates
    /// and a finite, strictly positive `scale`.
    pub fn new(
        viewport_revision: u64,
        scale: f32,
        scroll_x: f32,
        scroll_y: f32,
        width: u32,
        height: u32,
    ) -> Result<Self, PresentError> {
        if !scale.is_finite() || scale <= 0.0 {
            return Err(PresentError::InvalidTransform(
                "scale must be finite and greater than zero",
            ));
        }
        if !scroll_x.is_finite() || !scroll_y.is_finite() {
            return Err(PresentError::InvalidTransform(
                "scroll offsets must be finite",
            ));
        }
        Ok(Self {
            viewport_revision,
            scale,
            scroll_x,
            scroll_y,
            width,
            height,
        })
    }

    /// Convert a CSS pixel coordinate to physical surface pixels.
    #[must_use]
    pub fn css_to_physical(&self, x: f32, y: f32) -> (f32, f32) {
        if !self.scale.is_finite() || self.scale <= 0.0 {
            return (0.0, 0.0);
        }
        (
            (x - self.scroll_x) * self.scale,
            (y - self.scroll_y) * self.scale,
        )
    }

    /// Convert a physical surface pixel coordinate back to CSS pixels.
    #[must_use]
    pub fn physical_to_css(&self, x: f32, y: f32) -> (f32, f32) {
        if !self.scale.is_finite() || self.scale <= 0.0 {
            return (self.scroll_x, self.scroll_y);
        }
        let inv = 1.0 / self.scale;
        (x * inv + self.scroll_x, y * inv + self.scroll_y)
    }
}

/// Phase progression for the 3-phase capture synchronization barrier (`B08`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CapturePhase {
    /// Host issued a capture request; awaiting pipeline display-list flush.
    HostRequest,
    /// Waiting for renderer pipelines to submit display lists for the expected revision.
    WaitingOnPipelineDisplayLists,
    /// Waiting for compositor frame completion at the expected revision.
    WaitingOnFrame,
    /// Display lists and compositor frame matched the expected revision.
    Ready,
}

impl CapturePhase {
    const fn as_str(self) -> &'static str {
        match self {
            Self::HostRequest => "HostRequest",
            Self::WaitingOnPipelineDisplayLists => "WaitingOnPipelineDisplayLists",
            Self::WaitingOnFrame => "WaitingOnFrame",
            Self::Ready => "Ready",
        }
    }
}

/// Enforces the 3-phase capture epoch barrier and rejects stale `viewport_revision` values (`B08`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CaptureBarrier {
    expected_viewport_revision: u64,
    phase: CapturePhase,
}

impl CaptureBarrier {
    /// Create a new capture barrier expecting `expected_viewport_revision`.
    #[must_use]
    pub const fn new(expected_viewport_revision: u64) -> Self {
        Self {
            expected_viewport_revision,
            phase: CapturePhase::HostRequest,
        }
    }

    /// Return the viewport revision pinned by this capture barrier.
    #[must_use]
    pub const fn expected_viewport_revision(&self) -> u64 {
        self.expected_viewport_revision
    }

    /// Return the current barrier phase.
    #[must_use]
    pub const fn phase(&self) -> CapturePhase {
        self.phase
    }

    /// Return `true` when all three phases have completed for the expected revision.
    #[must_use]
    pub const fn is_ready(&self) -> bool {
        matches!(self.phase, CapturePhase::Ready)
    }

    /// Advance from `HostRequest` to `WaitingOnPipelineDisplayLists`.
    pub fn begin_display_lists(&mut self) -> Result<(), PresentError> {
        self.expect_phase(CapturePhase::HostRequest)?;
        self.phase = CapturePhase::WaitingOnPipelineDisplayLists;
        Ok(())
    }

    /// Record pipeline display-list completion and advance to `WaitingOnFrame`.
    pub fn display_lists_ready(&mut self, viewport_revision: u64) -> Result<(), PresentError> {
        self.expect_phase(CapturePhase::WaitingOnPipelineDisplayLists)?;
        self.check_revision(viewport_revision)?;
        self.phase = CapturePhase::WaitingOnFrame;
        Ok(())
    }

    /// Record compositor frame completion and advance to `Ready`.
    pub fn frame_ready(&mut self, viewport_revision: u64) -> Result<(), PresentError> {
        self.expect_phase(CapturePhase::WaitingOnFrame)?;
        self.check_revision(viewport_revision)?;
        self.phase = CapturePhase::Ready;
        Ok(())
    }

    fn expect_phase(&self, expected: CapturePhase) -> Result<(), PresentError> {
        if self.phase != expected {
            return Err(PresentError::InvalidCapturePhase {
                expected: expected.as_str(),
                actual: self.phase.as_str(),
            });
        }
        Ok(())
    }

    fn check_revision(&self, actual: u64) -> Result<(), PresentError> {
        if actual != self.expected_viewport_revision {
            return Err(PresentError::StaleViewportRevision {
                expected: self.expected_viewport_revision,
                actual,
            });
        }
        Ok(())
    }
}
