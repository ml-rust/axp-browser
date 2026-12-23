//! Headless offscreen presentation context with bounded capture concurrency.

use axp_browser_offscreen::{CaptureGuard, CapturePermit, OffscreenError, OffscreenWindow};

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
    capture_guard: CaptureGuard,
    max_concurrent_captures: usize,
}

impl HeadlessPresentationContext {
    /// Construct a new headless presentation context with a non-zero concurrency bound.
    #[must_use]
    pub fn new(window_id: u64, width: u32, height: u32, max_concurrent_captures: usize) -> Self {
        let bounded_concurrency = max_concurrent_captures.max(1);
        Self {
            window: OffscreenWindow::new(window_id, width, height),
            capture_guard: CaptureGuard::new(bounded_concurrency),
            max_concurrent_captures: bounded_concurrency,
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

    /// Return the underlying offscreen window.
    #[must_use]
    pub fn window(&self) -> &OffscreenWindow {
        &self.window
    }

    /// Return the configured upper bound on concurrent offscreen captures.
    #[must_use]
    pub fn max_concurrent_captures(&self) -> usize {
        self.max_concurrent_captures
    }

    /// Return the number of currently active capture permits.
    #[must_use]
    pub fn in_flight_captures(&self) -> usize {
        self.capture_guard.in_flight()
    }

    /// Attempt to acquire a bounded capture permit without blocking.
    pub fn try_acquire_capture(&self) -> Result<CapturePermit<'_>, OffscreenError> {
        self.capture_guard.try_acquire()
    }
}
