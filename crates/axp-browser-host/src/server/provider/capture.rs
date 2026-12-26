//! Handler for `browser.capture`: mandatory full-frame split masking, optional
//! `region`/`target_ref` crop, deterministic `max_side` downscale, and bounded PNG output.

use axp_browser_ipc::WireObservation;
use axp_browser_net::sha256_hex;
use axp_browser_present::{
    CaptureBarrier, DEFAULT_CAPTURE_MAX_SIDE, DEFAULT_VIEWPORT_HEIGHT, DEFAULT_VIEWPORT_WIDTH,
    DamageRect, HARD_CAPTURE_MAX_SIDE, MAX_CANVAS_DIM, MAX_ENCODED_CAPTURE_BYTES, SensitiveReason,
    SensitiveRect, crop_rgba, downscale_rgba_max_side_cow, encode_rgba_png, mask_rgba_for_agent,
    validate_canvas_budget,
};
use axp_browser_proto::{BROWSER_CAPTURE, ModalityKind};
use axp_core::{Error as AxpError, InProcessOutput};
use bytes::Bytes;
use serde_json::{Value, json};

use crate::adapter::EngineAdapter;
use crate::server::provider::capture_chrome::capture_chrome_or_window_surface;
use crate::server::provider::capture_media::{
    CaptureMediaOptions, CaptureMode, ScreenshotFormat, bounded_record_frame_count,
    encode_mono_wav, encode_rgba_pdf, encode_rgba_ppm, encode_rgba_y4m, negotiate_loopback_stream,
    parse_capture_media_options,
};
use crate::server::provider::observe_cache::fetch_consistent_observation;
use crate::server::provider::schemas::{
    invalid_params, map_host_err, optional_str, optional_u64, require_u64,
};
use crate::server::refs::decode_hex_opaque_ref;
use crate::server::state::{BrowserServerState, TabRecord};

const MAX_OBSERVE_NODES_FOR_TARGET_CROP: u32 = 4_096;
const MAX_LOCAL_PNG_CAPTURE_BYTES: usize = 16 * 1024 * 1024;

