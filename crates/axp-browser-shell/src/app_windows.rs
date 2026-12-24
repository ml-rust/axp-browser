//! Multi-window lifecycle and dirty-rect upload helpers for [`crate::ShellApp`].

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;

use axp_browser_present::{DamageRect, ViewportTransform};
use winit::dpi::LogicalSize;
use winit::event_loop::ActiveEventLoop;
use winit::window::{Window, WindowAttributes, WindowId};

use crate::control::ControlEndpoint;
use crate::error::ShellError;
use crate::gpu::GpuCompositor;
use crate::interaction::UiInteractionState;
use crate::model::ShellState;
use crate::rendr_bridge::RendrShellCompositor;
use crate::shell::icons::build_browsr_window_icon;
use crate::shell::layout::ShellLayout;
use crate::shell::paint::render_browser_frame_scaled;
use crate::shell::vector::{blit_web_pane, clamp_scale_factor, scale_rect, scale_u32};
use crate::sideband_bridge::SidebandEndpoint;
use crate::tokens::{resolve_theme_mode, tokens_for_theme};
use crate::window_manager::{ShellWindowId, WindowManager};

/// Maximum number of concurrent secondary OS windows permitted.
pub(super) const MAX_SECONDARY_WINDOWS: usize = 16;

/// Startup configuration for launching the desktop shell window.
#[derive(Clone, PartialEq, Eq)]
pub struct ShellLaunchConfig {
    /// Profile identifier to activate on startup.
    pub profile: String,
    /// Optional initial URL to load in the first tab.
    pub initial_url: Option<String>,
    /// Initial logical window width in CSS pixels.
    pub width: u32,
    /// Initial logical window height in CSS pixels.
    pub height: u32,
    /// Optional host presentation sideband Unix socket path.
    pub sideband_socket: Option<PathBuf>,
    /// Optional cross-OS sideband endpoint (Unix on Linux or loopback TCP on all OSes).
    pub sideband_endpoint: Option<SidebandEndpoint>,
    /// Optional per-surface bearer token for authenticating with the sideband endpoint.
    pub surface_token: Option<String>,
    /// Optional host shell control Unix socket path (`control.sock`).
    pub control_socket: Option<PathBuf>,
    /// Optional cross-OS control endpoint (Unix or loopback TCP on all OSes).
    pub control_endpoint: Option<ControlEndpoint>,
    /// Optional privileged bearer token for authenticating with the control endpoint.
    pub control_token: Option<String>,
}

/// Build default window attributes for primary and secondary Browsr windows.
pub(super) fn build_browsr_window_attributes(width: u32, height: u32) -> WindowAttributes {
    Window::default_attributes()
        .with_title("Browsr")
        .with_window_icon(build_browsr_window_icon())
        .with_inner_size(LogicalSize::new(f64::from(width), f64::from(height)))
}

/// Spawn a secondary OS window and register it in `secondary_windows`.
pub(super) fn create_secondary_window(
    event_loop: &ActiveEventLoop,
    sw_id: ShellWindowId,
    width: u32,
    height: u32,
    secondary_windows: &mut HashMap<WindowId, (ShellWindowId, Arc<Window>)>,
) -> Result<(), ShellError> {
    if secondary_windows.len() >= MAX_SECONDARY_WINDOWS {
        return Err(ShellError::WindowInit(format!(
            "secondary window limit reached (max {MAX_SECONDARY_WINDOWS})"
        )));
    }
    let attrs = build_browsr_window_attributes(width, height);
    let window = event_loop
        .create_window(attrs)
        .map_err(|err| ShellError::WindowInit(err.to_string()))?;
    let win_id = window.id();
    secondary_windows.insert(win_id, (sw_id, Arc::new(window)));
    Ok(())
}

/// Remove a secondary window from tracking and close its [`WindowManager`] entry.
///
/// Returns `true` when `window_id` belonged to a secondary window.
pub(super) fn close_secondary_window(
    window_id: WindowId,
    secondary_windows: &mut HashMap<WindowId, (ShellWindowId, Arc<Window>)>,
    window_manager: &mut WindowManager,
) -> bool {
    let Some((sw_id, _win)) = secondary_windows.remove(&window_id) else {
        return false;
    };
    window_manager.close_window(sw_id);
    true
}

/// Compute the clamped physical [`DamageRect`] covering `layout.content` within `(phys_w, phys_h)`.
#[must_use]
pub(super) fn content_damage_rect(
    layout: &ShellLayout,
    phys_w: u32,
    phys_h: u32,
    scale: f32,
) -> DamageRect {
    let c = scale_rect(layout.content, scale);
    let clamped_x = c.x.min(phys_w);
    let clamped_y = c.y.min(phys_h);
    DamageRect {
        x: clamped_x,
        y: clamped_y,
        width: c.width.min(phys_w.saturating_sub(clamped_x)),
        height: c.height.min(phys_h.saturating_sub(clamped_y)),
    }
}

