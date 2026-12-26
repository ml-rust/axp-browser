//! Event-dispatch helpers for [`crate::app::ShellApp`] (`user_event`, viewport, and pointer).

use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Instant;

use winit::event::{MouseButton, MouseScrollDelta};
use winit::event_loop::EventLoopProxy;
use winit::window::{CursorIcon, Window, WindowId};

use axp_browser_present::{DamageRect, ViewerInputEvent};
use axp_browser_proto::{
    CrashKind, CrashReport, CursorKind, HostEvent, LastTabCloseBehavior, ShellControlCommand,
    sanitize_report_url,
};

use crate::a11y::{A11yActionOutcome, translate_a11y_action};
use crate::control::{
    CONTROL_IO_TIMEOUT, ControlCommandOutcome, PendingCommand, PendingCommandTracker,
};
use crate::daily_data::DownloadEntry;
use crate::exceptions::{TOAST_DEFAULT_MS, ToastItem, ToastKind};
use crate::file_dialog::{
    FileDialogCancellation, FileDialogMode, FileDialogRequest, spawn_native_file_dialog,
};
use crate::interaction::{FrameHitMap, FrameHitTarget, PendingFileDialogKind};
use crate::internal_pages::{InternalHitTarget, dispatch_internal_action, hit_test_internal_page};
use crate::model::ShellState;
use crate::shell::layout::{PixelRect, ShellHitTarget};
use crate::shell::permissions::{PendingPermissionPrompt, monotonic_now_ms};
use crate::sideband_bridge::{ShellUserEvent, SidebandBridgeHandle};

const MAX_DOWNLOAD_ENTRIES: usize = 500;
const MAX_CRASH_REPORTS: usize = 20;

/// Map a protocol [`CursorKind`] reported by `HostEvent::CursorChanged` to a `winit` [`CursorIcon`].
#[must_use]
pub fn cursor_kind_to_icon(kind: CursorKind) -> CursorIcon {
    match kind {
        CursorKind::Default | CursorKind::None => CursorIcon::Default,
        CursorKind::Pointer => CursorIcon::Pointer,
        CursorKind::Text => CursorIcon::Text,
        CursorKind::Crosshair => CursorIcon::Crosshair,
        CursorKind::Move => CursorIcon::Move,
        CursorKind::Grab => CursorIcon::Grab,
        CursorKind::Grabbing => CursorIcon::Grabbing,
        CursorKind::NotAllowed => CursorIcon::NotAllowed,
        CursorKind::Wait => CursorIcon::Wait,
        CursorKind::Progress => CursorIcon::Progress,
        CursorKind::Help => CursorIcon::Help,
        CursorKind::ColResize => CursorIcon::ColResize,
        CursorKind::RowResize => CursorIcon::RowResize,
        CursorKind::EwResize => CursorIcon::EwResize,
        CursorKind::NsResize => CursorIcon::NsResize,
        CursorKind::NeswResize => CursorIcon::NeswResize,
        CursorKind::NwseResize => CursorIcon::NwseResize,
        CursorKind::ZoomIn => CursorIcon::ZoomIn,
        CursorKind::ZoomOut => CursorIcon::ZoomOut,
        CursorKind::Copy => CursorIcon::Copy,
        CursorKind::Alias => CursorIcon::Alias,
        CursorKind::ContextMenu => CursorIcon::ContextMenu,
    }
}

/// Follow-up action requested after handling a [`ShellUserEvent`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum UserEventOutcome {
    /// No compositor upload or window action needed.
    None,
    /// Content or chrome updated; schedule redraw (and optional a11y update).
    Redraw { a11y_dirty: bool },
    /// Settings changed (e.g. download folder picked); enqueue off-UI-thread persist and redraw.
    SettingsChangedAndRedraw,
    /// Renderer cursor changed via `HostEvent::CursorChanged`.
    CursorChanged(CursorIcon),
    /// Async control, settings, or AccessKit feedback is ready to drain immediately.
    WakeAsyncFeedback,
    /// Sideband bridge disconnected; transition to disconnected state with reason.
    Disconnected(String),
    /// Last tab closed while `last_tab_close_behavior == CloseWindow`; exit window cleanly.
    CloseWindow,
}

/// Wake `winit`'s event loop from any background callback when a proxy is registered.
pub(crate) fn wake_event_loop(proxy_slot: &Arc<Mutex<Option<EventLoopProxy<ShellUserEvent>>>>) {
    if let Some(proxy) = proxy_slot
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .as_ref()
    {
        let _ = proxy.send_event(ShellUserEvent::WakeAsyncFeedback);
    }
}

