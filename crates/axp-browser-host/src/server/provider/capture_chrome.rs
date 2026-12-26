//! Chrome and full-window surface capture helper for `browser.capture`.

use axp_browser_compositor::{CompositorFrameInput, WebPaneSurface, composite_frame};
use axp_browser_present::{
    CaptureBarrier, DEFAULT_VIEWPORT_HEIGHT, DEFAULT_VIEWPORT_WIDTH, DamageRect, MAX_CANVAS_DIM,
    mask_rgba_for_agent, validate_canvas_budget,
};
use axp_browser_ui::{build_chrome_control_tree, compute_chrome_layout};
use axp_core::Error as AxpError;

use crate::adapter::EngineAdapter;
use crate::server::options::ChromeFrameRenderRequest;
use crate::server::provider::capture::{CapturedSurface, capture_masked_tab_rgba};
use crate::server::provider::schemas::map_host_err;
use crate::server::state::{BrowserServerState, TabRecord};
use crate::server::ui_state::{strip_url_credentials, ui_sensitive_rects_to_present};

const LIGHT_CANVAS_BG: [u8; 4] = [0xFF, 0xFF, 0xFF, 0xFF];
const DARK_CANVAS_BG: [u8; 4] = [0x0F, 0x16, 0x1D, 0xFF];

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
    scale: f32,
    max_width: u32,
    max_height: u32,
    explicit_size: Option<(u32, u32)>,
    barrier: &mut CaptureBarrier,
) -> Result<CapturedSurface, AxpError> {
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
                tab_item.title = strip_url_credentials(title);
            }
        }
        if !state.show_agent_takeover_banner() {
            tab_item.agent_active = false;
        }
    }

    let has_shell_renderer = state.chrome_frame_renderer().is_some();
    let (win_w, win_h, logical_w, logical_h, chrome_scale) =
        resolve_capture_dimensions(ui_viewport, explicit_size, scale, has_shell_renderer);
    let expected_bytes = validate_canvas_budget(win_w, win_h).map_err(exec_failed)?;
    let layout = compute_chrome_layout(&layout_input, logical_w, logical_h);
    let controls = build_chrome_control_tree(&layout, &layout_input);

    let (content_x, content_y, pane_w, pane_h) = if layout.content.is_non_empty() {
        scale_content_rect(layout.content, chrome_scale, win_w, win_h)
    } else {
        (
            0,
            0,
            max_width.min(win_w).max(1),
            max_height.min(win_h).max(1),
        )
    };

    let active_tab_is_internal_browsr = layout_input
        .tabs
        .iter()
        .find(|t| t.active)
        .or_else(|| layout_input.tabs.first())
        .is_some_and(|t| is_internal_browsr_url(&t.url));
    let skip_web_pane_capture = has_shell_renderer && active_tab_is_internal_browsr;
    let canvas_bg = if layout_input.theme_dark {
        DARK_CANVAS_BG
    } else {
        LIGHT_CANVAS_BG
    };

    let (active_pane, mut redacted, web_pane_rect) = if include_web_pane && !skip_web_pane_capture {
        let (cap_w, cap_h) = fit_capture_dims_to_pane(pane_w, pane_h);
        let (pw, ph, rgba, pane_redacted) =
            capture_masked_tab_rgba(state, tab, cap_w, cap_h).await?;
        let x_off = pane_w.saturating_sub(pw) / 2;
        let padded = pad_web_pane_to_rect(pw, ph, rgba, pane_w, pane_h, canvas_bg);
        let placement = DamageRect {
            x: content_x.saturating_add(x_off),
            y: content_y,
            width: pw.min(pane_w),
            height: ph.min(pane_h),
        };
        (Some((pane_w, pane_h, padded)), pane_redacted, placement)
    } else {
        let placement = DamageRect {
            x: content_x,
            y: content_y,
            width: pane_w,
            height: pane_h,
        };
        (None, 0, placement)
    };
    barrier.frame_ready(tab.viewport_rev).map_err(exec_failed)?;

    let mut rgba = render_chrome_pixels(
        state,
        tab,
        win_w,
        win_h,
        chrome_scale,
        include_web_pane,
        expected_bytes,
        &layout_input,
        active_pane,
    )?;

    // Security invariant: always pass the FULL composited frame through
    // mask_rgba_for_agent BEFORE any crop, downscale, digest, or PNG encode
    // whenever chrome sensitive-rect redaction is enabled (all agent sessions).
    if state.redact_chrome_sensitive_rects() {
        let chrome_sensitive_rects = ui_sensitive_rects_to_present(&controls, chrome_scale);
        redacted += mask_rgba_for_agent(win_w, win_h, &mut rgba, &chrome_sensitive_rects)
            .map_err(exec_failed)?;
    }
    Ok(CapturedSurface {
        width: win_w,
        height: win_h,
        rgba,
        redacted_regions: redacted,
        web_pane_rect,
    })
}

