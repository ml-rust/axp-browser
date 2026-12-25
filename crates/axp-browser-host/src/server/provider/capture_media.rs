//! Bounded pure-Rust media encoders and loopback stream negotiation for `browser.capture`.

pub(crate) use axp_browser_present::encode_rgba_pdf;
use axp_browser_present::{
    DamageRect, LoopbackStreamTransport, ModalitySet, RemoteStreamTransport, SidebandFrameMeta,
    StreamNegotiation, build_redacted_frame_packet, validate_canvas_budget,
};
use axp_core::Error as AxpError;
use serde::Serialize;
use serde_json::Value;

use crate::server::provider::mutation_safety::optional_bool;
use crate::server::provider::schemas::{invalid_params, optional_str, optional_u64};

const MAX_DURATION_SECS: u64 = 60;
const MAX_FPS: u64 = 60;
const MIN_SAMPLE_RATE: u64 = 8_000;
const MAX_SAMPLE_RATE: u64 = 192_000;
const MAX_RECORD_FRAMES: u64 = 100;
const MAX_AUDIO_SAMPLES: usize = 4_000_000;

/// Supported execution modes for `browser.capture`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum CaptureMode {
    #[default]
    Screenshot,
    Pdf,
    Record,
    Audio,
    Stream,
}

/// Supported image output formats for `browser.capture` (`mode: "screenshot"`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum ScreenshotFormat {
    #[default]
    Png,
    Ppm,
}

/// Parsed bounded media parameters for `browser.capture`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct CaptureMediaOptions {
    pub(crate) mode: CaptureMode,
    pub(crate) output_format: ScreenshotFormat,
    pub(crate) duration_secs: u64,
    pub(crate) fps: u32,
    pub(crate) sample_rate: u32,
    pub(crate) max_frames: u32,
    pub(crate) width: Option<u32>,
    pub(crate) height: Option<u32>,
    pub(crate) video: bool,
    pub(crate) audio: bool,
    pub(crate) stream_frames: u32,
}

/// Summary returned by `browser.capture` when `mode == "stream"`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(crate) struct StreamCaptureSummary {
    pub(crate) session_id: String,
    pub(crate) negotiated_fps: u32,
    pub(crate) adaptive_fps: bool,
    pub(crate) video_codec: Option<String>,
    pub(crate) audio_enabled: bool,
    pub(crate) video_enabled: bool,
    pub(crate) frames_sent: usize,
    pub(crate) frames_received: usize,
    pub(crate) last_frame_bytes: usize,
    pub(crate) redacted: bool,
    pub(crate) closed: bool,
}

impl CaptureMode {
    pub(crate) const fn as_str(self) -> &'static str {
        match self {
            Self::Screenshot => "screenshot",
            Self::Pdf => "pdf",
            Self::Record => "record",
            Self::Audio => "audio",
            Self::Stream => "stream",
        }
    }
}