pub(crate) struct CapturedSurface {
    pub(crate) width: u32,
    pub(crate) height: u32,
    pub(crate) rgba: Vec<u8>,
    pub(crate) redacted_regions: usize,
    pub(crate) web_pane_rect: DamageRect,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RequestedCaptureTarget {
    Viewport,
    Chrome,
    Window,
}

struct CaptureParams {
    tab_id: u64,
    expected_viewport_rev: Option<u64>,
    scale: f64,
    max_side: u32,
    region: Option<DamageRect>,
    target_ref: Option<String>,
    target: RequestedCaptureTarget,
    media: CaptureMediaOptions,
}

/// Handle `browser.capture` with full-frame redaction before crop, downscale, hash, or encode.
pub(crate) async fn handle_capture<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<InProcessOutput, AxpError> {
    let req = parse_capture_params(params, capture_max_side_ceiling(state))?;
    let tab = state.get_tab(req.tab_id).await.map_err(map_host_err)?;
    check_capture_policy(state, &tab, req.tab_id)?;
    let _capture_permit = state
        .capture_semaphore()
        .acquire()
        .await
        .map_err(|_| exec_failed("capture semaphore closed"))?;
    let _offscreen_permit = state.acquire_capture_gate_permit().map_err(map_host_err)?;

    if req.media.mode == CaptureMode::Audio {
        return store_audio_capture_artifact(state, &tab, req.tab_id, req.media);
    }

    let mut barrier = open_capture_barrier(req.expected_viewport_rev, tab.viewport_rev)?;
    let (max_width, max_height) = match (req.media.width, req.media.height) {
        (Some(w), Some(h)) => (w, h),
        _ => scaled_canvas_bounds(req.scale),
    };
    validate_canvas_budget(max_width, max_height).map_err(exec_failed)?;

    let explicit_size = req.media.width.zip(req.media.height);
    let surface = capture_surface(
        state,
        &tab,
        req.target,
        req.scale as f32,
        max_width,
        max_height,
        explicit_size,
        &mut barrier,
    )
    .await?;
    let (frame_w, frame_h, mut rgba, redacted_regions) = (
        surface.width,
        surface.height,
        surface.rgba,
        surface.redacted_regions,
    );

    let (eff_scale_x, eff_scale_y, offset_x, offset_y) = match req.target {
        RequestedCaptureTarget::Viewport => (
            f64::from(max_width) / f64::from(DEFAULT_VIEWPORT_WIDTH),
            f64::from(max_height) / f64::from(DEFAULT_VIEWPORT_HEIGHT),
            0,
            0,
        ),
        RequestedCaptureTarget::Chrome | RequestedCaptureTarget::Window => (
            f64::from(surface.web_pane_rect.width) / f64::from(DEFAULT_VIEWPORT_WIDTH),
            f64::from(surface.web_pane_rect.height) / f64::from(DEFAULT_VIEWPORT_HEIGHT),
            surface.web_pane_rect.x,
            surface.web_pane_rect.y,
        ),
    };
    let crop_rect = match (req.target_ref.as_deref(), req.region) {
        (Some(ref_hex), None) => Some(
            resolve_target_ref_region(
                state,
                &tab,
                ref_hex,
                eff_scale_x,
                eff_scale_y,
                offset_x,
                offset_y,
                frame_w,
                frame_h,
            )
            .await?,
        ),
        (None, Some(region)) => Some(region),
        (None, None) => None,
        (Some(_), Some(_)) => {
            return Err(invalid_params(
                "fields `region` and `target_ref` are mutually exclusive",
            ));
        }
    };

    let (mut width, mut height) = (frame_w, frame_h);
    if let Some(region) = crop_rect {
        let (cw, ch, cropped) = crop_rgba(width, height, &rgba, region)
            .map_err(|err| invalid_params(err.to_string()))?;
        width = cw;
        height = ch;
        rgba = cropped;
    }

    let (dw, dh, scaled) =
        downscale_rgba_max_side_cow(width, height, &rgba, req.max_side).map_err(exec_failed)?;
    width = dw;
    height = dh;

    dispatch_capture_mode(
        state,
        &tab,
        req.tab_id,
        width,
        height,
        scaled.as_ref(),
        redacted_regions,
        req.media,
    )
}

#[allow(clippy::too_many_arguments)]
async fn capture_surface<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    tab: &TabRecord,
    target: RequestedCaptureTarget,
    scale: f32,
    max_width: u32,
    max_height: u32,
    explicit_size: Option<(u32, u32)>,
    barrier: &mut CaptureBarrier,
) -> Result<CapturedSurface, AxpError> {
    match target {
        RequestedCaptureTarget::Viewport => {
            let (width, height, rgba, redacted) =
                capture_masked_tab_rgba(state, tab, max_width, max_height).await?;
            barrier.frame_ready(tab.viewport_rev).map_err(exec_failed)?;
            Ok(CapturedSurface {
                width,
                height,
                rgba,
                redacted_regions: redacted,
                web_pane_rect: DamageRect {
                    x: 0,
                    y: 0,
                    width,
                    height,
                },
            })
        }
        RequestedCaptureTarget::Chrome | RequestedCaptureTarget::Window => {
            capture_chrome_or_window_surface(
                state,
                tab,
                target == RequestedCaptureTarget::Window,
                scale,
                max_width,
                max_height,
                explicit_size,
                barrier,
            )
            .await
        }
    }
}

