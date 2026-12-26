//! Chrome and full-window surface capture helper for `browser.capture`.

use axp_browser_compositor::{CompositorFrameInput, WebPaneSurface, composite_frame};
use axp_browser_present::{
    CaptureBarrier, DEFAULT_VIEWPORT_HEIGHT, DEFAULT_VIEWPORT_WIDTH, mask_rgba_for_agent,
    validate_canvas_budget,
};
use axp_browser_ui::{build_chrome_control_tree, compute_chrome_layout};
use axp_core::Error as AxpError;

use crate::adapter::EngineAdapter;
use crate::server::options::ChromeFrameRenderRequest;
use crate::server::provider::capture::capture_masked_tab_rgba;
use crate::server::provider::schemas::map_host_err;
use crate::server::state::{BrowserServerState, TabRecord};
use crate::server::ui_state::ui_sensitive_rects_to_present;

fn exec_failed(err: impl std::fmt::Display) -> AxpError {
    AxpError::ExecutionFailed {
        reason: err.to_string(),
    }
}

/// Capture either the chrome-only surface (`include_web_pane = false`) or the full
/// composited browser window (`include_web_pane = true`).
#[allow(clippy::too_many_arguments)]
pub(crate) async fn capture_chrome_or_window_surface<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    tab: &TabRecord,
    include_web_pane: bool,
    max_width: u32,
    max_height: u32,
    explicit_size: Option<(u32, u32)>,
    barrier: &mut CaptureBarrier,
) -> Result<(u32, u32, Vec<u8>, usize), AxpError> {
    let live_tabs = state.list_snapshots();
    let active_tab_id = state.active_tab_id(tab.window_id).or(Some(tab.tab_id));
    let (mut layout_input, ui_viewport) = state
        .with_ui_state(|ui| {
            (
                ui.layout_input_with_tabs(&live_tabs, active_tab_id),
                ui.viewport(),
            )
        })
        .map_err(map_host_err)?;

    for tab_item in &mut layout_input.tabs {
        if let Some((snap, _)) = state.get_devtools_snapshot(tab_item.tab_id) {
            let title = snap.title.trim();
            if !title.is_empty() {
                tab_item.title = title.to_owned();
            }
        }
        if !state.show_agent_takeover_banner() {
            tab_item.agent_active = false;
        }
    }

    let (win_w, win_h) = explicit_size.unwrap_or(ui_viewport);
    let expected_bytes = validate_canvas_budget(win_w, win_h).map_err(exec_failed)?;
    let layout = compute_chrome_layout(&layout_input, win_w, win_h);
    let controls = build_chrome_control_tree(&layout, &layout_input);

    let (active_pane, mut redacted) = if include_web_pane {
        let (pane_w, pane_h) = if layout.content.is_non_empty() {
            (layout.content.width, layout.content.height)
        } else {
            (max_width, max_height)
        };
        let (cap_w, cap_h) = aspect_preserving_capture_dims(pane_w, pane_h);
        let (pw, ph, rgba, pane_redacted) =
            capture_masked_tab_rgba(state, tab, cap_w, cap_h).await?;
        let padded = pad_web_pane_to_rect(pw, ph, &rgba, pane_w, pane_h);
        (Some((pane_w, pane_h, padded)), pane_redacted)
    } else {
        (None, 0)
    };
    barrier.frame_ready(tab.viewport_rev).map_err(exec_failed)?;

    let mut rgba = render_chrome_pixels(
        state,
        tab,
        win_w,
        win_h,
        expected_bytes,
        &layout_input,
        active_pane,
    )?;

    // Security invariant: always pass the FULL composited frame through
    // mask_rgba_for_agent BEFORE any crop, downscale, digest, or PNG encode
    // whenever chrome sensitive-rect redaction is enabled (all agent sessions).
    if state.redact_chrome_sensitive_rects() {
        let chrome_sensitive_rects = ui_sensitive_rects_to_present(&controls, 1.0);
        redacted += mask_rgba_for_agent(win_w, win_h, &mut rgba, &chrome_sensitive_rects)
            .map_err(exec_failed)?;
    }
    Ok((win_w, win_h, rgba, redacted))
}