/// Parse and bound media capture options from `browser.capture` params.
pub(crate) fn parse_capture_media_options(params: &Value) -> Result<CaptureMediaOptions, AxpError> {
    let mode = match optional_str(params, "mode")? {
        None | Some("screenshot") => CaptureMode::Screenshot,
        Some("pdf") => CaptureMode::Pdf,
        Some("record") => CaptureMode::Record,
        Some("audio") => CaptureMode::Audio,
        Some("stream") => CaptureMode::Stream,
        Some(other) => {
            return Err(invalid_params(format!(
                "unsupported capture mode `{other}`; expected screenshot, pdf, record, audio, or stream"
            )));
        }
    };
    let output_format = match optional_str(params, "output_format")? {
        None | Some("png") => ScreenshotFormat::Png,
        Some("ppm") => ScreenshotFormat::Ppm,
        Some(other) => {
            return Err(invalid_params(format!(
                "unsupported output_format `{other}`; expected png or ppm"
            )));
        }
    };
    let duration_secs = parse_bounded_u64(params, "duration_secs", 1, 1, MAX_DURATION_SECS)?;
    let fps_u64 = parse_bounded_u64(params, "fps", 10, 1, MAX_FPS)?;
    let sample_rate_u64 = parse_bounded_u64(
        params,
        "sample_rate",
        16_000,
        MIN_SAMPLE_RATE,
        MAX_SAMPLE_RATE,
    )?;
    let max_frames_u64 = parse_bounded_u64(params, "max_frames", 10, 1, MAX_RECORD_FRAMES)?;
    let width = match optional_u64(params, "width")? {
        Some(raw) => Some(
            u32::try_from(raw).map_err(|_| invalid_params("field `width` exceeds u32 range"))?,
        ),
        None => None,
    };
    let height = match optional_u64(params, "height")? {
        Some(raw) => Some(
            u32::try_from(raw).map_err(|_| invalid_params("field `height` exceeds u32 range"))?,
        ),
        None => None,
    };
    if let (Some(w), Some(h)) = (width, height) {
        validate_canvas_budget(w, h).map_err(|err| invalid_params(err.to_string()))?;
    } else if width.is_some() || height.is_some() {
        return Err(invalid_params(
            "fields `width` and `height` must be provided together",
        ));
    }
    let video = optional_bool(params, "video")?.unwrap_or(true);
    let audio = optional_bool(params, "audio")?.unwrap_or(false);
    let stream_frames_u64 = parse_bounded_u64(params, "stream_frames", 1, 1, MAX_RECORD_FRAMES)?;
    Ok(CaptureMediaOptions {
        mode,
        output_format,
        duration_secs,
        fps: u32::try_from(fps_u64).unwrap_or(10),
        sample_rate: u32::try_from(sample_rate_u64).unwrap_or(16_000),
        max_frames: u32::try_from(max_frames_u64).unwrap_or(10),
        width,
        height,
        video,
        audio,
        stream_frames: u32::try_from(stream_frames_u64).unwrap_or(1),
    })
}

fn parse_bounded_u64(
    params: &Value,
    field: &str,
    default: u64,
    min: u64,
    max: u64,
) -> Result<u64, AxpError> {
    let value = optional_u64(params, field)?.unwrap_or(default);
    if value < min || value > max {
        return Err(invalid_params(format!(
            "field `{field}` must be within {min}..={max}, got {value}"
        )));
    }
    Ok(value)
}

/// Compute bounded frame count for `record` mode (`min(max_frames, duration_secs * fps)`, cap 100).
pub(crate) fn bounded_record_frame_count(duration_secs: u64, fps: u32, max_frames: u32) -> usize {
    let requested = duration_secs.saturating_mul(u64::from(fps.max(1)));
    let capped = requested
        .min(u64::from(max_frames.max(1)))
        .clamp(1, MAX_RECORD_FRAMES);
    usize::try_from(capped).unwrap_or(1)
}

/// Encode a redacted RGBA8 buffer as a binary PPM (`P6`) image.
pub(crate) fn encode_rgba_ppm(width: u32, height: u32, rgba: &[u8]) -> Result<Vec<u8>, String> {
    validate_rgba_len(width, height, rgba)?;
    let header = format!("P6\n{width} {height}\n255\n");
    let rgb_len = (rgba.len() / 4).saturating_mul(3);
    let mut out = Vec::with_capacity(header.len().saturating_add(rgb_len));
    out.extend_from_slice(header.as_bytes());
    for px in rgba.as_chunks::<4>().0 {
        out.push(px[0]);
        out.push(px[1]);
        out.push(px[2]);
    }
    Ok(out)
}