pub(crate) async fn capture_masked_tab_rgba<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    tab: &TabRecord,
    max_width: u32,
    max_height: u32,
) -> Result<(u32, u32, Vec<u8>, usize), AxpError> {
    let captured = state
        .adapter()
        .capture(tab.root_frame_id, max_width, max_height)
        .await
        .map_err(map_host_err)?;

    let expected_bytes =
        validate_canvas_budget(captured.width, captured.height).map_err(exec_failed)?;
    if captured.rgba.len() as u64 != expected_bytes {
        return Err(AxpError::ExecutionFailed {
            reason: format!(
                "capture buffer size mismatch: expected {expected_bytes} bytes, got {}",
                captured.rgba.len()
            ),
        });
    }

    let sensitive_rects: Vec<SensitiveRect> = captured
        .sensitive_rects
        .iter()
        .map(|r| SensitiveRect {
            rect: DamageRect {
                x: r.x,
                y: r.y,
                width: r.width,
                height: r.height,
            },
            reason: SensitiveReason::HostPolicyRule,
        })
        .collect();
    let mut rgba = captured.rgba;
    let redacted_regions =
        mask_rgba_for_agent(captured.width, captured.height, &mut rgba, &sensitive_rects)
            .map_err(exec_failed)?;
    Ok((captured.width, captured.height, rgba, redacted_regions))
}

#[allow(clippy::too_many_arguments)]
fn dispatch_capture_mode<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    tab: &TabRecord,
    tab_id: u64,
    width: u32,
    height: u32,
    rgba: &[u8],
    redacted_regions: usize,
    media: CaptureMediaOptions,
) -> Result<InProcessOutput, AxpError> {
    match media.mode {
        CaptureMode::Screenshot => store_capture_artifact(
            state,
            tab,
            tab_id,
            width,
            height,
            rgba,
            redacted_regions,
            media.output_format,
        ),
        CaptureMode::Pdf => {
            store_pdf_artifact(state, tab, tab_id, width, height, rgba, redacted_regions)
        }
        CaptureMode::Record => store_record_artifact(
            state,
            tab,
            tab_id,
            width,
            height,
            rgba,
            redacted_regions,
            media,
        ),
        CaptureMode::Stream => store_stream_artifact(
            state,
            tab,
            tab_id,
            width,
            height,
            rgba,
            redacted_regions,
            media,
        ),
        CaptureMode::Audio => store_audio_capture_artifact(state, tab, tab_id, media),
    }
}

#[allow(clippy::too_many_arguments)]
fn store_pdf_artifact<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    tab: &TabRecord,
    tab_id: u64,
    width: u32,
    height: u32,
    rgba: &[u8],
    redacted_regions: usize,
) -> Result<InProcessOutput, AxpError> {
    let digest_hex = sha256_hex(rgba);
    let pdf = encode_rgba_pdf(width, height, rgba).map_err(exec_failed)?;
    let filename = format!("capture-tab{tab_id}-rev{}.pdf", tab.viewport_rev);
    let meta = state
        .artifact_store()
        .put_with_filename("application/pdf", Some(filename), Bytes::from(pdf))
        .map_err(exec_failed)?;
    InProcessOutput::json(&json!({
        "artifact": {
            "artifact_id": meta.id,
            "media_type": meta.media_type,
            "byte_len": meta.byte_len,
            "filename": meta.filename,
        },
        "mode": CaptureMode::Pdf.as_str(),
        "tab_id": tab_id,
        "frame_id": tab.root_frame_id,
        "document_epoch": tab.document_epoch,
        "viewport_rev": tab.viewport_rev,
        "width": width,
        "height": height,
        "digest_hex": digest_hex,
        "redacted_regions": redacted_regions,
    }))
}

