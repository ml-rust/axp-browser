//! Headless offscreen browser window state, bounded capture concurrency,
//! multi-target PNG capture, and streaming disk-backed session recording.

mod capture;
mod error;
mod parity;
mod recorder;
mod session;

pub use capture::{CaptureGuard, CaptureOutput, CapturePermit, OwnedCapturePermit, capture_target};
pub use error::OffscreenError;
pub use parity::{
    A11yProjectionSummary, DifferentialRunResult, ModeSnapshot, ParityMismatch, ParityMode,
    run_four_mode_differential,
};
pub use recorder::{
    DEFAULT_RECORD_FPS, MAX_QUEUED_FRAMES, MAX_RECORD_DURATION_SECS, MAX_RECORD_FPS,
    RecordingArtifact, SessionRecorder,
};
pub use session::OffscreenWindow;
