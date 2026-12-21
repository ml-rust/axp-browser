//! Presentation sideband viewer command (`axp-browser viewer`).

use std::path::{Path, PathBuf};
use std::process::ExitCode;

use axp_browser_present::ViewerInputEvent;
use serde::{Deserialize, Serialize};

/// Maximum number of frames a single `axp-browser viewer` invocation will receive.
pub const MAX_VIEWER_FRAMES: u32 = 100;
/// Maximum number of input events a single `axp-browser viewer` invocation will send.
pub const MAX_VIEWER_INPUT_EVENTS: usize = 256;
/// Maximum byte size accepted for `--input-events` files.
pub const MAX_VIEWER_INPUT_FILE_BYTES: u64 = 1_048_576;

/// Compact JSON summary emitted by `axp-browser viewer` after receiving frames.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ViewerSummary {
    /// Frame width in physical pixels.
    pub width: u32,
    /// Frame height in physical pixels.
    pub height: u32,
    /// Monotonic frame sequence identifier of the last received frame.
    pub frame_id: u64,
    /// Viewport geometry revision rendered by the last received frame.
    pub viewport_revision: u64,
    /// Byte length of the RGBA8 payload in the sealed `memfd`.
    pub byte_len: u64,
    /// Output path where the last frame was written as binary `P6` PPM, if requested.
    pub dumped_to: Option<String>,
    /// Number of scripted viewer input events transmitted after frame acknowledgment.
    #[serde(default)]
    pub input_events_sent: usize,
}

/// Run the presentation sideband viewer CLI command.
pub fn run_viewer(
    sideband: PathBuf,
    token: String,
    dump_ppm: Option<PathBuf>,
    max_frames: u32,
) -> ExitCode {
    run_viewer_with_input(sideband, token, dump_ppm, max_frames, Vec::new())
}

/// Run the presentation sideband viewer CLI command and replay `input_events` after frame acks.
pub fn run_viewer_with_input(
    sideband: PathBuf,
    token: String,
    dump_ppm: Option<PathBuf>,
    max_frames: u32,
    input_events: Vec<ViewerInputEvent>,
) -> ExitCode {
    if token.is_empty() {
        eprintln!("axp-browser viewer: --token must not be empty");
        return ExitCode::from(2);
    }
    if max_frames == 0 {
        eprintln!("axp-browser viewer: --max-frames must be >= 1");
        return ExitCode::from(2);
    }
    if input_events.len() > MAX_VIEWER_INPUT_EVENTS {
        eprintln!(
            "axp-browser viewer: too many input events ({} > {MAX_VIEWER_INPUT_EVENTS})",
            input_events.len()
        );
        return ExitCode::from(2);
    }

    let runtime = match tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    {
        Ok(rt) => rt,
        Err(err) => {
            eprintln!("failed to build tokio runtime: {err}");
            return ExitCode::from(1);
        }
    };

    match runtime.block_on(run_viewer_async_with_input(
        &sideband,
        &token,
        dump_ppm.as_deref(),
        max_frames,
        &input_events,
    )) {
        Ok(summary) => match serde_json::to_string(&summary) {
            Ok(json) => {
                println!("{json}");
                ExitCode::SUCCESS
            }
            Err(err) => {
                eprintln!("axp-browser viewer failed to serialize summary: {err}");
                ExitCode::from(1)
            }
        },
        Err(err) => {
            eprintln!("axp-browser viewer failed: {err}");
            ExitCode::from(1)
        }
    }
}

/// Connect to a live `SidebandServer`, receive up to `max_frames` (capped at
/// [`MAX_VIEWER_FRAMES`]) sealed `memfd` RGBA8 frames, send `AckFrame`, and
/// optionally write the last frame as a binary `P6` PPM file.
pub async fn run_viewer_async(
    sideband: &Path,
    token: &str,
    dump_ppm: Option<&Path>,
    max_frames: u32,
) -> Result<ViewerSummary, String> {
    run_viewer_async_with_input(sideband, token, dump_ppm, max_frames, &[]).await
}

