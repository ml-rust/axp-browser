//! Multi-window lifecycle and dirty-rect upload helpers for [`crate::ShellApp`].

use std::collections::HashMap;
use std::sync::Arc;

use axp_browser_present::DamageRect;
use winit::dpi::LogicalSize;
use winit::event_loop::ActiveEventLoop;
use winit::window::{Window, WindowId};

use crate::app::ShellLaunchConfig;
use crate::chrome::ChromeLayout;
use crate::chrome_icons::build_browsr_window_icon;
use crate::control::ControlEndpoint;
use crate::error::ShellError;
use crate::sideband_bridge::SidebandEndpoint;
use crate::window_manager::{ShellWindowId, WindowManager};

/// Maximum number of concurrent secondary OS windows permitted.
pub(super) const MAX_SECONDARY_WINDOWS: usize = 16;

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
    let attrs = Window::default_attributes()
        .with_title("Browsr")
        .with_window_icon(build_browsr_window_icon())
        .with_inner_size(LogicalSize::new(f64::from(width), f64::from(height)));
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

/// Compute the clamped [`DamageRect`] covering `layout.content` within `(width, height)`.
#[must_use]
pub(super) fn content_damage_rect(layout: &ChromeLayout, width: u32, height: u32) -> DamageRect {
    let clamped_x = layout.content.x.min(width);
    let clamped_y = layout.content.y.min(height);
    DamageRect {
        x: clamped_x,
        y: clamped_y,
        width: layout.content.width.min(width.saturating_sub(clamped_x)),
        height: layout.content.height.min(height.saturating_sub(clamped_y)),
    }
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
