//! Headless screenshot capture command (`axp-browser screenshot`).

use std::path::{Path, PathBuf};
use std::process::ExitCode;

use axp_browser_present::validate_canvas_budget;
use axp_browser_proto::BROWSER_CAPTURE;
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::cli::ScreenshotTarget;
use crate::host_cli::EphemeralHost;

const SCREENSHOT_BUILD_ID: &str = concat!("axp-browser-", env!("CARGO_PKG_VERSION"));

/// Supported screenshot output formats derived from the output file extension.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScreenshotFormat {
    /// PNG encoded via [`axp_browser_present::encode_rgba_png`].
    Png,
    /// Binary `P6` PPM encoded via [`crate::viewer::encode_rgba_to_ppm`].
    Ppm,
}

/// Compact JSON summary emitted by `axp-browser screenshot`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScreenshotSummary {
    /// Captured image width in pixels.
    pub width: u32,
    /// Captured image height in pixels.
    pub height: u32,
    /// Format written (`"png"` or `"ppm"`).
    pub format: String,
    /// Output file byte length.
    pub bytes: usize,
    /// Output path written.
    pub output: String,
}

/// Run the headless `axp-browser screenshot` CLI command.
#[allow(clippy::too_many_arguments)]
pub fn run_screenshot(
    url: String,
    target: ScreenshotTarget,
    full_page: bool,
    selector: Option<String>,
    width: u32,
    height: u32,
    output: PathBuf,
    allow_loopback: bool,
    allow_degraded_sandbox: bool,
    proxy: Option<String>,
    browser_headers: bool,
) -> ExitCode {
    if url.trim().is_empty() {
        eprintln!("axp-browser screenshot: URL must not be empty");
        return ExitCode::from(2);
    }
    if full_page {
        eprintln!(
            "axp-browser screenshot: --full-page capture is not yet supported by the renderer capture interface"
        );
        return ExitCode::from(2);
    }
    if selector.is_some() {
        eprintln!(
            "axp-browser screenshot: --selector cropping is not yet supported by the renderer capture interface"
        );
        return ExitCode::from(2);
    }
    if let Err(err) = validate_canvas_budget(width, height) {
        eprintln!("axp-browser screenshot: {err}");
        return ExitCode::from(2);
    }
    let format = match detect_screenshot_format(&output) {
        Ok(fmt) => fmt,
        Err(err) => {
            eprintln!("axp-browser screenshot: {err}");
            return ExitCode::from(2);
        }
    };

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

    match runtime.block_on(screenshot_async_with_options(
        &url,
        target,
        width,
        height,
        &output,
        format,
        allow_loopback,
        allow_degraded_sandbox,
        proxy.as_deref(),
        browser_headers,
    )) {
        Ok(summary) => match serde_json::to_string(&summary) {
            Ok(json) => {
                println!("{json}");
                ExitCode::SUCCESS
            }
            Err(err) => {
                eprintln!("axp-browser screenshot failed to serialize summary: {err}");
                ExitCode::from(1)
            }
        },
        Err(err) => {
            eprintln!("axp-browser screenshot failed: {err}");
            ExitCode::from(1)
        }
    }
}

/// Detect screenshot output format from the file extension (`.png` or `.ppm`).
pub fn detect_screenshot_format(output: &Path) -> Result<ScreenshotFormat, String> {
    let ext = output
        .extension()
        .and_then(|e| e.to_str())
        .map(str::to_ascii_lowercase);
    match ext.as_deref() {
        Some("png") => Ok(ScreenshotFormat::Png),
        Some("ppm") => Ok(ScreenshotFormat::Ppm),
        Some(other) => Err(format!(
            "unsupported screenshot extension '.{other}' (expected .png or .ppm)"
        )),
        None => Err("screenshot output path must end in .png or .ppm".to_owned()),
    }
}

/// Open `url`, capture RGBA8 pixels, run mandatory pre-encode redaction, and write PNG or PPM.
pub async fn screenshot_async(
    url: &str,
    width: u32,
    height: u32,
    output: &Path,
    format: ScreenshotFormat,
    allow_loopback: bool,
) -> Result<ScreenshotSummary, String> {
    screenshot_async_with_options(
        url,
        ScreenshotTarget::Viewport,
        width,
        height,
        output,
        format,
        allow_loopback,
        false,
        None,
        false,
    )
    .await
}

/// Open `url` with explicit target, proxy, and browser-header options, capture RGBA8 pixels,
/// run mandatory pre-encode redaction, and write PNG or PPM.
#[allow(clippy::too_many_arguments)]
pub async fn screenshot_async_with_options(
    url: &str,
    target: ScreenshotTarget,
    width: u32,
    height: u32,
    output: &Path,
    format: ScreenshotFormat,
    allow_loopback: bool,
    allow_degraded_sandbox: bool,
    proxy: Option<&str>,
    browser_headers: bool,
) -> Result<ScreenshotSummary, String> {
    validate_canvas_budget(width, height).map_err(|err| err.to_string())?;

    let target_name = match target {
        ScreenshotTarget::Viewport => "viewport",
        ScreenshotTarget::Chrome => "chrome",
        ScreenshotTarget::Window => "window",
    };
    let format_label = match format {
        ScreenshotFormat::Png => "png",
        ScreenshotFormat::Ppm => "ppm",
    };
    let host = EphemeralHost::spawn_for_screenshot(
        SCREENSHOT_BUILD_ID,
        allow_loopback,
        allow_degraded_sandbox,
        proxy,
        browser_headers,
    )
    .await?;
    let capture_res = async {
        let tab_id = host.open_tab(url).await?;
        let resp_res = host
            .call(
                BROWSER_CAPTURE,
                &json!({
                    "tab_id": tab_id,
                    "mode": "screenshot",
                    "target": target_name,
                    "output_format": format_label,
                    "width": width,
                    "height": height,
                    "max_side": width.max(height),
                }),
            )
            .await;
        host.close_tab(tab_id).await;
        let resp = resp_res?;
        let encoded = host.read_artifact_bytes(&resp)?;
        let cap_w = u32::try_from(resp["width"].as_u64().unwrap_or(u64::from(width)))
            .map_err(|_| "captured width exceeds u32".to_owned())?;
        let cap_h = u32::try_from(resp["height"].as_u64().unwrap_or(u64::from(height)))
            .map_err(|_| "captured height exceeds u32".to_owned())?;
        Ok::<_, String>((cap_w, cap_h, encoded))
    }
    .await;
    host.shutdown().await;
    let (cap_w, cap_h, encoded) = capture_res?;

    std::fs::write(output, &encoded)
        .map_err(|err| format!("failed to write screenshot {}: {err}", output.display()))?;

    Ok(ScreenshotSummary {
        width: cap_w,
        height: cap_h,
        format: format_label.to_owned(),
        bytes: encoded.len(),
        output: output.display().to_string(),
    })
}