/// Connect to a live `SidebandServer`, receive and ack up to `max_frames` frames,
/// then send each event in `inputs` over the authenticated sideband channel.
pub async fn run_viewer_async_with_input(
    sideband: &Path,
    token: &str,
    dump_ppm: Option<&Path>,
    max_frames: u32,
    inputs: &[ViewerInputEvent],
) -> Result<ViewerSummary, String> {
    if token.is_empty() {
        return Err("--token must not be empty".to_owned());
    }
    if max_frames == 0 {
        return Err("--max-frames must be >= 1".to_owned());
    }
    if inputs.len() > MAX_VIEWER_INPUT_EVENTS {
        return Err(format!(
            "too many input events ({} > {MAX_VIEWER_INPUT_EVENTS})",
            inputs.len()
        ));
    }
    let target_frames = max_frames.min(MAX_VIEWER_FRAMES);
    receive_frames_platform(sideband, token, dump_ppm, target_frames, inputs).await
}

/// Parse a `"x,y"` click coordinate string into integer pixel coordinates.
pub fn parse_click_coords(raw: &str) -> Result<(u32, u32), String> {
    let (x_str, y_str) = raw
        .split_once(',')
        .ok_or_else(|| format!("invalid --click value `{raw}`; expected x,y"))?;
    if y_str.contains(',') {
        return Err(format!("invalid --click value `{raw}`; expected x,y"));
    }
    let x = x_str
        .trim()
        .parse::<u32>()
        .map_err(|_| format!("invalid --click x coordinate in `{raw}`"))?;
    let y = y_str
        .trim()
        .parse::<u32>()
        .map_err(|_| format!("invalid --click y coordinate in `{raw}`"))?;
    Ok((x, y))
}

/// Parse a JSON array or JSONL string of [`ViewerInputEvent`] values.
pub fn parse_viewer_input_str(raw: &str) -> Result<Vec<ViewerInputEvent>, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(Vec::new());
    }
    let events: Vec<ViewerInputEvent> = if trimmed.starts_with('[') {
        serde_json::from_str(trimmed)
            .map_err(|err| format!("invalid viewer input JSON array: {err}"))?
    } else {
        let mut parsed = Vec::new();
        for (idx, line) in trimmed.lines().enumerate() {
            let line = line.trim();
            if line.is_empty() {
                continue;
            }
            let event: ViewerInputEvent = serde_json::from_str(line).map_err(|err| {
                format!(
                    "invalid viewer input JSONL at line {}: {err}",
                    idx.saturating_add(1)
                )
            })?;
            parsed.push(event);
            if parsed.len() > MAX_VIEWER_INPUT_EVENTS {
                return Err(format!(
                    "too many viewer input events (max {MAX_VIEWER_INPUT_EVENTS})"
                ));
            }
        }
        parsed
    };
    if events.len() > MAX_VIEWER_INPUT_EVENTS {
        return Err(format!(
            "too many viewer input events ({} > {MAX_VIEWER_INPUT_EVENTS})",
            events.len()
        ));
    }
    Ok(events)
}