/// Borrowed state required to composite and upload a shell frame.
pub(super) struct FrameCompositeIo<'a> {
    pub(super) state: &'a mut ShellState,
    pub(super) interaction: &'a UiInteractionState,
    pub(super) transform: &'a ViewportTransform,
    pub(super) system_dark: bool,
    pub(super) latest_web_frame: Option<&'a (u32, u32, Vec<u8>)>,
    pub(super) cached_chrome: &'a mut Option<(u32, u32, Vec<u8>)>,
    pub(super) last_layout: &'a mut Option<ShellLayout>,
    pub(super) rendr_compositor: &'a mut Option<RendrShellCompositor>,
    pub(super) compositor: Option<&'a mut GpuCompositor>,
    pub(super) web_pane_generation: u64,
    pub(super) web_pane_only: bool,
}

fn rasterize_or_blit_frame(
    io: &mut FrameCompositeIo<'_>,
    phys_w: u32,
    phys_h: u32,
    scale: f32,
    web_pane: Option<(u32, u32, &[u8])>,
    effective_theme: crate::model::ThemeMode,
) -> Result<(ShellLayout, Vec<u8>), ShellError> {
    if io.web_pane_only
        && let Some(layout) = io.last_layout.clone()
        && let Some((cw, ch, cached)) = io.cached_chrome.as_ref()
        && *cw == phys_w
        && *ch == phys_h
    {
        let mut frame = cached.clone();
        if let Some((pw, ph, src)) = web_pane {
            blit_web_pane(
                &mut frame,
                phys_w,
                phys_h,
                scale_rect(layout.content, scale),
                pw,
                ph,
                src,
            );
        }
        return Ok((layout, frame));
    }
    let saved_theme = io.state.theme_mode;
    io.state.theme_mode = effective_theme;
    let res =
        render_browser_frame_scaled(io.state, io.interaction, phys_w, phys_h, scale, web_pane);
    io.state.theme_mode = saved_theme;
    let (layout, frame) = res?;
    *io.cached_chrome = Some((phys_w, phys_h, frame.clone()));
    Ok((layout, frame))
}

/// Rasterize or blit the active shell frame, sync the `rendr` graph, and upload damage.
pub(super) fn composite_and_upload_frame(io: &mut FrameCompositeIo<'_>) -> Result<(), ShellError> {
    let logical_w = io.transform.width.max(1);
    let logical_h = io.transform.height.max(1);
    let scale = clamp_scale_factor(io.transform.scale);
    let phys_w = scale_u32(logical_w, scale).max(1);
    let phys_h = scale_u32(logical_h, scale).max(1);
    io.state.context_menu.viewport = Some((logical_w, logical_h));
    let web_pane = io
        .latest_web_frame
        .map(|(pw, ph, rgba)| (*pw, *ph, rgba.as_slice()));
    let effective_theme = resolve_theme_mode(io.state.theme_mode, io.system_dark);
    let (layout, rgba) =
        rasterize_or_blit_frame(io, phys_w, phys_h, scale, web_pane, effective_theme)?;
    let tokens = tokens_for_theme(effective_theme);
    let rc = match io.rendr_compositor.as_mut() {
        Some(existing) => existing,
        None => io
            .rendr_compositor
            .insert(RendrShellCompositor::new(&layout, &tokens)?),
    };
    let _stats =
        rc.sync_frame_with_generation(&layout, &tokens, web_pane, io.web_pane_generation)?;
    let damage = if io.web_pane_only {
        content_damage_rect(&layout, phys_w, phys_h, scale)
    } else {
        DamageRect {
            x: 0,
            y: 0,
            width: phys_w,
            height: phys_h,
        }
    };
    *io.last_layout = Some(layout);
    if let Some(comp) = io.compositor.as_mut() {
        comp.upload_damage(phys_w, phys_h, &rgba, damage)?;
    }
    Ok(())
}

/// Resolve the configured sideband endpoint, falling back to the Unix socket path on Linux.
#[must_use]
pub(super) fn resolved_sideband_endpoint(config: &ShellLaunchConfig) -> Option<SidebandEndpoint> {
    if let Some(ep) = &config.sideband_endpoint {
        return Some(ep.clone());
    }
    #[cfg(target_os = "linux")]
    {
        config.sideband_socket.clone().map(SidebandEndpoint::Unix)
    }
    #[cfg(not(target_os = "linux"))]
    {
        None
    }
}

/// Resolve the configured control endpoint, falling back to the Unix socket path on Unix.
#[must_use]
pub(super) fn resolved_control_endpoint(config: &ShellLaunchConfig) -> Option<ControlEndpoint> {
    if let Some(ep) = &config.control_endpoint {
        return Some(ep.clone());
    }
    #[cfg(unix)]
    {
        config.control_socket.clone().map(ControlEndpoint::Unix)
    }
    #[cfg(not(unix))]
    {
        None
    }
}
