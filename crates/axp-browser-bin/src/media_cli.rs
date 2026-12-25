//! Multimodal CLI subcommands (`pdf`, `record`, `audio`, `stream`).

use std::path::{Path, PathBuf};
use std::process::ExitCode;

use axp_browser_media::{MAX_SAMPLE_RATE, MIN_SAMPLE_RATE};
use axp_browser_present::{ModalitySet, validate_canvas_budget};
use axp_browser_proto::BROWSER_CAPTURE;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::host_cli::EphemeralHost;

const MEDIA_BUILD_ID: &str = concat!("axp-browser-", env!("CARGO_PKG_VERSION"));
const MAX_DURATION_SECS: u32 = 60;
const MAX_RECORD_FPS: u32 = 60;
const MAX_STREAM_FRAMES: u32 = 100;
const STREAM_DEFAULT_WIDTH: u32 = 320;
const STREAM_DEFAULT_HEIGHT: u32 = 180;

/// Compact JSON summary emitted by `axp-browser pdf`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PdfSummary {
    /// Captured page width in pixels.
    pub width: u32,
    /// Captured page height in pixels.
    pub height: u32,
    /// Written PDF file byte length.
    pub bytes: usize,
    /// Output path written.
    pub output: String,
}

/// Compact JSON summary emitted by `axp-browser record`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecordSummary {
    /// Recorded video width in pixels.
    pub width: u32,
    /// Recorded video height in pixels.
    pub height: u32,
    /// Duration in seconds.
    pub duration_secs: u32,
    /// Frames per second.
    pub fps: u32,
    /// Total frames written.
    pub frames: u32,
    /// Written Y4M file byte length.
    pub bytes: usize,
    /// Output path written.
    pub output: String,
}

/// Compact JSON summary emitted by `axp-browser audio`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AudioSummary {
    /// Audio sample rate in Hz.
    pub sample_rate: u32,
    /// Duration in seconds.
    pub duration_secs: u32,
    /// Channel count (`1` for mono).
    pub channels: u16,
    /// Total PCM sample frames encoded.
    pub frames: usize,
    /// Written WAV file byte length.
    pub bytes: usize,
    /// Output path written.
    pub output: String,
}

/// Compact JSON summary emitted by `axp-browser stream`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StreamSummary {
    /// Negotiated session identifier.
    pub session_id: String,
    /// Negotiated modalities.
    pub modalities: ModalitySet,
    /// Negotiated max frames per second.
    pub max_fps: u32,
    /// Number of redacted video frames transmitted over loopback.
    pub frames_sent: u32,
    /// Whether an audio track was negotiated.
    pub audio_enabled: bool,
    /// Byte length of the last transmitted frame packet (`0` when video is disabled).
    pub last_frame_bytes: usize,
}

/// Run `axp-browser pdf` to capture a redacted single-page PDF 1.4 export.
pub fn run_pdf(
    url: String,
    width: u32,
    height: u32,
    output: PathBuf,
    allow_loopback: bool,
    proxy: Option<String>,
    browser_headers: bool,
) -> ExitCode {
    if url.trim().is_empty() {
        eprintln!("axp-browser pdf: URL must not be empty");
        return ExitCode::from(2);
    }
    if let Err(err) = validate_canvas_budget(width, height) {
        eprintln!("axp-browser pdf: {err}");
        return ExitCode::from(2);
    }
    run_media_json(
        "pdf",
        pdf_async_with_options(
            &url,
            width,
            height,
            &output,
            allow_loopback,
            proxy.as_deref(),
            browser_headers,
        ),
    )
}

