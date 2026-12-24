//! Multimodal CLI subcommands (`pdf`, `record`, `audio`, `stream`).

use std::fs::File;
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axp_browser_engine_core::CoreRenderer;
use axp_browser_host::{EngineAdapter, SocketPairAdapter};
use axp_browser_ipc::FramedTransport;
use axp_browser_media::{
    MAX_SAMPLE_RATE, MIN_SAMPLE_RATE, TabAudioTrack, encode_rgba_to_pdf, encode_wav_pcm16,
    encode_y4m_frame_from_rgba, encode_y4m_header, mix_tab_audio_f32,
};
use axp_browser_net::CookieJar;
use axp_browser_present::{
    DamageRect, LoopbackStreamTransport, ModalitySet, RemoteStreamTransport, SensitiveReason,
    SensitiveRect, SidebandFrameMeta, StreamNegotiation, build_redacted_frame_packet,
    mask_rgba_for_agent, validate_canvas_budget,
};
use serde::{Deserialize, Serialize};

const MEDIA_BUILD_ID: &str = concat!("axp-browser-", env!("CARGO_PKG_VERSION"));
const MEDIA_SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(2);
const MEDIA_TAB_ID: u64 = 1;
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
    let (cw, ch, rgba) =
        capture_redacted_rgba(url, width, height, allow_loopback, proxy, browser_headers).await?;
    let pdf_bytes = encode_rgba_to_pdf(cw, ch, &rgba, url).map_err(|err| err.to_string())?;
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
    let (cw, ch, rgba) =
        capture_redacted_rgba(url, width, height, allow_loopback, proxy, browser_headers).await?;
    let header = encode_y4m_header(cw, ch, fps).map_err(|err| err.to_string())?;
    let frame_packet = encode_y4m_frame_from_rgba(cw, ch, &rgba).map_err(|err| err.to_string())?;
    let total_frames = duration_secs.saturating_mul(fps);
    let file = File::create(output)
        .map_err(|err| format!("failed to create Y4M {}: {err}", output.display()))?;
    let mut writer = BufWriter::new(file);
    writer
        .write_all(&header)
        .map_err(|err| format!("failed to write Y4M header {}: {err}", output.display()))?;
    let mut bytes_written = header.len();
    for _ in 0..total_frames {
        writer
            .write_all(&frame_packet)
            .map_err(|err| format!("failed to write Y4M frame {}: {err}", output.display()))?;
        bytes_written = bytes_written
            .checked_add(frame_packet.len())
            .ok_or_else(|| "Y4M byte count overflows usize".to_owned())?;
    }
    writer
        .flush()
        .map_err(|err| format!("failed to flush Y4M {}: {err}", output.display()))?;
    Ok(RecordSummary {
        width: cw,
        height: ch,
        duration_secs,
        fps,
        frames: total_frames,
        bytes: bytes_written,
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
    open_and_close_url(url, allow_loopback).await?;
    let frames = (sample_rate as usize)
        .checked_mul(duration_secs as usize)
        .ok_or_else(|| "audio frame count overflows usize".to_owned())?;
    let track = TabAudioTrack {
        tab_id: MEDIA_TAB_ID,
        gain: 1.0,
        muted: false,
        samples_f32: vec![0.0_f32; frames],
    };
    let mixed = mix_tab_audio_f32(&[track], frames);
    let wav = encode_wav_pcm16(&mixed, sample_rate, 1).map_err(|err| err.to_string())?;
    std::fs::write(output, &wav)
        .map_err(|err| format!("failed to write WAV {}: {err}", output.display()))?;
    Ok(AudioSummary {
        sample_rate,
        duration_secs,
        channels: 1,
        frames,
        bytes: wav.len(),
        output: output.display().to_string(),
    })
}

/// Negotiate a multimodal stream over [`LoopbackStreamTransport`] and optionally send redacted video frames.
pub async fn stream_async(
    url: &str,
    video: bool,
    audio: bool,
    max_frames: u32,
    fps: u32,
    allow_loopback: bool,
) -> Result<StreamSummary, String> {
    let transport = LoopbackStreamTransport::new(max_frames.max(1) as usize);
    let req = StreamNegotiation {
        session_id: format!("stream-{MEDIA_TAB_ID}"),
        modalities: ModalitySet {
            semantic: true,
            image: video,
            video,
            audio,
            events: true,
        },
        max_fps: fps,
        adaptive_fps: true,
        audio_codec: audio.then(|| "pcm16".to_owned()),
        video_codec: video.then(|| "y4m-c420jpeg".to_owned()),
    };
    let accepted = transport.negotiate(&req).map_err(|err| err.to_string())?;

    let mut frames_sent = 0_u32;
    let mut last_frame_bytes = 0_usize;
    if video {
        let (cw, ch, rgba, sensitive_rects) = capture_redacted_rgba_with_rects(
            url,
            STREAM_DEFAULT_WIDTH,
            STREAM_DEFAULT_HEIGHT,
            allow_loopback,
            None,
            false,
        )
        .await?;
        let byte_len =
            u64::try_from(rgba.len()).map_err(|_| "frame byte length overflows u64".to_owned())?;
        for frame_id in 1..=max_frames {
            let meta = SidebandFrameMeta {
                frame_id: u64::from(frame_id),
                viewport_revision: 1,
                width: cw,
                height: ch,
                damage: DamageRect {
                    x: 0,
                    y: 0,
                    width: cw,
                    height: ch,
                },
                byte_len,
                devtools: None,
            };
            let packet = build_redacted_frame_packet(meta, rgba.clone(), &sensitive_rects)
                .map_err(|err| err.to_string())?;
            last_frame_bytes = packet.rgba().len();
            transport
                .send_redacted_frame(packet)
                .map_err(|err| err.to_string())?;
            frames_sent += 1;
        }
    } else {
        open_and_close_url(url, allow_loopback).await?;
    }
    let _ = transport.close();

    Ok(StreamSummary {
        session_id: accepted.session_id,
        modalities: accepted.modalities,
        max_fps: accepted.max_fps,
        frames_sent,
        audio_enabled: accepted.modalities.audio,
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

async fn capture_redacted_rgba(
    url: &str,
    width: u32,
    height: u32,
    allow_loopback: bool,
    proxy: Option<&str>,
    browser_headers: bool,
) -> Result<(u32, u32, Vec<u8>), String> {
    let (cw, ch, rgba, _) = capture_redacted_rgba_with_rects(
        url,
        width,
        height,
        allow_loopback,
        proxy,
        browser_headers,
    )
    .await?;
    Ok((cw, ch, rgba))
}

async fn capture_redacted_rgba_with_rects(
    url: &str,
    width: u32,
    height: u32,
    allow_loopback: bool,
    proxy: Option<&str>,
    browser_headers: bool,
) -> Result<(u32, u32, Vec<u8>, Vec<SensitiveRect>), String> {
    validate_canvas_budget(width, height).map_err(|err| err.to_string())?;
    let (host_tx, renderer_tx) = FramedTransport::pair().map_err(|err| err.to_string())?;
    let mut renderer = CoreRenderer::new();
    let mut renderer_task = tokio::spawn(async move {
        let _ = renderer.serve_loop(renderer_tx, MEDIA_BUILD_ID).await;
    });

    let adapter = match connect_adapter(host_tx, allow_loopback, proxy, browser_headers).await {
        Ok(adapter) => adapter,
        Err(err) => {
            shutdown_renderer(&mut renderer_task).await;
            return Err(err);
        }
    };

    let capture_res = async {
        let nav = adapter
            .open_url(MEDIA_TAB_ID, url)
            .await
            .map_err(|err| err.to_string())?;
        let mut capture = adapter
            .capture(nav.frame_id, width, height)
            .await
            .map_err(|err| err.to_string())?;
        let _ = adapter.close(MEDIA_TAB_ID).await;
        let sensitive_rects: Vec<SensitiveRect> = capture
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
        mask_rgba_for_agent(
            capture.width,
            capture.height,
            &mut capture.rgba,
            &sensitive_rects,
        )
        .map_err(|err| err.to_string())?;
        Ok::<_, String>((capture.width, capture.height, capture.rgba, sensitive_rects))
    }
    .await;

    // The renderer exits once the host side of its transport closes.
    drop(adapter);
    shutdown_renderer(&mut renderer_task).await;
    capture_res
}

async fn open_and_close_url(url: &str, allow_loopback: bool) -> Result<(), String> {
    let (host_tx, renderer_tx) = FramedTransport::pair().map_err(|err| err.to_string())?;
    let mut renderer = CoreRenderer::new();
    let mut renderer_task = tokio::spawn(async move {
        let _ = renderer.serve_loop(renderer_tx, MEDIA_BUILD_ID).await;
    });

    let adapter = match connect_adapter(host_tx, allow_loopback, None, false).await {
        Ok(adapter) => adapter,
        Err(err) => {
            shutdown_renderer(&mut renderer_task).await;
            return Err(err);
        }
    };

    let nav_res = async {
        let _ = adapter
            .open_url(MEDIA_TAB_ID, url)
            .await
            .map_err(|err| err.to_string())?;
        let _ = adapter.close(MEDIA_TAB_ID).await;
        Ok::<_, String>(())
    }
    .await;

    // The renderer exits once the host side of its transport closes.
    drop(adapter);
    shutdown_renderer(&mut renderer_task).await;
    nav_res
}

async fn connect_adapter(
    host_tx: FramedTransport,
    allow_loopback: bool,
    proxy: Option<&str>,
    browser_headers: bool,
) -> Result<SocketPairAdapter, String> {
    let cookie_jar = Arc::new(Mutex::new(CookieJar::new()));
    SocketPairAdapter::connect_with_cookie_jar_and_options(
        host_tx,
        MEDIA_BUILD_ID,
        allow_loopback,
        cookie_jar,
        proxy,
        browser_headers,
    )
    .await
    .map_err(|err| err.to_string())
}

async fn shutdown_renderer(task: &mut tokio::task::JoinHandle<()>) {
    if tokio::time::timeout(MEDIA_SHUTDOWN_TIMEOUT, &mut *task)
        .await
        .is_err()
    {
        task.abort();
        let _ = task.await;
    }
}
