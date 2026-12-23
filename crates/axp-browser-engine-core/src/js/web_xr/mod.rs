//! W3C WebXR Device API 1.0 (`navigator.xr`, `XRSession`, `XRFrame`, `XRWebGLLayer`).

mod frame;
mod math;
mod objects;
mod session;
mod types;

pub(crate) use frame::{drain_xr_raf_wave, evict_doc_xr_sessions, pending_xr_raf_count};
pub(crate) use session::install_webxr_apis;