#[allow(clippy::too_many_arguments)]
fn store_record_artifact<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    tab: &TabRecord,
    tab_id: u64,
    width: u32,
    height: u32,
    rgba: &[u8],
    redacted_regions: usize,
    media: CaptureMediaOptions,
) -> Result<InProcessOutput, AxpError> {
    let digest_hex = sha256_hex(rgba);
    let frame_count = bounded_record_frame_count(media.duration_secs, media.fps, media.max_frames);
    let y4m = encode_rgba_y4m(width, height, media.fps, rgba, frame_count).map_err(exec_failed)?;
    let filename = format!("capture-tab{tab_id}-rev{}.y4m", tab.viewport_rev);
    let meta = state
        .artifact_store()
        .put_with_filename("video/x-y4m", Some(filename), Bytes::from(y4m))
        .map_err(exec_failed)?;
    InProcessOutput::json(&json!({
        "artifact": {
            "artifact_id": meta.id,
            "media_type": meta.media_type,
            "byte_len": meta.byte_len,
            "filename": meta.filename,
        },
        "mode": media.mode.as_str(),
        "tab_id": tab_id,
        "frame_id": tab.root_frame_id,
        "document_epoch": tab.document_epoch,
        "viewport_rev": tab.viewport_rev,
        "width": width,
        "height": height,
        "fps": media.fps,
        "duration_secs": media.duration_secs,
        "frame_count": frame_count,
        "digest_hex": digest_hex,
        "redacted_regions": redacted_regions,
    }))
}

#[allow(clippy::too_many_arguments)]
fn store_stream_artifact<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    tab: &TabRecord,
    tab_id: u64,
    width: u32,
    height: u32,
    rgba: &[u8],
    redacted_regions: usize,
    media: CaptureMediaOptions,
) -> Result<InProcessOutput, AxpError> {
    let (summary, received_rgba) = negotiate_loopback_stream(
        state.session_id(),
        tab_id,
        tab.root_frame_id,
        tab.viewport_rev,
        width,
        height,
        rgba.to_vec(),
        media.fps,
        media.max_frames,
        media.video,
        media.audio,
        media.stream_frames,
    )
    .map_err(exec_failed)?;
    let digest_hex = sha256_hex(&received_rgba);
    let png = encode_rgba_png(width, height, &received_rgba, MAX_ENCODED_CAPTURE_BYTES)
        .map_err(exec_failed)?;
    let filename = format!("stream-tab{tab_id}-rev{}.png", tab.viewport_rev);
    let meta = state
        .artifact_store()
        .put_with_filename("image/png", Some(filename), Bytes::from(png))
        .map_err(exec_failed)?;
    InProcessOutput::json(&json!({
        "artifact": {
            "artifact_id": meta.id,
            "media_type": meta.media_type,
            "byte_len": meta.byte_len,
            "filename": meta.filename,
        },
        "mode": media.mode.as_str(),
        "tab_id": tab_id,
        "frame_id": tab.root_frame_id,
        "document_epoch": tab.document_epoch,
        "viewport_rev": tab.viewport_rev,
        "width": width,
        "height": height,
        "digest_hex": digest_hex,
        "redacted_regions": redacted_regions,
        "stream": summary,
    }))
}

fn store_audio_capture_artifact<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    tab: &TabRecord,
    tab_id: u64,
    media: CaptureMediaOptions,
) -> Result<InProcessOutput, AxpError> {
    let (wav, sample_count) =
        encode_mono_wav(media.sample_rate, media.duration_secs).map_err(exec_failed)?;
    let digest_hex = sha256_hex(&wav);
    let filename = format!("capture-tab{tab_id}-rev{}.wav", tab.viewport_rev);
    let meta = state
        .artifact_store()
        .put_with_filename("audio/wav", Some(filename), Bytes::from(wav))
        .map_err(exec_failed)?;
    InProcessOutput::json(&json!({
        "artifact": {
            "artifact_id": meta.id,
            "media_type": meta.media_type,
            "byte_len": meta.byte_len,
            "filename": meta.filename,
        },
        "mode": media.mode.as_str(),
        "tab_id": tab_id,
        "frame_id": tab.root_frame_id,
        "document_epoch": tab.document_epoch,
        "viewport_rev": tab.viewport_rev,
        "sample_rate": media.sample_rate,
        "duration_secs": media.duration_secs,
        "sample_count": sample_count,
        "digest_hex": digest_hex,
        "redacted_regions": 0,
    }))
}