/// Encode redacted RGBA8 frames into a valid YUV4MPEG2 (`C420jpeg`) byte stream.
pub(crate) fn encode_rgba_y4m(
    width: u32,
    height: u32,
    fps: u32,
    rgba: &[u8],
    frame_count: usize,
) -> Result<Vec<u8>, String> {
    validate_rgba_len(width, height, rgba)?;
    let clamped_frames = frame_count.clamp(1, usize::try_from(MAX_RECORD_FRAMES).unwrap_or(100));
    let w = (width as usize).max(1);
    let h = (height as usize).max(1);
    let y4m_w = if w >= 2 { w & !1 } else { 2 };
    let y4m_h = if h >= 2 { h & !1 } else { 2 };
    let chroma_w = y4m_w / 2;
    let chroma_h = y4m_h / 2;

    let mut y_plane = vec![16_u8; y4m_w.saturating_mul(y4m_h)];
    let mut u_plane = vec![128_u8; chroma_w.saturating_mul(chroma_h)];
    let mut v_plane = vec![128_u8; chroma_w.saturating_mul(chroma_h)];

    for y in 0..y4m_h {
        let sy = y.min(h - 1);
        for x in 0..y4m_w {
            let sx = x.min(w - 1);
            let idx = (sy * w + sx) * 4;
            let r = i32::from(rgba[idx]);
            let g = i32::from(rgba[idx + 1]);
            let b = i32::from(rgba[idx + 2]);
            let y_val = ((66 * r + 129 * g + 25 * b + 128) >> 8) + 16;
            y_plane[y * y4m_w + x] = clamp_u8(y_val);
            if y % 2 == 0 && x % 2 == 0 {
                let u_val = ((-38 * r - 74 * g + 112 * b + 128) >> 8) + 128;
                let v_val = ((112 * r - 94 * g - 18 * b + 128) >> 8) + 128;
                let ci = (y / 2) * chroma_w + (x / 2);
                u_plane[ci] = clamp_u8(u_val);
                v_plane[ci] = clamp_u8(v_val);
            }
        }
    }

    let safe_fps = fps.max(1);
    let header = format!("YUV4MPEG2 W{y4m_w} H{y4m_h} F{safe_fps}:1 Ip A1:1 C420jpeg\n");
    let frame_bytes = 6 + y_plane.len() + u_plane.len() + v_plane.len();
    let mut out = Vec::with_capacity(header.len() + frame_bytes.saturating_mul(clamped_frames));
    out.extend_from_slice(header.as_bytes());
    for _ in 0..clamped_frames {
        out.extend_from_slice(b"FRAME\n");
        out.extend_from_slice(&y_plane);
        out.extend_from_slice(&u_plane);
        out.extend_from_slice(&v_plane);
    }
    Ok(out)
}

/// Encode a bounded mono 16-bit PCM WAV artifact (`audio/wav`).
pub(crate) fn encode_mono_wav(
    sample_rate: u32,
    duration_secs: u64,
) -> Result<(Vec<u8>, usize), String> {
    let sr = sample_rate.clamp(8_000, 192_000);
    let secs = duration_secs.clamp(1, MAX_DURATION_SECS);
    let sample_count = usize::try_from(u64::from(sr).saturating_mul(secs))
        .unwrap_or(MAX_AUDIO_SAMPLES)
        .min(MAX_AUDIO_SAMPLES);
    let data_bytes = u32::try_from(sample_count.saturating_mul(2))
        .map_err(|_| "WAV data size exceeds u32 range".to_owned())?;
    let riff_size = data_bytes
        .checked_add(36)
        .ok_or_else(|| "WAV RIFF size overflow".to_owned())?;
    let byte_rate = sr.saturating_mul(2);

    let mut out = Vec::with_capacity(44 + sample_count.saturating_mul(2));
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&riff_size.to_le_bytes());
    out.extend_from_slice(b"WAVE");
    out.extend_from_slice(b"fmt ");
    out.extend_from_slice(&16_u32.to_le_bytes());
    out.extend_from_slice(&1_u16.to_le_bytes()); // PCM
    out.extend_from_slice(&1_u16.to_le_bytes()); // mono
    out.extend_from_slice(&sr.to_le_bytes());
    out.extend_from_slice(&byte_rate.to_le_bytes());
    out.extend_from_slice(&2_u16.to_le_bytes()); // block align
    out.extend_from_slice(&16_u16.to_le_bytes()); // bits per sample
    out.extend_from_slice(b"data");
    out.extend_from_slice(&data_bytes.to_le_bytes());
    out.resize(44 + sample_count.saturating_mul(2), 0);
    Ok((out, sample_count))
}