#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
fn resolve_capture_dimensions(
    ui_viewport: (u32, u32),
    explicit_size: Option<(u32, u32)>,
    scale: f32,
    has_shell_renderer: bool,
) -> (u32, u32, u32, u32, f32) {
    let eff_scale = if scale.is_finite() && scale > 0.0 {
        scale.clamp(0.5, 4.0)
    } else {
        1.0
    };
    let (win_w, win_h, render_scale) = match explicit_size {
        Some((w, h)) => (w.max(1), h.max(1), eff_scale),
        None => {
            let raw_w = ui_viewport.0.max(1) as f32 * eff_scale;
            let raw_h = ui_viewport.1.max(1) as f32 * eff_scale;
            let max_dim = MAX_CANVAS_DIM as f32;
            let factor = (max_dim / raw_w).min(max_dim / raw_h).min(1.0);
            let s = (eff_scale * factor).clamp(0.5, 4.0);
            let pw = ((ui_viewport.0.max(1) as f32 * s).round() as u32).clamp(1, MAX_CANVAS_DIM);
            let ph = ((ui_viewport.1.max(1) as f32 * s).round() as u32).clamp(1, MAX_CANVAS_DIM);
            (pw, ph, s)
        }
    };
    let chrome_scale = if has_shell_renderer {
        render_scale
    } else {
        1.0
    };
    let logical_w = ((win_w as f32 / chrome_scale).round() as u32).max(1);
    let logical_h = ((win_h as f32 / chrome_scale).round() as u32).max(1);
    (win_w, win_h, logical_w, logical_h, chrome_scale)
}

#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
fn scale_content_rect(
    rect: axp_browser_ui::PixelRect,
    scale: f32,
    max_w: u32,
    max_h: u32,
) -> (u32, u32, u32, u32) {
    let x0 = ((rect.x as f32 * scale).round().max(0.0) as u32).min(max_w);
    let y0 = ((rect.y as f32 * scale).round().max(0.0) as u32).min(max_h);
    let x1 = ((rect.x.saturating_add(rect.width) as f32 * scale)
        .round()
        .max(0.0) as u32)
        .min(max_w);
    let y1 = ((rect.y.saturating_add(rect.height) as f32 * scale)
        .round()
        .max(0.0) as u32)
        .min(max_h);
    (
        x0,
        y0,
        x1.saturating_sub(x0).max(1),
        y1.saturating_sub(y0).max(1),
    )
}

fn is_internal_browsr_url(url: &str) -> bool {
    url.len() >= 9 && url[..9].eq_ignore_ascii_case("browsr://")
}

#[allow(clippy::too_many_arguments)]
fn render_chrome_pixels<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    tab: &TabRecord,
    win_w: u32,
    win_h: u32,
    scale: f32,
    include_web_pane: bool,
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
                scale,
                include_web_pane,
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

/// Compute capture dimensions preserving the renderer's `DEFAULT_VIEWPORT_WIDTH:DEFAULT_VIEWPORT_HEIGHT`
/// aspect ratio inside `(pane_w, pane_h)` and [`MAX_CANVAS_DIM`] so web content never stretches.
#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
fn fit_capture_dims_to_pane(pane_w: u32, pane_h: u32) -> (u32, u32) {
    let pw = pane_w.clamp(1, MAX_CANVAS_DIM);
    let ph = pane_h.clamp(1, MAX_CANVAS_DIM);
    let vw = f64::from(DEFAULT_VIEWPORT_WIDTH);
    let vh = f64::from(DEFAULT_VIEWPORT_HEIGHT);
    let scale = (f64::from(pw) / vw).min(f64::from(ph) / vh);
    let cap_w = ((vw * scale).round() as u32).clamp(1, pw);
    let cap_h = ((vh * scale).round() as u32).clamp(1, ph);
    (cap_w, cap_h)
}