#[allow(clippy::too_many_arguments)]
fn store_capture_artifact<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    tab: &TabRecord,
    tab_id: u64,
    width: u32,
    height: u32,
    rgba: &[u8],
    redacted_regions: usize,
    output_format: ScreenshotFormat,
) -> Result<InProcessOutput, AxpError> {
    let digest_hex = sha256_hex(rgba);
    let max_png_bytes = if state.redact_chrome_sensitive_rects() {
        MAX_ENCODED_CAPTURE_BYTES
    } else {
        MAX_LOCAL_PNG_CAPTURE_BYTES
    };
    let (bytes, media_type, ext) = match output_format {
        ScreenshotFormat::Png => (
            encode_rgba_png(width, height, rgba, max_png_bytes).map_err(exec_failed)?,
            "image/png",
            "png",
        ),
        ScreenshotFormat::Ppm => (
            encode_rgba_ppm(width, height, rgba).map_err(exec_failed)?,
            "image/x-portable-pixmap",
            "ppm",
        ),
    };
    let filename = format!("capture-tab{tab_id}-rev{}.{ext}", tab.viewport_rev);
    let meta = state
        .artifact_store()
        .put_with_filename(media_type, Some(filename), Bytes::from(bytes))
        .map_err(exec_failed)?;
    let payload = json!({
        "artifact": {
            "artifact_id": meta.id,
            "media_type": meta.media_type,
            "byte_len": meta.byte_len,
            "filename": meta.filename,
        },
        "tab_id": tab_id,
        "frame_id": tab.root_frame_id,
        "document_epoch": tab.document_epoch,
        "viewport_rev": tab.viewport_rev,
        "width": width,
        "height": height,
        "digest_hex": digest_hex,
        "redacted_regions": redacted_regions,
    });
    InProcessOutput::json(&payload)
}

fn check_capture_policy<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    tab: &TabRecord,
    tab_id: u64,
) -> Result<(), AxpError> {
    let session_id = state.active_session_id();
    state
        .subsystems()
        .check_agent_capability(session_id, &tab.profile_id, BROWSER_CAPTURE)
        .map_err(map_host_err)?;
    state
        .subsystems()
        .check_agent_modality(session_id, tab_id, &tab.profile_id, ModalityKind::Image)
        .map_err(map_host_err)
}

fn open_capture_barrier(
    expected_viewport_rev: Option<u64>,
    actual_viewport_rev: u64,
) -> Result<CaptureBarrier, AxpError> {
    let pinned_rev = expected_viewport_rev.unwrap_or(actual_viewport_rev);
    let mut barrier = CaptureBarrier::new(pinned_rev);
    barrier.begin_display_lists().map_err(exec_failed)?;
    barrier
        .display_lists_ready(actual_viewport_rev)
        .map_err(exec_failed)?;
    Ok(barrier)
}

fn capture_max_side_ceiling<A: EngineAdapter + 'static>(state: &BrowserServerState<A>) -> u32 {
    if state.redact_chrome_sensitive_rects() {
        HARD_CAPTURE_MAX_SIDE
    } else {
        MAX_CANVAS_DIM
    }
}