/// Run `axp-browser record` to capture a redacted `YUV4MPEG2` (`.y4m`) recording.
#[allow(clippy::too_many_arguments)]
pub fn run_record(
    url: String,
    duration_secs: u32,
    fps: u32,
    width: u32,
    height: u32,
    output: PathBuf,
    allow_loopback: bool,
    proxy: Option<String>,
    browser_headers: bool,
) -> ExitCode {
    if url.trim().is_empty() {
        eprintln!("axp-browser record: URL must not be empty");
        return ExitCode::from(2);
    }
    if !(1..=MAX_DURATION_SECS).contains(&duration_secs) {
        eprintln!("axp-browser record: --duration-secs must be in 1..={MAX_DURATION_SECS}");
        return ExitCode::from(2);
    }
    if !(1..=MAX_RECORD_FPS).contains(&fps) {
        eprintln!("axp-browser record: --fps must be in 1..={MAX_RECORD_FPS}");
        return ExitCode::from(2);
    }
    if width < 2 || height < 2 || !width.is_multiple_of(2) || !height.is_multiple_of(2) {
        eprintln!("axp-browser record: width and height must be even and >= 2");
        return ExitCode::from(2);
    }
    if let Err(err) = validate_canvas_budget(width, height) {
        eprintln!("axp-browser record: {err}");
        return ExitCode::from(2);
    }
    run_media_json(
        "record",
        record_async_with_options(
            &url,
            duration_secs,
            fps,
            width,
            height,
            &output,
            allow_loopback,
            proxy.as_deref(),
            browser_headers,
        ),
    )
}

/// Run `axp-browser audio` to capture an isolated tab audio mix as a RIFF/WAVE `.wav` file.
pub fn run_audio(
    url: String,
    duration_secs: u32,
    sample_rate: u32,
    output: PathBuf,
    allow_loopback: bool,
) -> ExitCode {
    if url.trim().is_empty() {
        eprintln!("axp-browser audio: URL must not be empty");
        return ExitCode::from(2);
    }
    if !(1..=MAX_DURATION_SECS).contains(&duration_secs) {
        eprintln!("axp-browser audio: --duration-secs must be in 1..={MAX_DURATION_SECS}");
        return ExitCode::from(2);
    }
    if !(MIN_SAMPLE_RATE..=MAX_SAMPLE_RATE).contains(&sample_rate) {
        eprintln!(
            "axp-browser audio: --sample-rate must be in {MIN_SAMPLE_RATE}..={MAX_SAMPLE_RATE}"
        );
        return ExitCode::from(2);
    }
    run_media_json(
        "audio",
        audio_async(&url, duration_secs, sample_rate, &output, allow_loopback),
    )
}

/// Run `axp-browser stream` to negotiate a multimodal loopback stream and report its summary.
pub fn run_stream(
    url: String,
    video: bool,
    audio: bool,
    max_frames: u32,
    fps: u32,
    allow_loopback: bool,
) -> ExitCode {
    if url.trim().is_empty() {
        eprintln!("axp-browser stream: URL must not be empty");
        return ExitCode::from(2);
    }
    if !(1..=MAX_STREAM_FRAMES).contains(&max_frames) {
        eprintln!("axp-browser stream: --max-frames must be in 1..={MAX_STREAM_FRAMES}");
        return ExitCode::from(2);
    }
    if !(1..=MAX_RECORD_FPS).contains(&fps) {
        eprintln!("axp-browser stream: --fps must be in 1..={MAX_RECORD_FPS}");
        return ExitCode::from(2);
    }
    run_media_json(
        "stream",
        stream_async(&url, video, audio, max_frames, fps, allow_loopback),
    )
}

/// Open `url`, capture a redacted RGBA frame, and write a single-page PDF 1.4 file.
pub async fn pdf_async(
    url: &str,
    width: u32,
    height: u32,
    output: &Path,
    allow_loopback: bool,
) -> Result<PdfSummary, String> {
    pdf_async_with_options(url, width, height, output, allow_loopback, None, false).await
}