/// Read and parse a size-bounded JSON/JSONL file of [`ViewerInputEvent`] values.
pub fn parse_viewer_input_file(path: &Path) -> Result<Vec<ViewerInputEvent>, String> {
    use std::io::Read;

    let sym_meta = std::fs::symlink_metadata(path)
        .map_err(|err| format!("failed to stat viewer input file {}: {err}", path.display()))?;
    if !sym_meta.file_type().is_file() {
        return Err(format!(
            "viewer input path {} must be a regular file",
            path.display()
        ));
    }
    let file = std::fs::File::open(path)
        .map_err(|err| format!("failed to open viewer input file {}: {err}", path.display()))?;
    let meta = file.metadata().map_err(|err| {
        format!(
            "failed to stat opened viewer input file {}: {err}",
            path.display()
        )
    })?;
    if !meta.file_type().is_file() {
        return Err(format!(
            "viewer input path {} must be a regular file",
            path.display()
        ));
    }
    if meta.len() > MAX_VIEWER_INPUT_FILE_BYTES {
        return Err(format!(
            "viewer input file {} exceeds {MAX_VIEWER_INPUT_FILE_BYTES} bytes",
            path.display()
        ));
    }
    let mut bytes = Vec::new();
    file.take(MAX_VIEWER_INPUT_FILE_BYTES.saturating_add(1))
        .read_to_end(&mut bytes)
        .map_err(|err| format!("failed to read viewer input file {}: {err}", path.display()))?;
    if u64::try_from(bytes.len()).unwrap_or(u64::MAX) > MAX_VIEWER_INPUT_FILE_BYTES {
        return Err(format!(
            "viewer input file {} exceeds {MAX_VIEWER_INPUT_FILE_BYTES} bytes",
            path.display()
        ));
    }
    let content = String::from_utf8(bytes).map_err(|err| {
        format!(
            "viewer input file {} is not valid UTF-8: {err}",
            path.display()
        )
    })?;
    parse_viewer_input_str(&content)
}

/// Encode packed RGBA8 pixels into a binary `P6` PPM image buffer.
pub fn encode_rgba_to_ppm(width: u32, height: u32, rgba: &[u8]) -> Result<Vec<u8>, String> {
    if width == 0 || height == 0 {
        return Err(format!("invalid PPM dimensions: {width}x{height}"));
    }
    let pixels = usize::try_from(width)
        .ok()
        .and_then(|w| usize::try_from(height).ok().and_then(|h| w.checked_mul(h)))
        .ok_or_else(|| format!("PPM dimensions overflow: {width}x{height}"))?;
    let expected_rgba = pixels
        .checked_mul(4)
        .ok_or_else(|| "RGBA buffer length overflow".to_owned())?;
    if rgba.len() != expected_rgba {
        return Err(format!(
            "RGBA buffer length mismatch: expected {expected_rgba}, got {}",
            rgba.len()
        ));
    }
    let rgb_len = pixels
        .checked_mul(3)
        .ok_or_else(|| "RGB buffer length overflow".to_owned())?;

    let header = format!("P6\n{width} {height}\n255\n");
    let mut out = Vec::with_capacity(header.len().saturating_add(rgb_len));
    out.extend_from_slice(header.as_bytes());
    for pixel in rgba.as_chunks::<4>().0 {
        out.extend_from_slice(&pixel[..3]);
    }
    Ok(out)
}

#[cfg(target_os = "linux")]
async fn receive_frames_platform(
    sideband: &Path,
    token: &str,
    dump_ppm: Option<&Path>,
    target_frames: u32,
    inputs: &[ViewerInputEvent],
) -> Result<ViewerSummary, String> {
    use axp_browser_present::SidebandClient;
    use tokio::net::UnixStream;

    let stream = UnixStream::connect(sideband)
        .await
        .map_err(|err| format!("failed to connect sideband {}: {err}", sideband.display()))?;
    let mut client = SidebandClient::connect_authenticated(stream, token)
        .await
        .map_err(|err| format!("sideband authentication failed: {err}"))?;

    let mut last_frame = None;
    for _ in 0..target_frames {
        let (meta, fd) = client
            .recv_frame()
            .await
            .map_err(|err| format!("failed to receive sideband frame: {err}"))?;
        let rgba = read_memfd_bytes(fd, meta.byte_len)?;
        let ack = ViewerInputEvent::AckFrame {
            frame_id: meta.frame_id,
        };
        client
            .send_input(&ack)
            .await
            .map_err(|err| format!("failed to send AckFrame {}: {err}", meta.frame_id))?;
        last_frame = Some((meta, rgba));
    }

    for event in inputs {
        client
            .send_input(event)
            .await
            .map_err(|err| format!("failed to send viewer input event: {err}"))?;
    }

    let (meta, rgba) = last_frame.ok_or_else(|| "no frames received".to_owned())?;
    let dumped_to = if let Some(path) = dump_ppm {
        let ppm = encode_rgba_to_ppm(meta.width, meta.height, &rgba)?;
        std::fs::write(path, &ppm)
            .map_err(|err| format!("failed to write PPM {}: {err}", path.display()))?;
        Some(path.display().to_string())
    } else {
        None
    };

    Ok(ViewerSummary {
        width: meta.width,
        height: meta.height,
        frame_id: meta.frame_id,
        viewport_revision: meta.viewport_revision,
        byte_len: meta.byte_len,
        dumped_to,
        input_events_sent: inputs.len(),
    })
}