fn parse_capture_params(params: &Value, max_side_ceiling: u32) -> Result<CaptureParams, AxpError> {
    let tab_id = require_u64(params, "tab_id")?;
    let expected_viewport_rev = optional_u64(params, "expected_viewport_rev")?;
    let scale = parse_capture_scale(params)?;
    let max_side_u64 =
        optional_u64(params, "max_side")?.unwrap_or(u64::from(DEFAULT_CAPTURE_MAX_SIDE));
    if max_side_u64 == 0 || max_side_u64 > u64::from(max_side_ceiling) {
        return Err(invalid_params(format!(
            "field `max_side` must be within 1..={max_side_ceiling}, got {max_side_u64}"
        )));
    }
    let max_side = u32::try_from(max_side_u64)
        .map_err(|_| invalid_params("field `max_side` exceeds u32 range"))?;
    let target_ref = optional_str(params, "target_ref")?.map(str::to_owned);
    let region = match params.get("region") {
        None | Some(Value::Null) => None,
        Some(value) => Some(parse_region(value)?),
    };
    if target_ref.is_some() && region.is_some() {
        return Err(invalid_params(
            "fields `region` and `target_ref` are mutually exclusive",
        ));
    }
    let target = match optional_str(params, "target")? {
        None | Some("viewport") => RequestedCaptureTarget::Viewport,
        Some("chrome") => RequestedCaptureTarget::Chrome,
        Some("window") => RequestedCaptureTarget::Window,
        Some(other) => {
            return Err(invalid_params(format!(
                "unsupported capture target `{other}`; expected viewport, chrome, or window"
            )));
        }
    };
    let media = parse_capture_media_options(params)?;
    Ok(CaptureParams {
        tab_id,
        expected_viewport_rev,
        scale,
        max_side,
        region,
        target_ref,
        target,
        media,
    })
}

fn parse_region(value: &Value) -> Result<DamageRect, AxpError> {
    let obj = value
        .as_object()
        .ok_or_else(|| invalid_params("field `region` must be an object"))?;
    for key in obj.keys() {
        if !matches!(key.as_str(), "x" | "y" | "width" | "height") {
            return Err(invalid_params(format!("unknown field `region.{key}`")));
        }
    }
    let read_u32 = |field: &str| -> Result<u32, AxpError> {
        let raw = obj
            .get(field)
            .and_then(Value::as_u64)
            .ok_or_else(|| invalid_params(format!("missing or non-integer `region.{field}`")))?;
        u32::try_from(raw)
            .map_err(|_| invalid_params(format!("field `region.{field}` exceeds u32 range")))
    };
    let width = read_u32("width")?;
    let height = read_u32("height")?;
    if width == 0 || height == 0 {
        return Err(invalid_params(
            "fields `region.width` and `region.height` must be >= 1",
        ));
    }
    Ok(DamageRect {
        x: read_u32("x")?,
        y: read_u32("y")?,
        width,
        height,
    })
}

#[allow(clippy::too_many_arguments)]
async fn resolve_target_ref_region<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    tab: &TabRecord,
    ref_hex: &str,
    scale_x: f64,
    scale_y: f64,
    offset_x: u32,
    offset_y: u32,
    frame_w: u32,
    frame_h: u32,
) -> Result<DamageRect, AxpError> {
    let token = decode_hex_opaque_ref(ref_hex).map_err(map_host_err)?;
    let payload = token
        .open(state.session_key())
        .map_err(|err| invalid_params(format!("invalid target_ref signature: {err}")))?;
    if payload.session_id != state.session_id() || payload.tab_id != tab.tab_id {
        return Err(invalid_params(
            "target_ref identity does not match live tab state",
        ));
    }
    if payload.frame_id != tab.root_frame_id {
        return Err(invalid_params(
            "target_ref must belong to the tab root frame for capture",
        ));
    }
    state
        .validate_tab_frame_ref(
            tab,
            payload.frame_id,
            payload.origin_id,
            payload.document_epoch,
        )
        .map_err(map_host_err)?;
    state
        .check_tab_subtree_frame_isolation(tab.tab_id, tab.root_frame_id, payload.frame_id)
        .map_err(map_host_err)?;

    let obs = fetch_consistent_observation(
        state,
        tab.tab_id,
        payload.frame_id,
        MAX_OBSERVE_NODES_FOR_TARGET_CROP,
    )
    .await?;
    let WireObservation::Patch(patch) = obs else {
        return Err(invalid_params(
            "target_ref bounds unavailable for current observation",
        ));
    };
    let node = patch
        .nodes
        .iter()
        .find(|n| {
            n.slot_index == payload.slot_index && n.slot_generation == payload.slot_generation
        })
        .ok_or_else(|| invalid_params("target_ref element not found in live frame"))?;
    bounds_to_clamped_rect(
        node.bounds,
        scale_x,
        scale_y,
        offset_x,
        offset_y,
        frame_w,
        frame_h,
    )
}