/// Open `url` with explicit proxy and browser-header options, capture a redacted RGBA frame,
/// and write a single-page PDF 1.4 file.
pub async fn pdf_async_with_options(
    url: &str,
    width: u32,
    height: u32,
    output: &Path,
    allow_loopback: bool,
    proxy: Option<&str>,
    browser_headers: bool,
) -> Result<PdfSummary, String> {
    validate_canvas_budget(width, height).map_err(|err| err.to_string())?;
    let (resp, pdf_bytes) = run_media_capture(
        url,
        allow_loopback,
        proxy,
        browser_headers,
        |tab_id| {
            json!({
                "tab_id": tab_id,
                "mode": "pdf",
                "width": width,
                "height": height,
                "max_side": width.max(height),
            })
        },
        true,
    )
    .await?;
    let cw = read_u32_field(&resp, "width", width)?;
    let ch = read_u32_field(&resp, "height", height)?;
    std::fs::write(output, &pdf_bytes)
        .map_err(|err| format!("failed to write PDF {}: {err}", output.display()))?;
    Ok(PdfSummary {
        width: cw,
        height: ch,
        bytes: pdf_bytes.len(),
        output: output.display().to_string(),
    })
}

/// Open `url`, capture a redacted RGBA frame, and write a `YUV4MPEG2` (`.y4m`) recording.
pub async fn record_async(
    url: &str,
    duration_secs: u32,
    fps: u32,
    width: u32,
    height: u32,
    output: &Path,
    allow_loopback: bool,
) -> Result<RecordSummary, String> {
    record_async_with_options(
        url,
        duration_secs,
        fps,
        width,
        height,
        output,
        allow_loopback,
        None,
        false,
    )
    .await
}

/// Open `url` with explicit proxy and browser-header options, capture a redacted RGBA frame,
/// and write a `YUV4MPEG2` (`.y4m`) recording.
#[allow(clippy::too_many_arguments)]
pub async fn record_async_with_options(
    url: &str,
    duration_secs: u32,
    fps: u32,
    width: u32,
    height: u32,
    output: &Path,
    allow_loopback: bool,
    proxy: Option<&str>,
    browser_headers: bool,
) -> Result<RecordSummary, String> {
    validate_canvas_budget(width, height).map_err(|err| err.to_string())?;
    let max_frames = duration_secs.saturating_mul(fps).clamp(1, 100);
    let (resp, y4m_bytes) = run_media_capture(
        url,
        allow_loopback,
        proxy,
        browser_headers,
        |tab_id| {
            json!({
                "tab_id": tab_id,
                "mode": "record",
                "duration_secs": duration_secs,
                "fps": fps,
                "max_frames": max_frames,
                "width": width,
                "height": height,
                "max_side": width.max(height),
            })
        },
        true,
    )
    .await?;
    let cw = read_u32_field(&resp, "width", width)?;
    let ch = read_u32_field(&resp, "height", height)?;
    let frames = read_u32_field(&resp, "frame_count", max_frames)?;
    std::fs::write(output, &y4m_bytes)
        .map_err(|err| format!("failed to write Y4M {}: {err}", output.display()))?;
    Ok(RecordSummary {
        width: cw,
        height: ch,
        duration_secs,
        fps,
        frames,
        bytes: y4m_bytes.len(),
        output: output.display().to_string(),
    })
}

/// Open `url`, mix isolated tab audio, and write a mono 16-bit PCM RIFF/WAVE `.wav` file.
pub async fn audio_async(
    url: &str,
    duration_secs: u32,
    sample_rate: u32,
    output: &Path,
    allow_loopback: bool,
) -> Result<AudioSummary, String> {
    let (resp, wav_bytes) = run_media_capture(
        url,
        allow_loopback,
        None,
        false,
        |tab_id| {
            json!({
                "tab_id": tab_id,
                "mode": "audio",
                "duration_secs": duration_secs,
                "sample_rate": sample_rate,
            })
        },
        true,
    )
    .await?;
    let frames = usize::try_from(
        resp["sample_count"]
            .as_u64()
            .unwrap_or(u64::from(sample_rate).saturating_mul(u64::from(duration_secs))),
    )
    .map_err(|_| "audio sample_count overflows usize".to_owned())?;
    std::fs::write(output, &wav_bytes)
        .map_err(|err| format!("failed to write WAV {}: {err}", output.display()))?;
    Ok(AudioSummary {
        sample_rate,
        duration_secs,
        channels: 1,
        frames,
        bytes: wav_bytes.len(),
        output: output.display().to_string(),
    })
}

