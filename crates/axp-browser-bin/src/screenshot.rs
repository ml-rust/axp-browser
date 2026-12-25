//! Headless screenshot capture command (`axp-browser screenshot`).

use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axp_browser_compositor::{CompositorFrameInput, WebPaneSurface, composite_frame};
use axp_browser_engine_core::CoreRenderer;
use axp_browser_host::{EngineAdapter, SocketPairAdapter};
use axp_browser_ipc::FramedTransport;
use axp_browser_net::CookieJar;
use axp_browser_present::{
    DamageRect, SensitiveReason, SensitiveRect, encode_rgba_png, mask_rgba_for_agent,
    validate_canvas_budget,
};
use axp_browser_ui::{
    LayoutInput, TabLayoutItem, build_chrome_control_tree, compute_chrome_layout,
};
use serde::{Deserialize, Serialize};

use crate::cli::ScreenshotTarget;
use crate::viewer::encode_rgba_to_ppm;

const SCREENSHOT_BUILD_ID: &str = concat!("axp-browser-", env!("CARGO_PKG_VERSION"));
const RENDERER_SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(2);
const SCREENSHOT_TAB_ID: u64 = 1;
const MAX_CLI_SCREENSHOT_BYTES: usize = 64 * 1024 * 1024;

/// Supported screenshot output formats derived from the output file extension.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScreenshotFormat {
    /// PNG encoded via [`axp_browser_present::encode_rgba_png`].
    Png,
    /// Binary `P6` PPM encoded via [`encode_rgba_to_ppm`].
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

    let (cap_w, cap_h, rgba) = match target {
        ScreenshotTarget::Viewport => {
            capture_viewport_rgba(
                url,
                width,
                height,
                allow_loopback,
                allow_degraded_sandbox,
                proxy,
                browser_headers,
            )
            .await?
        }
        ScreenshotTarget::Chrome => composite_and_mask_chrome(url, width, height, &[])?,
        ScreenshotTarget::Window => {
            let (pw, ph, pane_rgba) = capture_viewport_rgba(
                url,
                width,
                height,
                allow_loopback,
                allow_degraded_sandbox,
                proxy,
                browser_headers,
            )
            .await?;
            let pane = WebPaneSurface {
                tab_id: SCREENSHOT_TAB_ID,
                width: pw,
                height: ph,
                rgba: pane_rgba,
            };
            composite_and_mask_chrome(url, width, height, &[pane])?
        }
    };

    let (encoded, format_label) = match format {
        ScreenshotFormat::Png => {
            let png_bytes = encode_rgba_png(cap_w, cap_h, &rgba, MAX_CLI_SCREENSHOT_BYTES)
                .map_err(|err| format!("failed to encode PNG: {err}"))?;
            (png_bytes, "png")
        }
        ScreenshotFormat::Ppm => {
            let ppm_bytes = encode_rgba_to_ppm(cap_w, cap_h, &rgba)?;
            (ppm_bytes, "ppm")
        }
    };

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

async fn capture_viewport_rgba(
    url: &str,
    width: u32,
    height: u32,
    allow_loopback: bool,
    allow_degraded_sandbox: bool,
    proxy: Option<&str>,
    browser_headers: bool,
) -> Result<(u32, u32, Vec<u8>), String> {
    let (host_tx, renderer_tx) = FramedTransport::pair().map_err(|err| err.to_string())?;
    let mut renderer = CoreRenderer::new();
    let mut renderer_task = tokio::spawn(async move {
        let _ = renderer.serve_loop(renderer_tx, SCREENSHOT_BUILD_ID).await;
    });

    let cookie_jar = Arc::new(Mutex::new(CookieJar::new()));
    let adapter_res = SocketPairAdapter::connect_with_cookie_jar_and_options(
        host_tx,
        SCREENSHOT_BUILD_ID,
        allow_loopback,
        Arc::clone(&cookie_jar),
        proxy,
        browser_headers,
    )
    .await;
    let adapter = match adapter_res {
        Ok(adapter) => {
            #[cfg(unix)]
            let adapter = {
                let bridge = crate::oopif_setup::default_oopif_bridge(
                    "default",
                    cookie_jar,
                    None,
                    allow_loopback,
                    allow_degraded_sandbox,
                    proxy.map(str::to_owned),
                    browser_headers,
                );
                adapter.with_oopif_bridge(bridge)
            };
            adapter
        }
        Err(err) => {
            shutdown_renderer(&mut renderer_task).await;
            return Err(err.to_string());
        }
    };

    let capture_res = async {
        let nav = adapter
            .open_url(SCREENSHOT_TAB_ID, url)
            .await
            .map_err(|err| err.to_string())?;
        let mut capture = adapter
            .capture(nav.frame_id, width, height)
            .await
            .map_err(|err| err.to_string())?;
        let _ = adapter.close(SCREENSHOT_TAB_ID).await;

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
        Ok::<_, String>((capture.width, capture.height, capture.rgba))
    }
    .await;

    shutdown_renderer(&mut renderer_task).await;
    capture_res
}

fn composite_and_mask_chrome(
    url: &str,
    width: u32,
    height: u32,
    web_panes: &[WebPaneSurface],
) -> Result<(u32, u32, Vec<u8>), String> {
    let layout_input = LayoutInput {
        window_id: 1,
        tabs: vec![TabLayoutItem {
            tab_id: SCREENSHOT_TAB_ID,
            title: url.to_owned(),
            url: url.to_owned(),
            active: true,
            agent_active: false,
        }],
        omnibox_text: url.to_owned(),
        ..LayoutInput::default()
    };
    let layout = compute_chrome_layout(&layout_input, width, height);
    let controls = build_chrome_control_tree(&layout, &layout_input);

    let mut composited = composite_frame(&CompositorFrameInput {
        width,
        height,
        layout_input: &layout_input,
        web_panes,
        overlays: &[],
        frame_rev: 1,
    })
    .map_err(|err| err.to_string())?;

    let sensitive_rects = axp_browser_host::ui_sensitive_rects_to_present(&controls, 1.0);
    mask_rgba_for_agent(
        composited.width,
        composited.height,
        &mut composited.rgba,
        &sensitive_rects,
    )
    .map_err(|err| err.to_string())?;
    Ok((composited.width, composited.height, composited.rgba))
}

async fn shutdown_renderer(task: &mut tokio::task::JoinHandle<()>) {
    if tokio::time::timeout(RENDERER_SHUTDOWN_TIMEOUT, &mut *task)
        .await
        .is_err()
    {
        task.abort();
        let _ = task.await;
    }
}