#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::too_many_arguments
)]
fn bounds_to_clamped_rect(
    bounds: [f32; 4],
    scale_x: f64,
    scale_y: f64,
    offset_x: u32,
    offset_y: u32,
    frame_w: u32,
    frame_h: u32,
) -> Result<DamageRect, AxpError> {
    let [bx, by, bw, bh] = bounds;
    if !bx.is_finite()
        || !by.is_finite()
        || !bw.is_finite()
        || !bh.is_finite()
        || bw <= 0.0
        || bh <= 0.0
    {
        return Err(invalid_params(
            "target_ref element has empty or invalid bounds",
        ));
    }
    let x0 = (f64::from(bx) * scale_x).floor().max(0.0) as u32;
    let y0 = (f64::from(by) * scale_y).floor().max(0.0) as u32;
    let x1 = ((f64::from(bx) + f64::from(bw)) * scale_x).ceil().max(0.0) as u32;
    let y1 = ((f64::from(by) + f64::from(bh)) * scale_y).ceil().max(0.0) as u32;
    let cx0 = x0.saturating_add(offset_x).min(frame_w);
    let cy0 = y0.saturating_add(offset_y).min(frame_h);
    let cx1 = x1.saturating_add(offset_x).min(frame_w);
    let cy1 = y1.saturating_add(offset_y).min(frame_h);
    if cx1 <= cx0 || cy1 <= cy0 {
        return Err(invalid_params(
            "target_ref element bounds lie outside captured frame",
        ));
    }
    Ok(DamageRect {
        x: cx0,
        y: cy0,
        width: cx1 - cx0,
        height: cy1 - cy0,
    })
}

fn parse_capture_scale(params: &Value) -> Result<f64, AxpError> {
    let scale = match params.get("scale") {
        None | Some(Value::Null) => 1.0,
        Some(value) => value
            .as_f64()
            .ok_or_else(|| invalid_params("field `scale` must be a finite number"))?,
    };
    if !scale.is_finite() || !(0.25..=4.0).contains(&scale) {
        return Err(invalid_params(format!(
            "field `scale` must be within 0.25..=4.0, got {scale}"
        )));
    }
    Ok(scale)
}

#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
fn scaled_canvas_bounds(scale: f64) -> (u32, u32) {
    let raw_w = f64::from(DEFAULT_VIEWPORT_WIDTH) * scale;
    let raw_h = f64::from(DEFAULT_VIEWPORT_HEIGHT) * scale;
    let max_dim = f64::from(MAX_CANVAS_DIM);
    let factor = (max_dim / raw_w).min(max_dim / raw_h).min(1.0);
    let width = ((raw_w * factor).round() as u32).clamp(1, MAX_CANVAS_DIM);
    let height = ((raw_h * factor).round() as u32).clamp(1, MAX_CANVAS_DIM);
    (width, height)
}

fn exec_failed(err: impl std::fmt::Display) -> AxpError {
    AxpError::ExecutionFailed {
        reason: err.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bounds_to_clamped_rect_applies_window_content_offset() {
        let rect = bounds_to_clamped_rect([10.0, 20.0, 100.0, 50.0], 1.0, 1.0, 240, 52, 1280, 800)
            .expect("clamped rect");
        assert_eq!(
            rect,
            DamageRect {
                x: 250,
                y: 72,
                width: 100,
                height: 50,
            }
        );
    }
}
