//! Event-dispatch helpers for [`crate::app::ShellApp`] (`user_event`, viewport, and pointer).

use std::path::PathBuf;
use std::sync::Arc;

use winit::event::{MouseButton, MouseScrollDelta};
use winit::event_loop::EventLoopProxy;

use axp_browser_proto::{
    CrashKind, CrashReport, HostEvent, ShellControlCommand, sanitize_report_url,
};

use crate::daily_data::DownloadEntry;
use crate::file_dialog::{
    FileDialogMode, FileDialogRequest, OsFileDialogBackend, spawn_file_dialog,
};
use crate::internal_pages::{
    InternalHitTarget, apply_internal_action, control_command_for_internal_target,
    hit_test_internal_page,
};
use crate::model::ShellState;
use crate::shell::layout::{PixelRect, ShellHitTarget};
use crate::shell::permissions::{PendingPermissionPrompt, monotonic_now_ms};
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
        HostEvent::StateChanged { uri, revision } => {
            if uri == "state://browser/sync" {
                state.sync_ui.status_text = format!("Synced (rev {revision})");
            }
            *chrome_dirty = true;
            UserEventOutcome::CompositeAndRedraw
        }
        HostEvent::StateSnapshot {
            uri,
            revision,
            payload_json,
        } => {
            state.reconcile_state_snapshot(&uri, revision, &payload_json);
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

/// Whether a left-click on `hit` should dismiss an open profile switcher popover.
pub(crate) fn is_profile_dismiss_hit(hit: &ShellHitTarget) -> bool {
    matches!(
        hit,
        ShellHitTarget::ContentPane { .. }
            | ShellHitTarget::Omnibox
            | ShellHitTarget::Tab(_)
            | ShellHitTarget::ChromeBackground
            | ShellHitTarget::TakeoverBanner
    )
}

/// Outcome of dispatching permission-bar and status-banner pointer clicks.
pub(crate) enum OverlayClickOutcome {
    /// Click was not handled by an overlay bar or banner.
    Ignored,
    /// Click was handled; redraw chrome and optionally send a control command.
    Handled(Option<ShellControlCommand>),
}

/// Dispatch a left-press against the permission bar or status banner overlays.
pub(crate) fn take_overlay_bar_click(
    state: &mut ShellState,
    width: u32,
    top_y: f32,
    cx: f32,
    cy: f32,
) -> OverlayClickOutcome {
    let has_perm = state
        .active_tab()
        .is_some_and(|t| state.permissions.active_for_tab(t.tab_id).is_some());
    if let Some(cmd) =
        crate::shell::permissions::take_permission_bar_click(state, width, top_y, cx, cy)
    {
        return OverlayClickOutcome::Handled(Some(cmd));
    }
    if has_perm && crate::shell::permissions::permission_infobar_rect(width, top_y).contains(cx, cy)
    {
        return OverlayClickOutcome::Handled(None);
    }
    let banner_y = if has_perm { top_y + 42.0 } else { top_y };
    if let Some(maybe_cmd) =
        crate::shell::permissions::take_status_banner_click(state, width, banner_y, cx, cy)
    {
        return OverlayClickOutcome::Handled(maybe_cmd);
    }
    OverlayClickOutcome::Ignored
}

/// Outcome of handling a left-press inside the content pane.
pub(crate) struct ContentLeftPressOutcome {
    /// Whether chrome should be redrawn.
    pub(crate) redraw: bool,
    /// Optional control command emitted by an internal page action.
    pub(crate) command: Option<ShellControlCommand>,
}

/// Handle omnibox blur, internal page clicks, and custom-rule editor unfocus on left-press.
#[allow(clippy::too_many_arguments)]
pub(crate) fn apply_content_left_press(
    state: &mut ShellState,
    on_internal: bool,
    content: Option<PixelRect>,
    cx: f32,
    cy: f32,
    active_dialog_request: &mut Option<u64>,
    next_dialog_request_id: &mut u64,
    event_loop_proxy: Option<&EventLoopProxy<ShellUserEvent>>,
) -> ContentLeftPressOutcome {
    let mut redraw = crate::omnibox::blur_omnibox_for_content_click(state);
    let mut command = None;
    if on_internal {
        let (r, cmd) = apply_internal_page_click(
            state,
            content,
            cx,
            cy,
            active_dialog_request,
            next_dialog_request_id,
            event_loop_proxy,
        );
        command = cmd;
        redraw |= r;
    } else if state.custom_rule_editor_focused {
        state.custom_rule_editor_focused = false;
        redraw = true;
    }
    ContentLeftPressOutcome { redraw, command }
}

/// Round a finite positive CSS coordinate to `u32`, clamping non-positive/NaN to `0`.
pub(crate) fn css_coord_u32(v: f32) -> u32 {
    if v.is_finite() && v > 0.0 {
        v.round() as u32
    } else {
        0
    }
}

/// Handle a left-click inside an internal page (`axp://`), returning `(redraw, control_cmd)`.
#[allow(clippy::too_many_arguments)]
pub(crate) fn apply_internal_page_click(
    state: &mut ShellState,
    content: Option<PixelRect>,
    cx: f32,
    cy: f32,
    active_dialog_request: &mut Option<u64>,
    next_dialog_request_id: &mut u64,
    event_loop_proxy: Option<&EventLoopProxy<ShellUserEvent>>,
) -> (bool, Option<ShellControlCommand>) {
    let Some(content) = content else {
        let redraw = state.custom_rule_editor_focused;
        state.custom_rule_editor_focused = false;
        return (redraw, None);
    };
    let Some(target) = hit_test_internal_page(state, content, cx, cy) else {
        let redraw = state.custom_rule_editor_focused;
        state.custom_rule_editor_focused = false;
        return (redraw, None);
    };
    let pick_dir = matches!(target, InternalHitTarget::ChangeDownloadDir);
    let cmd = control_command_for_internal_target(state, &target);
    let redraw = apply_internal_action(state, target);
    if pick_dir
        && active_dialog_request.is_none()
        && let Some(proxy) = event_loop_proxy.cloned()
    {
        let req_id = *next_dialog_request_id;
        *next_dialog_request_id = req_id.saturating_add(1);
        *active_dialog_request = Some(req_id);
        let default_path = state.settings.download_dir.as_ref().map(PathBuf::from);
        let req = FileDialogRequest {
            mode: FileDialogMode::PickDirectory,
            title: "Choose Download Folder".to_owned(),
            default_path,
            filters: Vec::new(),
        };
        spawn_file_dialog(Arc::new(OsFileDialogBackend), req_id, req, proxy);
    }
    (redraw, cmd)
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

    #[test]
    fn state_changed_sync_event_updates_sync_status_and_marks_dirty() {
        let mut state = ShellState::new("default", None);
        let mut chrome_dirty = false;
        let outcome = apply_host_event(
            HostEvent::StateChanged {
                uri: "state://browser/sync".to_owned(),
                revision: 42,
            },
            &mut state,
            &mut chrome_dirty,
        );
        assert_eq!(outcome, UserEventOutcome::CompositeAndRedraw);
        assert!(chrome_dirty);
        assert_eq!(state.sync_ui.status_text, "Synced (rev 42)");
    }

    #[test]
    fn state_changed_other_uri_marks_chrome_dirty_without_overwriting_sync_status() {
        let mut state = ShellState::new("default", None);
        let initial_status = state.sync_ui.status_text.clone();
        let mut chrome_dirty = false;
        let outcome = apply_host_event(
            HostEvent::StateChanged {
                uri: "state://browser/settings".to_owned(),
                revision: 7,
            },
            &mut state,
            &mut chrome_dirty,
        );
        assert_eq!(outcome, UserEventOutcome::CompositeAndRedraw);
        assert!(chrome_dirty);
        assert_eq!(state.sync_ui.status_text, initial_status);
    }
}
