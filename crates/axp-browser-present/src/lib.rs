//! On-demand presentation state, stacking-context hit testing, split masking,
//! DPR capture barriers, damage merging, and bounded latest-frame backpressure
//! queue shared by local viewers and remote compositors.

mod capture;
mod error;
mod hit_test;
mod masking;
mod sideband;
mod surface;

pub use axp_browser_ipc::SharedSurfaceTransport;
#[cfg(target_os = "linux")]
pub use axp_browser_ipc::{MemfdSurfaceTransport, SealedMemfdMap};
pub use capture::{
    CaptureBarrier, CapturePhase, MAX_CANVAS_BYTES, MAX_CANVAS_DIM, ViewportTransform,
    validate_canvas_budget,
};
pub use error::PresentError;
pub use hit_test::{HitTestResult, StackingContextItem, StackingLayer, hit_test_point};
pub use masking::{
    SensitiveReason, SensitiveRect, classify_sensitive_field, mask_rgba_for_agent,
    mask_semantic_value,
};
pub use sideband::{SIDEBAND_AUTH_TIMEOUT, SidebandFrameMeta, SidebandHello, ViewerInputEvent};
#[cfg(target_os = "linux")]
pub use sideband::{
    SidebandClient, SidebandServer, bind_validated_listener, create_frame_memfd,
    validate_sideband_dir,
};
pub use surface::{
    DEFAULT_VIEWPORT_HEIGHT, DEFAULT_VIEWPORT_WIDTH, DamageRect, LatestFrameQueue,
    MAX_IN_FLIGHT_FRAMES, PendingFrame, PresentationMode,
};