#[cfg(target_os = "linux")]
fn read_memfd_bytes(fd: std::os::fd::OwnedFd, expected_len: u64) -> Result<Vec<u8>, String> {
    let expected = usize::try_from(expected_len)
        .map_err(|_| format!("frame byte_len overflows usize: {expected_len}"))?;
    let mapped = axp_browser_present::SealedMemfdMap::from_fd(fd, expected)
        .map_err(|err| format!("failed to map sealed frame memfd: {err}"))?;
    let slice = mapped.as_slice();
    if slice.len() != expected {
        return Err(format!(
            "memfd byte length mismatch: expected {expected}, got {}",
            slice.len()
        ));
    }
    Ok(slice.to_vec())
}

#[cfg(not(target_os = "linux"))]
async fn receive_frames_platform(
    _sideband: &Path,
    _token: &str,
    _dump_ppm: Option<&Path>,
    _target_frames: u32,
    _inputs: &[ViewerInputEvent],
) -> Result<ViewerSummary, String> {
    Err("axp-browser viewer is only supported on Linux".to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encodes_valid_p6_ppm_from_rgba() {
        let rgba = [10, 20, 30, 255, 200, 150, 100, 128];
        let ppm = encode_rgba_to_ppm(2, 1, &rgba).expect("encode valid 2x1 rgba");
        let expected_header = b"P6\n2 1\n255\n";
        assert!(ppm.starts_with(expected_header));
        assert_eq!(&ppm[expected_header.len()..], &[10, 20, 30, 200, 150, 100]);
    }

    #[test]
    fn rejects_invalid_ppm_dimensions_or_length() {
        assert!(encode_rgba_to_ppm(0, 1, &[]).is_err());
        assert!(encode_rgba_to_ppm(1, 0, &[]).is_err());
        assert!(encode_rgba_to_ppm(2, 2, &[0u8; 8]).is_err());
    }

    #[test]
    fn parses_click_coordinates() {
        assert_eq!(parse_click_coords("10,20"), Ok((10, 20)));
        assert_eq!(parse_click_coords(" 0 , 640 "), Ok((0, 640)));
        assert!(parse_click_coords("10").is_err());
        assert!(parse_click_coords("10,20,30").is_err());
        assert!(parse_click_coords("abc,20").is_err());
        assert!(parse_click_coords("-1,20").is_err());
    }

    #[test]
    fn parses_viewer_input_json_and_jsonl() -> Result<(), String> {
        let evs = vec![
            ViewerInputEvent::KeyDown {
                key: "Enter".to_owned(),
            },
            ViewerInputEvent::TextInput {
                text: "hello".to_owned(),
            },
        ];
        let array_json = serde_json::to_string(&evs).map_err(|e| e.to_string())?;
        assert_eq!(parse_viewer_input_str(&array_json)?, evs);

        let line1 = serde_json::to_string(&evs[0]).map_err(|e| e.to_string())?;
        let line2 = serde_json::to_string(&evs[1]).map_err(|e| e.to_string())?;
        let jsonl = format!("{line1}\n\n{line2}\n");
        assert_eq!(parse_viewer_input_str(&jsonl)?, evs);

        assert!(parse_viewer_input_str("{bad json").is_err());
        let too_many = vec![
            ViewerInputEvent::KeyDown {
                key: "a".to_owned(),
            };
            MAX_VIEWER_INPUT_EVENTS + 1
        ];
        let too_many_json = serde_json::to_string(&too_many).map_err(|e| e.to_string())?;
        assert!(parse_viewer_input_str(&too_many_json).is_err());
        Ok(())
    }
}
