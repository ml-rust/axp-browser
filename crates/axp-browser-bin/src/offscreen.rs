//! Headless offscreen presentation context with bounded capture concurrency.

use std::sync::Arc;

use axp_browser_host::{CapturePermitGate, CapturePermitToken, HostError};
use axp_browser_offscreen::{CaptureGuard, OffscreenWindow};

/// Default logical width for the headless presentation window.
pub const DEFAULT_OFFSCREEN_WIDTH: u32 = 1280;
/// Default logical height for the headless presentation window.
pub const DEFAULT_OFFSCREEN_HEIGHT: u32 = 720;
/// Default upper bound on concurrent offscreen captures.
pub const DEFAULT_MAX_CONCURRENT_CAPTURES: usize = 4;

/// Headless presentation state pairing an [`OffscreenWindow`] with a bounded [`CaptureGuard`].
#[derive(Debug)]
pub struct HeadlessPresentationContext {
    window: OffscreenWindow,
    capture_guard: Arc<CaptureGuard>,
}

impl HeadlessPresentationContext {
    /// Construct a new headless presentation context with a non-zero concurrency bound.
    #[must_use]
    pub fn new(window_id: u64, width: u32, height: u32, max_concurrent_captures: usize) -> Self {
        let bounded_concurrency = max_concurrent_captures.max(1);
        Self {
            window: OffscreenWindow::new(window_id, width, height),
            capture_guard: Arc::new(CaptureGuard::new(bounded_concurrency)),
        }
    }

    /// Construct a context using default viewport dimensions and capture concurrency cap.
    #[must_use]
    pub fn default_headless() -> Self {
        Self::new(
            1,
            DEFAULT_OFFSCREEN_WIDTH,
            DEFAULT_OFFSCREEN_HEIGHT,
            DEFAULT_MAX_CONCURRENT_CAPTURES,
        )
    }
}

impl CapturePermitGate for HeadlessPresentationContext {
    fn try_acquire_permit(&self) -> Result<CapturePermitToken, HostError> {
        if self.window.width == 0 || self.window.height == 0 {
            return Err(HostError::Server(format!(
                "offscreen window {} has zero dimensions",
                self.window.window_id
            )));
        }
        let permit = self
            .capture_guard
            .try_acquire_owned()
            .map_err(|err| HostError::Server(format!("offscreen capture gate: {err}")))?;
        Ok(Box::new(permit))
    }
}
