//! Presentation sideband viewer command (`axp-browser viewer`).

use std::path::{Path, PathBuf};
use std::process::ExitCode;

use serde::{Deserialize, Serialize};

/// Maximum number of frames a single `axp-browser viewer` invocation will receive.
pub const MAX_VIEWER_FRAMES: u32 = 100;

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
}

/// Run the presentation sideband viewer CLI command.
pub fn run_viewer(
    sideband: PathBuf,
    token: String,
    dump_ppm: Option<PathBuf>,
    max_frames: u32,
) -> ExitCode {
    if token.is_empty() {
        eprintln!("axp-browser viewer: --token must not be empty");
        return ExitCode::from(2);
    }
    if max_frames == 0 {
        eprintln!("axp-browser viewer: --max-frames must be >= 1");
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

    match runtime.block_on(run_viewer_async(
        &sideband,
        &token,
        dump_ppm.as_deref(),
        max_frames,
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
    if token.is_empty() {
        return Err("--token must not be empty".to_owned());
    }
    if max_frames == 0 {
        return Err("--max-frames must be >= 1".to_owned());
    }
    let target_frames = max_frames.min(MAX_VIEWER_FRAMES);
    receive_frames_platform(sideband, token, dump_ppm, target_frames).await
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
) -> Result<ViewerSummary, String> {
    use axp_browser_present::{SidebandClient, ViewerInputEvent};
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
    })
}

#[cfg(target_os = "linux")]
fn read_memfd_bytes(fd: std::os::fd::OwnedFd, expected_len: u64) -> Result<Vec<u8>, String> {
    use std::io::{Read as _, Seek as _, SeekFrom};

    let expected = usize::try_from(expected_len)
        .map_err(|_| format!("frame byte_len overflows usize: {expected_len}"))?;
    let mut file = std::fs::File::from(fd);
    file.seek(SeekFrom::Start(0))
        .map_err(|err| format!("failed to rewind frame memfd: {err}"))?;
    let mut rgba = Vec::with_capacity(expected);
    file.read_to_end(&mut rgba)
        .map_err(|err| format!("failed to read frame memfd: {err}"))?;
    if rgba.len() != expected {
        return Err(format!(
            "memfd byte length mismatch: expected {expected}, got {}",
            rgba.len()
        ));
    }
    Ok(rgba)
}

#[cfg(not(target_os = "linux"))]
async fn receive_frames_platform(
    _sideband: &Path,
    _token: &str,
    _dump_ppm: Option<&Path>,
    _target_frames: u32,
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
}
