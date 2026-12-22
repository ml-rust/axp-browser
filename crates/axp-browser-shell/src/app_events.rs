//! Event-dispatch helpers for [`crate::app::ShellApp`] (`user_event`, viewport, and pointer).

use winit::event::{MouseButton, MouseScrollDelta};

use axp_browser_proto::{CrashKind, CrashReport, HostEvent, sanitize_report_url};

use crate::chrome_permissions::{PendingPermissionPrompt, monotonic_now_ms};
use crate::daily_data::DownloadEntry;
use crate::model::ShellState;
use crate::sideband_bridge::ShellUserEvent;

const MAX_DOWNLOAD_ENTRIES: usize = 500;
const MAX_CRASH_REPORTS: usize = 20;

/// Follow-up action requested after handling a [`ShellUserEvent`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum UserEventOutcome {
    /// No compositor upload or window action needed.
    None,
    /// Composite a new frame and request a window redraw.
    CompositeAndRedraw,
    /// Settings changed (e.g. download folder picked); persist settings and redraw.
    SettingsChangedAndRedraw,
    /// Sideband bridge disconnected; caller should clear its handle.
    Disconnected,
}

/// Apply a [`ShellUserEvent`] to shell frame and devtools state.
pub(crate) fn apply_user_event(
    event: ShellUserEvent,
    latest_web_frame: &mut Option<(u32, u32, Vec<u8>)>,
    web_pane_generation: &mut u64,
    state: &mut ShellState,
    has_layout: bool,
    chrome_dirty: &mut bool,
    active_dialog_request: &mut Option<u64>,
) -> UserEventOutcome {
    match event {
        ShellUserEvent::Frame {
            width,
            height,
            damage: _,
            rgba,
            devtools: snapshot,
        } => {
            *latest_web_frame = Some((width, height, rgba));
            *web_pane_generation = web_pane_generation.wrapping_add(1);
            let dt_open = state.devtools.open;
            if let Some(snapshot) = snapshot {
                state.devtools.apply_snapshot(*snapshot);
            }
            if !has_layout || dt_open {
                *chrome_dirty = true;
            }
            UserEventOutcome::CompositeAndRedraw
        }
        ShellUserEvent::HostEvent(host_event) => apply_host_event(host_event, state, chrome_dirty),
        ShellUserEvent::FileDialogResult { request_id, path } => {
            if *active_dialog_request == Some(request_id) {
                *active_dialog_request = None;
                if let Some(dir) = path {
                    state.settings.download_dir = Some(dir.to_string_lossy().into_owned());
                    *chrome_dirty = true;
                    return UserEventOutcome::SettingsChangedAndRedraw;
                }
            }
            UserEventOutcome::None
        }
        ShellUserEvent::Disconnected(_reason) => UserEventOutcome::Disconnected,
    }
}

fn apply_host_event(
    host_event: HostEvent,
    state: &mut ShellState,
    chrome_dirty: &mut bool,
) -> UserEventOutcome {
    match host_event {
        HostEvent::DownloadUpdated(ev) => {
            let entry = DownloadEntry::from_progress_event(&ev);
            if let Some(existing) = state.downloads.iter_mut().find(|d| d.id == ev.id) {
                *existing = entry;
            } else {
                state.downloads.push(entry);
                if state.downloads.len() > MAX_DOWNLOAD_ENTRIES {
                    let excess = state.downloads.len() - MAX_DOWNLOAD_ENTRIES;
                    state.downloads.drain(0..excess);
                }
            }
            *chrome_dirty = true;
            UserEventOutcome::CompositeAndRedraw
        }
        HostEvent::PermissionRequested {
            request_id,
            tab_id,
            origin,
            top_site,
            kind,
        } => {
            state.permissions.push(PendingPermissionPrompt {
                request_id,
                tab_id,
                origin,
                top_site,
                kind,
                shown_at_ms: monotonic_now_ms(),
            });
            *chrome_dirty = true;
            UserEventOutcome::CompositeAndRedraw
        }
        HostEvent::PermissionCanceled { request_id, .. } => {
            state.permissions.cancel_by_id(&request_id);
            *chrome_dirty = true;
            UserEventOutcome::CompositeAndRedraw
        }
        HostEvent::AutoplayBlocked {
            tab_id,
            top_site,
            origin,
        } => {
            state.autoplay_blocked = Some((tab_id, top_site, origin));
            *chrome_dirty = true;
            UserEventOutcome::CompositeAndRedraw
        }
        HostEvent::RendererCrashed {
            tab_id,
            report_id,
            crash_count,
            can_auto_restart,
        } => {
            record_renderer_crash(state, tab_id, report_id, crash_count, can_auto_restart);
            *chrome_dirty = true;
            UserEventOutcome::CompositeAndRedraw
        }
        HostEvent::UpdateReady { version, channel } => {
            state.update_ready = Some((version, channel));
            *chrome_dirty = true;
            UserEventOutcome::CompositeAndRedraw
        }
    }
}