/// Apply a [`ShellUserEvent`] to shell frame and devtools state.
#[allow(clippy::too_many_arguments)]
pub(crate) fn apply_user_event(
    event: ShellUserEvent,
    latest_web_frame: &mut Option<(u32, u32, DamageRect, Vec<u8>)>,
    web_pane_generation: &mut u64,
    web_pane_valid: &mut bool,
    state: &mut ShellState,
    has_layout: bool,
    chrome_dirty: &mut bool,
    active_dialog_request: &mut Option<u64>,
    pending_commands: &mut PendingCommandTracker,
    host_revision: &mut u64,
) -> UserEventOutcome {
    match event {
        ShellUserEvent::Frame {
            width,
            height,
            damage,
            rgba,
            devtools: snapshot,
        } => {
            let active_is_web = state
                .active_tab()
                .is_some_and(|t| !crate::internal_pages::is_internal_url(&t.url));
            if !rgba.is_empty() && active_is_web {
                let was_invalid = !*web_pane_valid;
                *latest_web_frame = Some((width, height, damage, rgba));
                *web_pane_valid = true;
                if was_invalid {
                    *chrome_dirty = true;
                }
            }
            *web_pane_generation = web_pane_generation.wrapping_add(1);
            let dt_open = state.devtools.open;
            if let Some(snapshot) = snapshot {
                state.devtools.apply_snapshot(*snapshot);
            }
            if !has_layout || dt_open {
                *chrome_dirty = true;
            }
            UserEventOutcome::Redraw { a11y_dirty: false }
        }
        ShellUserEvent::HostEvent(host_event) => {
            let prev_active = state
                .active_tab()
                .map(|t| (t.tab_id, crate::internal_pages::is_internal_url(&t.url)));
            let outcome = apply_host_event(
                host_event,
                state,
                chrome_dirty,
                pending_commands,
                host_revision,
            );
            let next_active = state
                .active_tab()
                .map(|t| (t.tab_id, crate::internal_pages::is_internal_url(&t.url)));
            let tab_changed_or_non_web = match (prev_active, next_active) {
                (_, None) => true,
                (_, Some((_, true))) => true,
                (Some((prev_id, _)), Some((next_id, false))) => prev_id != next_id,
                (None, Some((_, false))) => false,
            };
            if tab_changed_or_non_web {
                *latest_web_frame = None;
                *web_pane_valid = false;
                *chrome_dirty = true;
            }
            if prev_active.is_some() && next_active.is_none() {
                match state.settings.last_tab_close_behavior {
                    LastTabCloseBehavior::CloseWindow => return UserEventOutcome::CloseWindow,
                    LastTabCloseBehavior::ShowHomePage => {
                        state.open_new_home_tab();
                        *chrome_dirty = true;
                    }
                }
            }
            outcome
        }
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
        ShellUserEvent::WakeAsyncFeedback => UserEventOutcome::WakeAsyncFeedback,
        ShellUserEvent::Disconnected(reason) => UserEventOutcome::Disconnected(reason),
    }
}