/// Negotiate a [`LoopbackStreamTransport`] stream, transmit the redacted RGBA frame,
/// verify receipt, and return `(summary, received_rgba)`.
#[allow(clippy::too_many_arguments)]
pub(crate) fn negotiate_loopback_stream(
    session_id: u64,
    tab_id: u64,
    frame_id: u64,
    viewport_rev: u64,
    width: u32,
    height: u32,
    rgba: Vec<u8>,
    fps: u32,
    max_frames: u32,
    video: bool,
    audio: bool,
    stream_frames: u32,
) -> Result<(StreamCaptureSummary, Vec<u8>), String> {
    let total_frames = if video {
        stream_frames.min(max_frames.max(1)).max(1)
    } else {
        0
    };
    let queue_cap = usize::try_from(max_frames.clamp(1, MAX_RECORD_FRAMES as u32)).unwrap_or(1);
    let transport = LoopbackStreamTransport::new(queue_cap);
    let req = StreamNegotiation {
        session_id: format!("capture-{session_id}-tab{tab_id}"),
        modalities: ModalitySet {
            semantic: true,
            image: video,
            video,
            audio,
            events: false,
        },
        max_fps: fps.max(1),
        adaptive_fps: true,
        audio_codec: audio.then(|| "pcm16".to_owned()),
        video_codec: video.then(|| "y4m".to_owned()),
    };
    let accepted = transport
        .negotiate(&req)
        .map_err(|err| format!("stream negotiation failed: {err}"))?;
    let mut frames_sent = 0_usize;
    let mut frames_received = 0_usize;
    let mut is_redacted = !video;
    let mut last_frame_bytes = 0_usize;
    let mut received_rgba = rgba;
    for idx in 0..total_frames {
        let meta = SidebandFrameMeta {
            frame_id: frame_id.saturating_add(u64::from(idx)),
            viewport_revision: viewport_rev,
            width,
            height,
            damage: DamageRect {
                x: 0,
                y: 0,
                width,
                height,
            },
            byte_len: received_rgba.len() as u64,
            devtools: None,
        };
        let packet = build_redacted_frame_packet(meta, received_rgba, &[])
            .map_err(|err| format!("failed to build redacted frame packet: {err}"))?;
        is_redacted = packet.is_redacted();
        last_frame_bytes = packet.rgba().len();
        transport
            .send_redacted_frame(packet)
            .map_err(|err| format!("failed to send redacted frame: {err}"))?;
        frames_sent += 1;
        let popped = transport
            .pop_frame()
            .map_err(|err| format!("failed to pop loopback frame: {err}"))?
            .ok_or_else(|| "loopback transport dropped transmitted frame".to_owned())?;
        let (_meta, frame_bytes) = popped.into_parts();
        received_rgba = frame_bytes;
        frames_received += 1;
    }
    transport
        .close()
        .map_err(|err| format!("failed to close loopback transport: {err}"))?;

    Ok((
        StreamCaptureSummary {
            session_id: accepted.session_id,
            negotiated_fps: accepted.max_fps,
            adaptive_fps: accepted.adaptive_fps,
            video_codec: accepted.video_codec,
            audio_enabled: accepted.modalities.audio,
            video_enabled: accepted.modalities.video,
            frames_sent,
            frames_received,
            last_frame_bytes,
            redacted: is_redacted,
            closed: true,
        },
        received_rgba,
    ))
}

fn validate_rgba_len(width: u32, height: u32, rgba: &[u8]) -> Result<(), String> {
    if width == 0 || height == 0 {
        return Err("capture frame dimensions must be >= 1".to_owned());
    }
    let expected = (width as usize)
        .checked_mul(height as usize)
        .and_then(|px| px.checked_mul(4))
        .ok_or_else(|| "capture frame byte size overflow".to_owned())?;
    if rgba.len() != expected {
        return Err(format!(
            "RGBA buffer size mismatch: expected {expected} bytes, got {}",
            rgba.len()
        ));
    }
    Ok(())
}

fn clamp_u8(val: i32) -> u8 {
    u8::try_from(val.clamp(0, 255)).unwrap_or(0)
}
