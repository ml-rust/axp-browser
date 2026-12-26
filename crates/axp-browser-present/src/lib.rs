//! On-demand presentation state, stacking-context hit testing, split masking,
//! DPR capture barriers, damage merging, and bounded latest-frame backpressure
//! queue shared by local viewers and remote compositors.

mod adaptive;
mod capture;
mod error;
mod hit_test;
mod masking;
mod pdf_encode;
mod png_encode;
mod pool;
mod remote;
mod sideband;
mod sideband_protocol;
mod sideband_tcp;
mod surface;
mod svg_surface;
mod webgl2_surface;
#[cfg(feature = "webrtc")]
mod webrtc_stream;
#[cfg(feature = "webrtc")]
mod webrtc_udp;

pub use adaptive::{AdaptiveFpsConfig, AdaptiveFpsController, merge_damage_rects};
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
pub use pdf_encode::encode_rgba_pdf;
pub use png_encode::{
    DEFAULT_CAPTURE_MAX_SIDE, HARD_CAPTURE_MAX_SIDE, MAX_ENCODED_CAPTURE_BYTES, crop_rgba,
    decode_rgba_png, downscale_rgba_max_side, downscale_rgba_max_side_cow, encode_rgba_png,
};
pub use pool::{FrameBufferPool, blit_damage_rgba};
pub use remote::{
    LoopbackStreamTransport, ModalitySet, RedactedFramePacket, RemoteStreamTransport,
    StreamNegotiation, build_redacted_frame_packet,
};
#[cfg(target_os = "linux")]
pub use sideband::{
    SidebandClient, SidebandReader, SidebandServer, SidebandWriter, create_frame_memfd,
};
#[cfg(unix)]
pub use sideband::{bind_validated_listener, validate_sideband_dir, verify_peer_uid};
#[cfg(target_os = "linux")]
pub use sideband_protocol::SidebandReceivedPacket;
pub use sideband_protocol::{
    SIDEBAND_AUTH_TIMEOUT, SidebandFrameMeta, SidebandHello, SidebandHostPacket, ViewerInputEvent,
};
pub use sideband_tcp::{
    TcpSidebandClient, TcpSidebandPacket, TcpSidebandReader, TcpSidebandServer, TcpSidebandSession,
    TcpSidebandWriter,
};
pub use surface::{
    DEFAULT_VIEWPORT_HEIGHT, DEFAULT_VIEWPORT_WIDTH, DamageRect, LatestFrameQueue,
    MAX_IN_FLIGHT_FRAMES, PendingFrame, PresentationMode,
};
pub use svg_surface::{MAX_SVG_SURFACE_BYTES, MAX_SVG_SURFACE_COMMANDS, SvgDisplayListSurface};
pub use webgl2_surface::{
    MAX_WEBGL2_SURFACE_BYTES, MAX_WEBGL2_SURFACE_COMMANDS, MAX_WEBGL2_TEX_DIM,
    MAX_WEBGL2_TEX_UPLOAD_BYTES, WebGl2CommandSurface, WebGl2SurfaceCommand,
};
#[cfg(feature = "webrtc")]
pub use webrtc_stream::{
    DEFAULT_AUDIO_PAYLOAD_TYPE, DEFAULT_CONTROL_STREAM_ID, DEFAULT_VIDEO_PAYLOAD_TYPE,
    MediaTrackKind, WebRtcDatagram, WebRtcStreamConfig, WebRtcStreamTransport,
};
#[cfg(feature = "webrtc")]
pub use webrtc_udp::LiveUdpWebRtcSession;