fn apply_host_event(
    host_event: HostEvent,
    state: &mut ShellState,
    chrome_dirty: &mut bool,
    pending_commands: &mut PendingCommandTracker,
    host_revision: &mut u64,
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
            UserEventOutcome::Redraw { a11y_dirty: false }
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
            UserEventOutcome::Redraw { a11y_dirty: true }
        }
        HostEvent::PermissionCanceled { request_id, .. } => {
            state.permissions.cancel_by_id(&request_id);
            *chrome_dirty = true;
            UserEventOutcome::Redraw { a11y_dirty: true }
        }
        HostEvent::AutoplayBlocked {
            tab_id,
            top_site,
            origin,
        } => {
            state.autoplay_blocked = Some((tab_id, top_site, origin));
            *chrome_dirty = true;
            UserEventOutcome::Redraw { a11y_dirty: false }
        }
        HostEvent::RendererCrashed {
            tab_id,
            report_id,
            crash_count,
            can_auto_restart,
        } => {
            record_renderer_crash(state, tab_id, report_id, crash_count, can_auto_restart);
            *chrome_dirty = true;
            UserEventOutcome::Redraw { a11y_dirty: true }
        }
        HostEvent::UpdateReady { version, channel } => {
            state.update_ready = Some((version, channel));
            *chrome_dirty = true;
            UserEventOutcome::Redraw { a11y_dirty: false }
        }
        HostEvent::StateChanged { uri, revision } => {
            *host_revision = (*host_revision).max(revision);
            let _ = pending_commands.reconcile_state_event(&uri, revision);
            if uri == "state://browser/sync" {
                state.sync_ui.status_text = format!("Synced (rev {revision})");
            }
            *chrome_dirty = true;
            UserEventOutcome::Redraw { a11y_dirty: true }
        }
        HostEvent::StateSnapshot {
            uri,
            revision,
            payload_json,
        } => {
            *host_revision = (*host_revision).max(revision);
            let _ = pending_commands.reconcile_state_event(&uri, revision);
            state.reconcile_state_snapshot(&uri, revision, &payload_json);
            *chrome_dirty = true;
            UserEventOutcome::Redraw { a11y_dirty: true }
        }
        HostEvent::CursorChanged { cursor, .. } => {
            UserEventOutcome::CursorChanged(cursor_kind_to_icon(cursor))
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

/// Convert a [`MouseScrollDelta`] into CSS pixel deltas (positive `dy` scrolls down).
pub(crate) fn scroll_delta_to_pixels(delta: MouseScrollDelta, scale: f32) -> (f32, f32) {
    match delta {
        MouseScrollDelta::LineDelta(lx, ly) => {
            let dx = if lx.is_finite() { -lx * 48.0 } else { 0.0 };
            let dy = if ly.is_finite() { -ly * 48.0 } else { 0.0 };
            (dx, dy)
        }
        MouseScrollDelta::PixelDelta(pos) => {
            let s = if scale.is_finite() && scale > 0.0 {
                scale
            } else {
                1.0
            };
            let dx = if pos.x.is_finite() {
                -(pos.x as f32) / s
            } else {
                0.0
            };
            let dy = if pos.y.is_finite() {
                -(pos.y as f32) / s
            } else {
                0.0
            };
            (dx, dy)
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
    /// Control commands emitted by an internal page action (in dispatch order).
    pub(crate) commands: Vec<ShellControlCommand>,
}

/// Handle omnibox blur, internal page clicks, and custom-rule editor unfocus on left-press.
#[allow(clippy::too_many_arguments)]
pub(crate) fn apply_content_left_press(
    state: &mut ShellState,
    on_internal: bool,
    content: Option<PixelRect>,
    hit_map: &FrameHitMap,
    cx: f32,
    cy: f32,
    active_dialog_request: &mut Option<u64>,
    active_dialog_kind: &mut Option<PendingFileDialogKind>,
    next_dialog_request_id: &mut u64,
    event_loop_proxy: Option<&EventLoopProxy<ShellUserEvent>>,
    parent_window: Option<&Window>,
    dialog_cancellation: &Arc<FileDialogCancellation>,
    pending_commands: &mut PendingCommandTracker,
    host_revision: u64,
) -> ContentLeftPressOutcome {
    let mut redraw = crate::omnibox::blur_omnibox_for_content_click(state);
    let mut commands = Vec::new();
    if on_internal {
        let (r, cmds) = apply_internal_page_click(
            state,
            content,
            hit_map,
            cx,
            cy,
            active_dialog_request,
            active_dialog_kind,
            next_dialog_request_id,
            event_loop_proxy,
            parent_window,
            dialog_cancellation,
            pending_commands,
            host_revision,
        );
        commands = cmds;
        redraw |= r;
    } else if state.custom_rule_editor_focused || state.home_search.focused {
        state.custom_rule_editor_focused = false;
        state.home_search.focused = false;
        state.home_search.input.clear_preedit();
        redraw = true;
    }
    ContentLeftPressOutcome { redraw, commands }
}

/// Round a finite positive CSS coordinate to `u32`, clamping non-positive/NaN to `0`.
pub(crate) fn css_coord_u32(v: f32) -> u32 {
    if v.is_finite() && v > 0.0 {
        v.round() as u32
    } else {
        0
    }
}

/// Handle a left-click inside an internal page (`axp://` / `browsr://`), returning `(redraw, control_cmds)`.
#[allow(clippy::too_many_arguments)]
pub(crate) fn apply_internal_page_click(
    state: &mut ShellState,
    content: Option<PixelRect>,
    hit_map: &FrameHitMap,
    cx: f32,
    cy: f32,
    active_dialog_request: &mut Option<u64>,
    active_dialog_kind: &mut Option<PendingFileDialogKind>,
    next_dialog_request_id: &mut u64,
    event_loop_proxy: Option<&EventLoopProxy<ShellUserEvent>>,
    parent_window: Option<&Window>,
    dialog_cancellation: &Arc<FileDialogCancellation>,
    pending_commands: &mut PendingCommandTracker,
    host_revision: u64,
) -> (bool, Vec<ShellControlCommand>) {
    let Some(content) = content else {
        let redraw = state.custom_rule_editor_focused || state.home_search.focused;
        state.custom_rule_editor_focused = false;
        state.home_search.focused = false;
        state.home_search.input.clear_preedit();
        return (redraw, Vec::new());
    };
    let cached_target = match hit_map.hit_test(cx, cy) {
        Some(entry) => match &entry.target {
            FrameHitTarget::InternalPage(hit) => Some(hit.target.clone()),
            _ => None,
        },
        None => None,
    };
    let target = if cached_target.is_some() {
        cached_target
    } else if hit_map.entries.is_empty() {
        hit_test_internal_page(state, content, cx, cy)
    } else {
        None
    };
    let Some(target) = target else {
        let redraw = state.custom_rule_editor_focused || state.home_search.focused;
        state.custom_rule_editor_focused = false;
        state.home_search.focused = false;
        state.home_search.input.clear_preedit();
        return (redraw, Vec::new());
    };
    let pick_dir = matches!(target, InternalHitTarget::ChangeDownloadDir);
    let cmd_id = *next_dialog_request_id;
    let outcome = dispatch_internal_action(state, target, host_revision, cmd_id, None);
    if let Some(pending) = outcome.pending {
        let command_kind = outcome
            .command
            .as_ref()
            .map_or("internal_action", ShellControlCommand::kind_name);
        pending_commands.record(PendingCommand {
            command_id: pending.command_id,
            command_kind,
            expected_uri: pending.expected_uri,
            base_revision: pending.base_revision,
            sent_at: pending.sent_at,
        });
    }
    if pick_dir
        && active_dialog_request.is_none()
        && let Some(proxy) = event_loop_proxy.cloned()
    {
        let req_id = *next_dialog_request_id;
        *next_dialog_request_id = req_id.saturating_add(1);
        *active_dialog_request = Some(req_id);
        *active_dialog_kind = Some(PendingFileDialogKind::ChangeDownloadDir);
        let default_path = state.settings.download_dir.as_ref().map(PathBuf::from);
        let req = FileDialogRequest {
            mode: FileDialogMode::PickDirectory,
            title: "Choose Download Folder".to_owned(),
            default_path,
            filters: Vec::new(),
        };
        let _ = spawn_native_file_dialog(
            req_id,
            req,
            parent_window,
            Arc::clone(dialog_cancellation),
            proxy,
        );
    }
    let mut cmds = Vec::new();
    if let Some(cmd) = outcome.command {
        cmds.push(cmd);
    }
    cmds.extend(outcome.extra_commands);
    (outcome.redraw, cmds)
}

/// Coalesce consecutive `PointerMove` events and flush queued viewer inputs to `sideband`.
pub(crate) fn flush_sideband_inputs(
    sideband: Option<&SidebandBridgeHandle>,
    pending_inputs: &mut Vec<ViewerInputEvent>,
) {
    let Some(bridge) = sideband else {
        return;
    };
    let drained: Vec<ViewerInputEvent> = std::mem::take(pending_inputs);
    let mut idx = 0;
    while idx < drained.len() {
        if matches!(drained[idx], ViewerInputEvent::PointerMove { .. }) {
            while idx + 1 < drained.len()
                && matches!(drained[idx + 1], ViewerInputEvent::PointerMove { .. })
            {
                idx += 1;
            }
        }
        let ev = drained[idx].clone();
        if !bridge.send_input(ev) && !matches!(drained[idx], ViewerInputEvent::PointerMove { .. }) {
            pending_inputs.push(drained[idx].clone());
        }
        idx += 1;
    }
}

/// Drain asynchronous control outcomes, settings persistence errors, and AccessKit actions.
///
/// Returns `(dirty, commands_to_send)`.
pub(crate) fn drain_async_feedback(
    state: &mut ShellState,
    pending_commands: &mut PendingCommandTracker,
    control_outcomes: &Arc<Mutex<VecDeque<ControlCommandOutcome>>>,
    settings_errors: &Arc<Mutex<VecDeque<String>>>,
    a11y_actions: &Arc<Mutex<VecDeque<(WindowId, accesskit::ActionRequest)>>>,
) -> (bool, Vec<ShellControlCommand>) {
    let mut dirty = false;
    let mut commands = Vec::new();
    let outcomes: Vec<ControlCommandOutcome> = control_outcomes
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .drain(..)
        .collect();
    for outcome in outcomes {
        match outcome {
            ControlCommandOutcome::Ack { command_id } => {
                let _ = pending_commands.clear_failed(command_id);
            }
            ControlCommandOutcome::Failed(failure) => {
                let _ = pending_commands.clear_failed(failure.command_id);
                state.toasts.push(ToastItem {
                    kind: ToastKind::Notification,
                    message: format!("Action {} failed: {}", failure.command_kind, failure.reason),
                    action_label: None,
                    action_route: None,
                    remaining_ms: TOAST_DEFAULT_MS,
                });
                dirty = true;
            }
        }
    }
    let _ = pending_commands.expire_timed_out(Instant::now(), CONTROL_IO_TIMEOUT);

    let errs: Vec<String> = settings_errors
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .drain(..)
        .collect();
    for msg in errs {
        state.toasts.push(ToastItem {
            kind: ToastKind::Notification,
            message: format!("Settings save failed: {msg}"),
            action_label: None,
            action_route: None,
            remaining_ms: TOAST_DEFAULT_MS,
        });
        dirty = true;
    }

    let actions: Vec<(WindowId, accesskit::ActionRequest)> = a11y_actions
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .drain(..)
        .collect();
    for (win_id, req) in actions {
        match translate_a11y_action(state, u64::from(win_id), &req) {
            A11yActionOutcome::Command(cmd) => {
                commands.push(cmd);
                dirty = true;
            }
            A11yActionOutcome::FocusOmnibox => {
                state.omnibox.focused = true;
                dirty = true;
            }
            A11yActionOutcome::SetOmniboxText(text) => {
                state.omnibox.text = text.clone();
                state.omnibox.input.set_text(text);
                dirty = true;
            }
            A11yActionOutcome::ScrollIntoView(_) | A11yActionOutcome::Ignored => {}
        }
    }
    (dirty, commands)
}

/// Install the off-UI-thread settings forwarder used by internal pages (`browsr://settings`).
pub(crate) fn install_internal_settings_forwarder(
    errors: &Arc<Mutex<VecDeque<String>>>,
    wake_proxy: Arc<Mutex<Option<EventLoopProxy<ShellUserEvent>>>>,
) {
    let (tx, rx) = std::sync::mpsc::sync_channel::<crate::internal_pages::SettingsWriteRequest>(
        crate::settings_writer::SETTINGS_WRITER_CAPACITY,
    );
    crate::internal_pages::install_settings_writer(tx);
    let err_sink = Arc::clone(errors);
    let _ = std::thread::Builder::new()
        .name("axp-shell-internal-settings-fwd".to_owned())
        .spawn(move || {
            while let Ok(req) = rx.recv() {
                if let Err(err) =
                    crate::settings_writer::write_settings_atomic(&req.data_dir, &req.settings)
                {
                    err_sink
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .push_back(err);
                    wake_event_loop(&wake_proxy);
                }
            }
        });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn update_ready_event_populates_shell_state() {
        let mut state = ShellState::new("default", None);
        let mut chrome_dirty = false;
        let mut pending = PendingCommandTracker::default();
        let mut host_rev = 0;
        let outcome = apply_host_event(
            HostEvent::UpdateReady {
                version: "1.2.3".to_owned(),
                channel: "stable".to_owned(),
            },
            &mut state,
            &mut chrome_dirty,
            &mut pending,
            &mut host_rev,
        );
        assert_eq!(outcome, UserEventOutcome::Redraw { a11y_dirty: false });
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
        let mut pending = PendingCommandTracker::default();
        let mut host_rev = 0;
        let outcome = apply_host_event(
            HostEvent::StateChanged {
                uri: "state://browser/sync".to_owned(),
                revision: 42,
            },
            &mut state,
            &mut chrome_dirty,
            &mut pending,
            &mut host_rev,
        );
        assert_eq!(outcome, UserEventOutcome::Redraw { a11y_dirty: true });
        assert!(chrome_dirty);
        assert_eq!(host_rev, 42);
        assert_eq!(state.sync_ui.status_text, "Synced (rev 42)");
    }

    #[test]
    fn state_changed_other_uri_marks_chrome_dirty_without_overwriting_sync_status() {
        let mut state = ShellState::new("default", None);
        let initial_status = state.sync_ui.status_text.clone();
        let mut chrome_dirty = false;
        let mut pending = PendingCommandTracker::default();
        let mut host_rev = 0;
        let outcome = apply_host_event(
            HostEvent::StateChanged {
                uri: "state://browser/settings".to_owned(),
                revision: 7,
            },
            &mut state,
            &mut chrome_dirty,
            &mut pending,
            &mut host_rev,
        );
        assert_eq!(outcome, UserEventOutcome::Redraw { a11y_dirty: true });
        assert!(chrome_dirty);
        assert_eq!(host_rev, 7);
        assert_eq!(state.sync_ui.status_text, initial_status);
    }

    #[test]
    fn cursor_changed_event_maps_to_winit_cursor_icon() {
        let mut state = ShellState::new("default", None);
        let mut chrome_dirty = false;
        let mut pending = PendingCommandTracker::default();
        let mut host_rev = 0;
        let outcome = apply_host_event(
            HostEvent::CursorChanged {
                tab_id: 1,
                cursor: CursorKind::Pointer,
            },
            &mut state,
            &mut chrome_dirty,
            &mut pending,
            &mut host_rev,
        );
        assert_eq!(
            outcome,
            UserEventOutcome::CursorChanged(CursorIcon::Pointer)
        );
        assert!(!chrome_dirty);
    }

    #[test]
    fn scroll_delta_to_pixels_uses_standard_scroll_direction() {
        // Scrolling wheel down (negative LineDelta y) produces positive dy (scrolls content down).
        let (dx, dy) = scroll_delta_to_pixels(MouseScrollDelta::LineDelta(0.0, -1.0), 1.0);
        assert_eq!(dx, 0.0);
        assert!(dy > 0.0);

        // Scrolling wheel up (positive LineDelta y) produces negative dy (scrolls content up).
        let (_, dy_up) = scroll_delta_to_pixels(MouseScrollDelta::LineDelta(0.0, 1.0), 1.0);
        assert!(dy_up < 0.0);

        // PixelDelta scales by HiDPI factor and negates sign.
        let (pdx, pdy) = scroll_delta_to_pixels(
            MouseScrollDelta::PixelDelta(winit::dpi::PhysicalPosition::new(0.0, -30.0)),
            2.0,
        );
        assert_eq!(pdx, 0.0);
        assert!((pdy - 15.0).abs() < 0.01);
    }

    #[test]
    fn tab_close_clears_stale_web_frame_and_respects_last_tab_setting() {
        let mut state = ShellState::new_host_backed();
        state.reconcile_host_tabs(
            &[(1, "Google".to_owned(), "https://www.google.com/".to_owned())],
            Some(1),
        );
        let mut latest_frame = Some((
            4,
            4,
            DamageRect {
                x: 0,
                y: 0,
                width: 4,
                height: 4,
            },
            vec![255u8; 64],
        ));
        let mut web_gen = 1u64;
        let mut web_valid = true;
        let mut chrome_dirty = false;
        let mut dialog_req = None;
        let mut pending = PendingCommandTracker::default();
        let mut host_rev = 1u64;

        let empty_tabs = r#"{"active_tab_id": null, "tabs": [], "total_count": 0}"#;
        let outcome = apply_user_event(
            ShellUserEvent::HostEvent(HostEvent::StateSnapshot {
                uri: "state://browser/tabs".to_owned(),
                revision: 2,
                payload_json: empty_tabs.to_owned(),
            }),
            &mut latest_frame,
            &mut web_gen,
            &mut web_valid,
            &mut state,
            true,
            &mut chrome_dirty,
            &mut dialog_req,
            &mut pending,
            &mut host_rev,
        );
        assert!(latest_frame.is_none());
        assert!(!web_valid);
        assert!(chrome_dirty);
        assert_eq!(outcome, UserEventOutcome::Redraw { a11y_dirty: true });
        let cmds = state.drain_control_commands();
        assert!(cmds.iter().any(|c| matches!(
            c,
            ShellControlCommand::CreateTab { url: Some(u) } if u == "browsr://home"
        )));
    }
}