fn record_renderer_crash(
    state: &mut ShellState,
    tab_id: u64,
    report_id: String,
    crash_count: u64,
    can_auto_restart: bool,
) {
    let sanitized_url = state
        .active_workspace()
        .and_then(|ws| ws.tabs.iter().find(|t| t.tab_id == tab_id))
        .and_then(|t| sanitize_report_url(&t.url));
    let restart_note = if can_auto_restart {
        "auto-restart available"
    } else {
        "manual reload required"
    };
    state.crash_reports.insert(
        0,
        CrashReport {
            report_id,
            timestamp_ms: std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .ok()
                .and_then(|d| u64::try_from(d.as_millis()).ok())
                .unwrap_or(0),
            kind: CrashKind::RendererExit {
                exit_code: None,
                signal: None,
            },
            app_version: env!("CARGO_PKG_VERSION").to_owned(),
            message: format!(
                "Renderer crashed on tab {tab_id} (count {crash_count}; {restart_note})"
            ),
            renderer_slot: Some(tab_id),
            sanitized_url,
        },
    );
    state.crash_reports.truncate(MAX_CRASH_REPORTS);
}

/// Convert physical window dimensions to CSS pixels using `scale`.
pub(crate) fn compute_viewport_size(phys_width: u32, phys_height: u32, scale: f32) -> (u32, u32) {
    if scale.is_finite() && scale > 0.0 {
        (
            (phys_width as f32 / scale).round().max(0.0) as u32,
            (phys_height as f32 / scale).round().max(0.0) as u32,
        )
    } else {
        (phys_width, phys_height)
    }
}

/// Convert a [`MouseScrollDelta`] into CSS pixel deltas.
pub(crate) fn scroll_delta_to_pixels(delta: MouseScrollDelta, scale: f32) -> (f32, f32) {
    match delta {
        MouseScrollDelta::LineDelta(lx, ly) => (lx * 16.0, ly * 16.0),
        MouseScrollDelta::PixelDelta(pos) => {
            let s = scale.max(0.01);
            (pos.x as f32 / s, pos.y as f32 / s)
        }
    }
}

/// Map a `winit` [`MouseButton`] to the wire button code used by `ViewerInputEvent`.
pub(crate) fn mouse_button_code(button: MouseButton) -> u8 {
    match button {
        MouseButton::Left => 0,
        MouseButton::Middle => 1,
        MouseButton::Right => 2,
        MouseButton::Back => 3,
        MouseButton::Forward => 4,
        MouseButton::Other(n) => u8::try_from(n).unwrap_or(5),
    }
}

/// Round a finite positive CSS coordinate to `u32`, clamping non-positive/NaN to `0`.
pub(crate) fn css_coord_u32(v: f32) -> u32 {
    if v.is_finite() && v > 0.0 {
        v.round() as u32
    } else {
        0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn update_ready_event_populates_shell_state() {
        let mut state = ShellState::new("default", None);
        let mut chrome_dirty = false;
        let outcome = apply_host_event(
            HostEvent::UpdateReady {
                version: "1.2.3".to_owned(),
                channel: "stable".to_owned(),
            },
            &mut state,
            &mut chrome_dirty,
        );
        assert_eq!(outcome, UserEventOutcome::CompositeAndRedraw);
        assert!(chrome_dirty);
        assert_eq!(
            state.update_ready,
            Some(("1.2.3".to_owned(), "stable".to_owned()))
        );
    }
}