/// Pad a `(src_w, src_h)` captured web pane into `(dst_w, dst_h)` by extending the
/// page's bottom-edge canvas background color (top-aligned, horizontally centered).
///
/// Takes `src` by value so matching dimensions return zero-copy without cloning.
fn pad_web_pane_to_rect(
    src_w: u32,
    src_h: u32,
    src: Vec<u8>,
    dst_w: u32,
    dst_h: u32,
    canvas_bg: [u8; 4],
) -> Vec<u8> {
    if src_w == dst_w && src_h == dst_h {
        return src;
    }
    let bg = sample_bottom_edge_bg(src_w, src_h, &src, canvas_bg);
    let dst_stride = (dst_w as usize).saturating_mul(4);
    let mut dst = vec![0u8; dst_stride.saturating_mul(dst_h as usize)];
    if dst_stride > 0 && dst_h > 0 {
        let mut bg_row = vec![0u8; dst_stride];
        for px in bg_row.as_chunks_mut::<4>().0 {
            px.copy_from_slice(&bg);
        }
        for row in dst.chunks_exact_mut(dst_stride) {
            row.copy_from_slice(&bg_row);
        }
    }
    let copy_w = src_w.min(dst_w) as usize;
    let copy_h = src_h.min(dst_h) as usize;
    let x_off = ((dst_w.saturating_sub(src_w)) / 2) as usize;
    let src_stride = (src_w as usize).saturating_mul(4);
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

fn sample_bottom_edge_bg(src_w: u32, src_h: u32, src: &[u8], canvas_bg: [u8; 4]) -> [u8; 4] {
    if src_w == 0 || src_h == 0 {
        return canvas_bg;
    }
    let last_row = (src_h - 1) as usize;
    let stride = (src_w as usize).saturating_mul(4);
    let mut samples: [[u8; 4]; 5] = [canvas_bg; 5];
    let xs = [0, src_w / 4, src_w / 2, (src_w * 3) / 4, src_w - 1];
    for (slot, x) in samples.iter_mut().zip(xs) {
        let off = last_row
            .saturating_mul(stride)
            .saturating_add((x as usize).saturating_mul(4));
        if let Some(px) = src.get(off..off + 4) {
            *slot = if px[3] == 0 {
                canvas_bg
            } else {
                [px[0], px[1], px[2], px[3]]
            };
        }
    }
    samples
        .iter()
        .copied()
        .max_by_key(|cand| samples.iter().filter(|s| *s == cand).count())
        .unwrap_or(samples[0])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sample_bottom_edge_bg_preserves_alpha_and_falls_back_when_transparent() {
        let transparent = vec![0u8; 4 * 4 * 4];
        assert_eq!(
            sample_bottom_edge_bg(4, 4, &transparent, LIGHT_CANVAS_BG),
            LIGHT_CANVAS_BG
        );
        assert_eq!(
            sample_bottom_edge_bg(4, 4, &transparent, DARK_CANVAS_BG),
            DARK_CANVAS_BG
        );

        let semi_pixel = [0x20, 0x40, 0x60, 0x80];
        let mut semi = Vec::with_capacity(4 * 4 * 4);
        for _ in 0..16 {
            semi.extend_from_slice(&semi_pixel);
        }
        assert_eq!(
            sample_bottom_edge_bg(4, 4, &semi, LIGHT_CANVAS_BG),
            semi_pixel
        );
    }

    #[test]
    fn pad_web_pane_to_rect_is_zero_copy_for_matching_dims() {
        let src = vec![0x11, 0x22, 0x33, 0xFF, 0x44, 0x55, 0x66, 0xFF];
        let ptr = src.as_ptr();
        let out = pad_web_pane_to_rect(2, 1, src, 2, 1, LIGHT_CANVAS_BG);
        assert_eq!(out.as_ptr(), ptr);
    }

    #[test]
    fn fit_capture_dims_to_pane_preserves_viewport_aspect_ratio() {
        assert_eq!(fit_capture_dims_to_pane(600, 948), (600, 338));
        assert_eq!(fit_capture_dims_to_pane(1040, 748), (1040, 585));
        assert_eq!(fit_capture_dims_to_pane(2080, 1496), (2080, 1170));
    }

    #[test]
    fn is_internal_browsr_url_matches_case_insensitively() {
        assert!(is_internal_browsr_url("browsr://home"));
        assert!(is_internal_browsr_url("BROWSR://settings"));
        assert!(!is_internal_browsr_url("https://example.test"));
    }
}