/// Negotiate a multimodal stream over `browser.capture` (`mode: "stream"`) and return its summary.
pub async fn stream_async(
    url: &str,
    video: bool,
    audio: bool,
    max_frames: u32,
    fps: u32,
    allow_loopback: bool,
) -> Result<StreamSummary, String> {
    let (resp, _) = run_media_capture(
        url,
        allow_loopback,
        None,
        false,
        |tab_id| {
            json!({
                "tab_id": tab_id,
                "mode": "stream",
                "video": video,
                "audio": audio,
                "fps": fps,
                "max_frames": max_frames.max(1),
                "stream_frames": max_frames.max(1),
                "width": STREAM_DEFAULT_WIDTH,
                "height": STREAM_DEFAULT_HEIGHT,
                "max_side": STREAM_DEFAULT_WIDTH.max(STREAM_DEFAULT_HEIGHT),
            })
        },
        false,
    )
    .await?;
    let stream = &resp["stream"];
    let video_enabled = stream["video_enabled"].as_bool().unwrap_or(video);
    let audio_enabled = stream["audio_enabled"].as_bool().unwrap_or(audio);
    let frames_sent = u32::try_from(stream["frames_sent"].as_u64().unwrap_or(0))
        .map_err(|_| "stream frames_sent overflows u32".to_owned())?;
    let last_frame_bytes = usize::try_from(stream["last_frame_bytes"].as_u64().unwrap_or(0))
        .map_err(|_| "stream last_frame_bytes overflows usize".to_owned())?;
    let negotiated_fps = read_u32_field(stream, "negotiated_fps", fps)?;
    let session_id = stream["session_id"]
        .as_str()
        .unwrap_or("capture-stream")
        .to_owned();
    Ok(StreamSummary {
        session_id,
        modalities: ModalitySet {
            semantic: true,
            image: video_enabled,
            video: video_enabled,
            audio: audio_enabled,
            events: false,
        },
        max_fps: negotiated_fps,
        frames_sent,
        audio_enabled,
        last_frame_bytes,
    })
}

fn run_media_json<T, F>(label: &str, fut: F) -> ExitCode
where
    T: Serialize,
    F: std::future::Future<Output = Result<T, String>>,
{
    let runtime = match tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
    {
        Ok(rt) => rt,
        Err(err) => {
            eprintln!("failed to build tokio runtime: {err}");
            return ExitCode::from(1);
        }
    };
    match runtime.block_on(fut) {
        Ok(summary) => match serde_json::to_string(&summary) {
            Ok(json) => {
                println!("{json}");
                ExitCode::SUCCESS
            }
            Err(err) => {
                eprintln!("axp-browser {label} failed to serialize summary: {err}");
                ExitCode::from(1)
            }
        },
        Err(err) => {
            eprintln!("axp-browser {label} failed: {err}");
            ExitCode::from(1)
        }
    }
}

async fn run_media_capture<F>(
    url: &str,
    allow_loopback: bool,
    proxy: Option<&str>,
    browser_headers: bool,
    build_params: F,
    read_artifact: bool,
) -> Result<(Value, Vec<u8>), String>
where
    F: FnOnce(u64) -> Value,
{
    let host = EphemeralHost::spawn(
        MEDIA_BUILD_ID,
        allow_loopback,
        false,
        proxy,
        browser_headers,
    )
    .await?;
    let result = async {
        let tab_id = host.open_tab(url).await?;
        let params = build_params(tab_id);
        let resp_res = host.call(BROWSER_CAPTURE, &params).await;
        host.close_tab(tab_id).await;
        let resp = resp_res?;
        let bytes = if read_artifact {
            host.read_artifact_bytes(&resp)?
        } else {
            Vec::new()
        };
        Ok::<_, String>((resp, bytes))
    }
    .await;
    host.shutdown().await;
    result
}

fn read_u32_field(value: &Value, field: &str, fallback: u32) -> Result<u32, String> {
    let raw = value[field].as_u64().unwrap_or(u64::from(fallback));
    u32::try_from(raw).map_err(|_| format!("response field `{field}` exceeds u32 range"))
}