fn render_chrome_pixels<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    tab: &TabRecord,
    win_w: u32,
    win_h: u32,
    expected_bytes: u64,
    layout_input: &axp_browser_ui::LayoutInput,
    active_pane: Option<(u32, u32, Vec<u8>)>,
) -> Result<Vec<u8>, AxpError> {
    if let Some(renderer) = state.chrome_frame_renderer() {
        let web_pane_ref = active_pane
            .as_ref()
            .map(|(pw, ph, buf)| (*pw, *ph, buf.as_slice()));
        let rendered = renderer
            .render_chrome_frame(&ChromeFrameRenderRequest {
                width: win_w,
                height: win_h,
                layout_input,
                web_pane: web_pane_ref,
            })
            .map_err(map_host_err)?;
        if rendered.len() as u64 != expected_bytes {
            return Err(AxpError::ExecutionFailed {
                reason: format!(
                    "chrome renderer buffer size mismatch: expected {expected_bytes} bytes, got {}",
                    rendered.len()
                ),
            });
        }
        return Ok(rendered);
    }

    let web_panes = active_pane
        .map(|(pw, ph, buf)| {
            vec![WebPaneSurface {
                tab_id: tab.tab_id,
                width: pw,
                height: ph,
                rgba: buf,
            }]
        })
        .unwrap_or_default();
    Ok(composite_frame(&CompositorFrameInput {
        width: win_w,
        height: win_h,
        layout_input,
        web_panes: &web_panes,
        overlays: &[],
        frame_rev: tab.viewport_rev,
    })
    .map_err(exec_failed)?
    .rgba)
}

/// Compute aspect-ratio-preserving capture dimensions that fit inside `(pane_w, pane_h)`
/// matching the renderer's canonical `DEFAULT_VIEWPORT_WIDTH x DEFAULT_VIEWPORT_HEIGHT`
/// layout viewport so `sx == sy` with zero horizontal/vertical stretching.
fn aspect_preserving_capture_dims(pane_w: u32, pane_h: u32) -> (u32, u32) {
    let pw = pane_w.max(1);
    let ph = pane_h.max(1);
    let vw = f64::from(DEFAULT_VIEWPORT_WIDTH);
    let vh = f64::from(DEFAULT_VIEWPORT_HEIGHT);
    let scale = (f64::from(pw) / vw).min(f64::from(ph) / vh);
    let cap_w = ((vw * scale).round() as u32).clamp(1, pw);
    let cap_h = ((vh * scale).round() as u32).clamp(1, ph);
    (cap_w, cap_h)
}

/// Pad a `(src_w, src_h)` captured web pane into `(dst_w, dst_h)` by extending the
/// page's bottom-edge canvas background color (top-aligned, horizontally centered).
fn pad_web_pane_to_rect(src_w: u32, src_h: u32, src: &[u8], dst_w: u32, dst_h: u32) -> Vec<u8> {
    if src_w == dst_w && src_h == dst_h {
        return src.to_vec();
    }
    let bg = sample_bottom_edge_bg(src_w, src_h, src);
    let pixel_count = (dst_w as usize).saturating_mul(dst_h as usize);
    let mut dst = Vec::with_capacity(pixel_count.saturating_mul(4));
    for _ in 0..pixel_count {
        dst.extend_from_slice(&bg);
    }
    let copy_w = src_w.min(dst_w) as usize;
    let copy_h = src_h.min(dst_h) as usize;
    let x_off = ((dst_w.saturating_sub(src_w)) / 2) as usize;
    let src_stride = (src_w as usize).saturating_mul(4);
    let dst_stride = (dst_w as usize).saturating_mul(4);
    let row_bytes = copy_w.saturating_mul(4);
    for row in 0..copy_h {
        let s0 = row.saturating_mul(src_stride);
        let d0 = row
            .saturating_mul(dst_stride)
            .saturating_add(x_off.saturating_mul(4));
        if let (Some(s_row), Some(d_row)) = (
            src.get(s0..s0.saturating_add(row_bytes)),
            dst.get_mut(d0..d0.saturating_add(row_bytes)),
        ) {
            d_row.copy_from_slice(s_row);
        }
    }
    dst
}

fn sample_bottom_edge_bg(src_w: u32, src_h: u32, src: &[u8]) -> [u8; 4] {
    if src_w == 0 || src_h == 0 {
        return [0xFF, 0xFF, 0xFF, 0xFF];
    }
    let last_row = (src_h - 1) as usize;
    let stride = (src_w as usize).saturating_mul(4);
    let mut samples: [[u8; 4]; 5] = [[0xFF, 0xFF, 0xFF, 0xFF]; 5];
    let xs = [0, src_w / 4, src_w / 2, (src_w * 3) / 4, src_w - 1];
    for (slot, x) in samples.iter_mut().zip(xs) {
        let off = last_row
            .saturating_mul(stride)
            .saturating_add((x as usize).saturating_mul(4));
        if let Some(px) = src.get(off..off + 4) {
            *slot = [px[0], px[1], px[2], 0xFF];
        }
    }
    samples
        .iter()
        .copied()
        .max_by_key(|cand| samples.iter().filter(|s| *s == cand).count())
        .unwrap_or(samples[0])
}
