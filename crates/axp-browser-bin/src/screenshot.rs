//! Headless screenshot capture command (`axp-browser screenshot`).

use std::path::{Path, PathBuf};
use std::process::ExitCode;

use axp_browser_present::validate_canvas_budget;
use axp_browser_proto::BROWSER_CAPTURE;
use axp_browser_ui::SidebarMode;
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::cli::{ScreenshotSidebar, ScreenshotTarget, ScreenshotTheme};
use crate::host_cli::EphemeralHost;

const SCREENSHOT_BUILD_ID: &str = concat!("axp-browser-", env!("CARGO_PKG_VERSION"));
const MIN_SCREENSHOT_SCALE: f32 = 0.5;
const MAX_SCREENSHOT_SCALE: f32 = 4.0;

/// Supported screenshot output formats derived from the output file extension.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScreenshotFormat {
    /// PNG encoded via [`axp_browser_present::encode_rgba_png`].
    Png,
    /// Binary `P6` PPM encoded via [`crate::viewer::encode_rgba_to_ppm`].
    Ppm,
}

/// Configuration options for headless `axp-browser screenshot` capture.
#[derive(Debug, Clone, PartialEq)]
pub struct ScreenshotOptions {
    /// Surface to capture (`viewport`, `chrome`, or `window`).
    pub target: ScreenshotTarget,
    /// Theme preference (`light` or `dark`).
    pub theme: ScreenshotTheme,
    /// HiDPI scale factor (`0.5..=4.0`).
    pub scale: f32,
    /// Sidebar layout mode (`vertical`, `top`, or `collapsed`).
    pub sidebar: ScreenshotSidebar,
    /// Open the developer tools panel before capturing.
    pub devtools: bool,
    /// Capture width in logical pixels (scaled by `scale`).
    pub width: u32,
    /// Capture height in logical pixels (scaled by `scale`).
    pub height: u32,
    /// Allow fetches to loopback `http://` targets for local fixtures or tests.
    pub allow_loopback: bool,
    /// Permit degraded sandbox mode for site processes if Landlock is unsupported.
    pub allow_degraded_sandbox: bool,
    /// Optional outbound HTTP proxy URL.
    pub proxy: Option<String>,
    /// Emit standard browser `User-Agent`, `Accept`, `Accept-Language`, and `sec-ch-ua*` headers.
    pub browser_headers: bool,
}

impl Default for ScreenshotOptions {
    fn default() -> Self {
        Self {
            target: ScreenshotTarget::Viewport,
            theme: ScreenshotTheme::Light,
            scale: 1.0,
            sidebar: ScreenshotSidebar::Vertical,
            devtools: false,
            width: 1280,
            height: 720,
            allow_loopback: false,
            allow_degraded_sandbox: false,
            proxy: None,
            browser_headers: false,
        }
    }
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

/// Run the headless `axp-browser screenshot` CLI command with default theme/scale/sidebar options.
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
    run_screenshot_with_options(
        url,
        full_page,
        selector,
        output,
        ScreenshotOptions {
            target,
            width,
            height,
            allow_loopback,
            allow_degraded_sandbox,
            proxy,
            browser_headers,
            ..ScreenshotOptions::default()
        },
    )
}

/// Run the headless `axp-browser screenshot` CLI command with full [`ScreenshotOptions`].
pub fn run_screenshot_with_options(
    url: String,
    full_page: bool,
    selector: Option<String>,
    output: PathBuf,
    options: ScreenshotOptions,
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
    if let Err(err) = scaled_physical_dimensions(options.width, options.height, options.scale) {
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

    match runtime.block_on(screenshot_async_configured(&url, &output, format, &options)) {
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
    let options = ScreenshotOptions {
        target,
        width,
        height,
        allow_loopback,
        allow_degraded_sandbox,
        proxy: proxy.map(str::to_owned),
        browser_headers,
        ..ScreenshotOptions::default()
    };
    screenshot_async_configured(url, output, format, &options).await
}

/// Open `url` with full [`ScreenshotOptions`] (theme, scale, sidebar, devtools), capture RGBA8
/// pixels through authoritative `browser.capture`, and write PNG or PPM.
pub async fn screenshot_async_configured(
    url: &str,
    output: &Path,
    format: ScreenshotFormat,
    options: &ScreenshotOptions,
) -> Result<ScreenshotSummary, String> {
    let (phys_w, phys_h) =
        scaled_physical_dimensions(options.width, options.height, options.scale)?;

    let target_name = match options.target {
        ScreenshotTarget::Viewport => "viewport",
        ScreenshotTarget::Chrome => "chrome",
        ScreenshotTarget::Window => "window",
    };
    let format_label = match format {
        ScreenshotFormat::Png => "png",
        ScreenshotFormat::Ppm => "ppm",
    };
    let sidebar_mode = match options.sidebar {
        ScreenshotSidebar::Vertical => SidebarMode::VerticalExpanded,
        ScreenshotSidebar::Top => SidebarMode::TopTabStrip,
        ScreenshotSidebar::Collapsed => SidebarMode::AutoHide,
    };
    let theme_dark = options.theme == ScreenshotTheme::Dark;

    let host = EphemeralHost::spawn_for_screenshot(
        SCREENSHOT_BUILD_ID,
        options.allow_loopback,
        options.allow_degraded_sandbox,
        options.proxy.as_deref(),
        options.browser_headers,
    )
    .await?;
    host.configure_ui_presentation(theme_dark, sidebar_mode, options.devtools);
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
                    "width": phys_w,
                    "height": phys_h,
                    "scale": f64::from(options.scale),
                    "max_side": phys_w.max(phys_h),
                }),
            )
            .await;
        host.close_tab(tab_id).await;
        let resp = resp_res?;
        let encoded = host.read_artifact_bytes(&resp)?;
        let cap_w = u32::try_from(resp["width"].as_u64().unwrap_or(u64::from(phys_w)))
            .map_err(|_| "captured width exceeds u32".to_owned())?;
        let cap_h = u32::try_from(resp["height"].as_u64().unwrap_or(u64::from(phys_h)))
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

#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
fn scaled_physical_dimensions(width: u32, height: u32, scale: f32) -> Result<(u32, u32), String> {
    if !scale.is_finite() || !(MIN_SCREENSHOT_SCALE..=MAX_SCREENSHOT_SCALE).contains(&scale) {
        return Err(format!(
            "--scale must be within {MIN_SCREENSHOT_SCALE}..={MAX_SCREENSHOT_SCALE}, got {scale}"
        ));
    }
    if width == 0 || height == 0 {
        return Err("width and height must be >= 1".to_owned());
    }
    let raw_w = f64::from(width) * f64::from(scale);
    let raw_h = f64::from(height) * f64::from(scale);
    if !raw_w.is_finite()
        || !raw_h.is_finite()
        || raw_w > f64::from(u32::MAX)
        || raw_h > f64::from(u32::MAX)
    {
        return Err("scaled screenshot dimensions overflow u32".to_owned());
    }
    let phys_w = (raw_w.round() as u32).max(1);
    let phys_h = (raw_h.round() as u32).max(1);
    validate_canvas_budget(phys_w, phys_h).map_err(|err| err.to_string())?;
    Ok((phys_w, phys_h))
}
