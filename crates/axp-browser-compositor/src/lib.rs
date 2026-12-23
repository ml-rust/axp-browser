//! Headless pure-CPU RGBA8 scene compositor, capture target taxonomy, and
//! mask-before-crop PNG encoding pipeline for `axp-browser`.

mod error;
mod pipeline;
mod scene;

pub use error::CompositorError;
pub use pipeline::{
    CaptureTarget, EncodedCapture, MAX_FULL_PAGE_HEIGHT, RecordAction, finalize_agent_capture,
    stitch_full_page,
};
pub use scene::{
    CompositedFrame, CompositorFrameInput, OverlayKind, OverlayLayer, WebPaneSurface,
    composite_frame,
};
