//! Error types emitted by headless offscreen window, capture, and recorder APIs.

use axp_browser_compositor::CompositorError;
use thiserror::Error;

/// Failures produced by offscreen window operations, capture routing, or session recording.
#[derive(Debug, Error)]
pub enum OffscreenError {
    /// Target window identifier does not match the active offscreen window.
    #[error("unknown window id {0}")]
    UnknownWindow(u64),
    /// Target tab identifier is not present in the window layout.
    #[error("unknown tab id {0}")]
    UnknownTab(u64),
    /// Target opaque control reference was not found in the control tree.
    #[error("unknown control target_ref: {0}")]
    UnknownControl(String),
    /// Requested overlay surface (`modal`, `context_menu`, or `devtools`) is currently closed.
    #[error("overlay is not open: {0}")]
    MissingOverlay(String),
    /// Capture canvas or full-page height exceeded hard budget limits.
    #[error("capture budget exceeded: {0}")]
    BudgetExceeded(String),
    /// Bounded capture concurrency limit is currently saturated.
    #[error("capture concurrency limit reached ({0} active)")]
    ConcurrencyLimit(usize),
    /// A session recording is already active on this recorder.
    #[error("recording already active: {0}")]
    RecordingActive(String),
    /// Requested recording session identifier is not active or does not match.
    #[error("recording not found: {0}")]
    RecordingNotFound(String),
    /// Filesystem I/O failure while streaming or finalizing a recording artifact.
    #[error("offscreen I/O error: {0}")]
    Io(#[from] std::io::Error),
    /// Underlying CPU compositor or PNG encoding failure.
    #[error(transparent)]
    Compositor(#[from] CompositorError),
    /// Window-independent UI command dispatch failure.
    #[error(transparent)]
    Ui(#[from] axp_browser_ui::UiError),
}
