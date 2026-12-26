//! Per-window [`WindowCtx`], [`DirtyFlags`], hidden-first cross-OS window creation,
//! display-refresh pacing, IME cursor sync, and off-UI-thread settings persistence helpers.

use std::fmt;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use axp_browser_present::ViewportTransform;
use winit::dpi::{LogicalSize, PhysicalPosition, PhysicalSize};
use winit::window::{CursorIcon, Theme, Window, WindowAttributes};

pub(crate) use crate::app_render::{
    FrameCompositeIo, composite_and_upload_frame, render_window_frame,
};
use crate::control::{ControlEndpoint, PendingCommandTracker};
use crate::file_dialog::FileDialogCancellation;
use crate::gpu::sdf::SceneDrawList;
use crate::gpu::{GpuSharedContext, WindowGpuSurface};
use crate::interaction::{FrameHitMap, PendingFileDialogKind, UiInteractionState};
use crate::model::ShellState;
use crate::settings_writer::SettingsWriter;
use crate::shell::icons::build_browsr_window_icon;
use crate::shell::layout::ShellLayout;
use crate::sideband_bridge::SidebandEndpoint;
use crate::tokens::resolve_theme_mode;
use crate::window_manager::ShellWindowId;

/// Maximum number of concurrent secondary OS windows permitted.
pub(super) const MAX_SECONDARY_WINDOWS: usize = 16;

/// Canonical cross-OS application identity matching Linux `.desktop`, macOS `Info.plist`,
/// and Windows WiX `System.AppUserModel.ID` (`packaging/windows/browsr.wxs`).
///
/// Under workspace `unsafe_code = "deny"`, `axp-browser-shell` applies this ID to the Win32
/// window class via `WindowAttributesExtWindows::with_class_name`; process-wide
/// `SetCurrentProcessExplicitAppUserModelID` is invoked from the binary/IPC startup path.
pub const BROWSR_APP_USER_MODEL_ID: &str = "org.mlrust.browsr";

/// Minimum supported monitor refresh rate (30 Hz in mHz).
const MIN_REFRESH_MHZ: u32 = 30_000;
/// Maximum supported monitor refresh rate (240 Hz in mHz).
const MAX_REFRESH_MHZ: u32 = 240_000;
/// Fallback refresh rate when the OS monitor reports none (60 Hz in mHz).
const FALLBACK_REFRESH_MHZ: u32 = 60_000;

/// Bitflag mask tracking which window subsystems need work on the next `RedrawRequested`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct DirtyFlags(u8);

impl DirtyFlags {
    /// No work pending.
    pub const NONE: Self = Self(0);
    /// Chrome (toolbar, sidebar, tab strip, internal page) needs repaint.
    pub const CHROME: Self = Self(1 << 0);
    /// Web content pane texture has a new frame or damage sub-rect.
    pub const CONTENT: Self = Self(1 << 1);
    /// Floating overlays (popovers, context menu, dialogs, toasts) need repaint.
    pub const OVERLAY: Self = Self(1 << 2);
    /// Swapchain surface needs reconfiguration from `pending_physical_size`.
    pub const SURFACE_RESIZE: Self = Self(1 << 3);
    /// AccessKit accessibility tree needs structural/focus/value update.
    pub const A11Y: Self = Self(1 << 4);
    /// All visual and accessibility flags set (initial frame / scale change).
    pub const ALL: Self = Self(0b1_1111);

    /// Return `true` when zero flags are set.
    #[must_use]
    pub const fn is_empty(self) -> bool {
        self.0 == 0
    }

    /// Return `true` when all bits in `flag` are set.
    #[must_use]
    pub const fn contains(self, flag: Self) -> bool {
        (self.0 & flag.0) == flag.0
    }

    /// Return `true` when any visual layer or surface resize flag is set.
    #[must_use]
    pub const fn any_visual(self) -> bool {
        (self.0 & (Self::CHROME.0 | Self::CONTENT.0 | Self::OVERLAY.0 | Self::SURFACE_RESIZE.0))
            != 0
    }

    /// Set all bits in `flag`.
    pub fn insert(&mut self, flag: Self) {
        self.0 |= flag.0;
    }

    /// Clear all bits in `flag`.
    pub fn remove(&mut self, flag: Self) {
        self.0 &= !flag.0;
    }

    /// Combine two flag masks.
    #[must_use]
    pub const fn union(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }
}

/// Connection status of the host presentation sideband transport.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum TransportState {
    /// Connected or running in standalone local mode.
    #[default]
    Connected,
    /// Sideband disconnected; shell displays a non-blocking reconnect toast/banner.
    Disconnected(String),
}

/// Per-OS-window state owned by [`crate::ShellApp`].
///
/// Field declaration order guarantees `gpu` (holding `wgpu::Surface<'static>`) and
/// `accesskit` drop strictly BEFORE `window`.
pub struct WindowCtx {
    /// Logical window identifier inside [`crate::WindowManager`].
    pub shell_window_id: ShellWindowId,
    /// Per-window GPU surface sharing [`GpuSharedContext`]. Drops before `window`.
    pub gpu: Option<WindowGpuSurface>,
    /// Per-window AccessKit OS adapter. Drops before `window`.
    pub accesskit: Option<accesskit_winit::Adapter>,
    /// Hover, press, focus, spring physics, and revisioned `FrameHitMap`.
    pub interaction: UiInteractionState,
    /// Pending dirty flags coalesced until `RedrawRequested`.
    pub dirty: DirtyFlags,
    /// Physical-to-CSS coordinate transform for this window.
    pub transform: ViewportTransform,
    /// Monotonic layout revision stamped onto `interaction.hit_map`.
    pub layout_revision: u64,
    /// Most recent laid-out chrome geometry.
    pub last_layout: Option<ShellLayout>,
    /// Last OS cursor icon applied via `window.set_cursor` (for deduplication).
    pub last_cursor: CursorIcon,
    /// Last pointer position in physical pixels.
    pub last_pointer_phys: (f64, f64),
    /// Coalescing guard preventing duplicate `window.request_redraw()` calls.
    pub redraw_scheduled: bool,
    /// Whether the OS window is currently visible.
    pub visible: bool,
    /// Whether the OS window currently holds focus.
    pub focused: bool,
    /// Latest physical size recorded by `Resized` / `ScaleFactorChanged`.
    pub pending_physical_size: Option<(u32, u32)>,
    /// Last IME enabled flag applied to `window.set_ime_allowed`.
    pub last_ime_allowed: bool,
    /// Last IME cursor area `(x, y, w, h)` in physical pixels applied to `window`.
    pub last_ime_area: Option<(i32, i32, u32, u32)>,
    /// Timestamp of the last titlebar left-click for double-click maximize detection.
    pub last_titlebar_click: Option<Instant>,
    /// Last omnibox left-click `(timestamp, (cx, cy), click_count)` for double/triple click.
    pub last_omnibox_click: Option<(Instant, (f32, f32), u8)>,
    /// Whether the user is actively dragging a text selection inside the omnibox.
    pub omnibox_dragging: bool,
    /// Last `browsr://home` search box click `(timestamp, (cx, cy), click_count)` for double/triple click.
    pub last_home_search_click: Option<(Instant, (f32, f32), u8)>,
    /// Whether the user is actively dragging a text selection inside the `browsr://home` search box.
    pub home_search_dragging: bool,
    /// Accumulated pinch gesture scale delta while a pinch is active.
    pub pinch_delta_accum: f64,
    /// Retained GPU [`SceneDrawList`] reused across web-pane-only frames.
    pub cached_scene: SceneDrawList,
    /// Owning OS window handle. Must remain the LAST field so `gpu` and `accesskit` drop first.
    pub window: Arc<Window>,
}

impl WindowCtx {
    /// Mark `flags` dirty and schedule at most one `RedrawRequested` callback.
    pub fn mark_dirty_and_schedule(&mut self, flags: DirtyFlags) {
        self.dirty.insert(flags);
        self.schedule_redraw();
    }

    /// Schedule a redraw if one is not already pending.
    pub fn schedule_redraw(&mut self) {
        if !self.redraw_scheduled {
            self.redraw_scheduled = true;
            self.window.request_redraw();
        }
    }

    /// Update the OS cursor icon only when `next` differs from `last_cursor`.
    pub fn sync_cursor(&mut self, next: CursorIcon) {
        if next != self.last_cursor {
            self.last_cursor = next;
            self.window.set_cursor(next);
        }
    }

    /// Increment `layout_revision` and invalidate the cached `FrameHitMap`.
    pub fn bump_layout_revision(&mut self) {
        self.layout_revision = self.layout_revision.saturating_add(1);
        self.interaction.hit_map.invalidate(self.layout_revision);
    }
}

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
    /// Optional profile data directory for persisting `settings.json`.
    pub data_dir: Option<PathBuf>,
}

impl fmt::Debug for ShellLaunchConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ShellLaunchConfig")
            .field("profile", &self.profile)
            .field("initial_url", &self.initial_url)
            .field("width", &self.width)
            .field("height", &self.height)
            .field("sideband_socket", &self.sideband_socket)
            .field("sideband_endpoint", &self.sideband_endpoint)
            .field(
                "surface_token",
                &self.surface_token.as_ref().map(|_| "[REDACTED]"),
            )
            .field("control_socket", &self.control_socket)
            .field("control_endpoint", &self.control_endpoint)
            .field(
                "control_token",
                &self.control_token.as_ref().map(|_| "[REDACTED]"),
            )
            .field("data_dir", &self.data_dir)
            .finish()
    }
}

impl Default for ShellLaunchConfig {
    fn default() -> Self {
        Self {
            profile: "default".to_owned(),
            initial_url: None,
            width: 1280,
            height: 720,
            sideband_socket: None,
            sideband_endpoint: None,
            surface_token: None,
            control_socket: None,
            control_endpoint: None,
            control_token: None,
            data_dir: None,
        }
    }
}

/// Build hidden-first cross-OS window attributes for primary and secondary Browsr windows.
pub(super) fn build_browsr_window_attributes(width: u32, height: u32) -> WindowAttributes {
    let attrs = Window::default_attributes()
        .with_title("Browsr")
        .with_visible(false)
        .with_window_icon(build_browsr_window_icon())
        .with_inner_size(LogicalSize::new(f64::from(width), f64::from(height)));

    #[cfg(target_os = "linux")]
    let attrs = {
        let a = winit::platform::wayland::WindowAttributesExtWayland::with_name(
            attrs,
            "org.mlrust.browsr",
            "",
        );
        winit::platform::x11::WindowAttributesExtX11::with_name(a, "browsr", "org.mlrust.browsr")
    };

    #[cfg(target_os = "macos")]
    let attrs = {
        use winit::platform::macos::WindowAttributesExtMacOS;
        attrs
            .with_titlebar_transparent(true)
            .with_fullsize_content_view(true)
            .with_title_hidden(true)
    };

    #[cfg(target_os = "windows")]
    let attrs = {
        use winit::platform::windows::WindowAttributesExtWindows;
        attrs
            .with_class_name(BROWSR_APP_USER_MODEL_ID)
            .with_taskbar_icon(build_browsr_window_icon())
    };

    attrs
}

/// Sync the native OS window theme (e.g. Windows DWM dark/light caption) with shell theme state.
pub(super) fn sync_window_theme(window: &Window, state: &ShellState, system_dark: bool) {
    let resolved = resolve_theme_mode(state.theme_mode, system_dark);
    let winit_theme = match resolved {
        crate::model::ThemeMode::Light => Theme::Light,
        crate::model::ThemeMode::Dark | crate::model::ThemeMode::System => Theme::Dark,
    };
    window.set_theme(Some(winit_theme));
}

/// Compute the active monitor's refresh interval clamped to `[30Hz, 240Hz]` (fallback `60Hz`).
#[must_use]
pub(super) fn display_refresh_interval(window: &Window) -> Duration {
    let mhz = window
        .current_monitor()
        .and_then(|m| m.refresh_rate_millihertz())
        .unwrap_or(FALLBACK_REFRESH_MHZ)
        .clamp(MIN_REFRESH_MHZ, MAX_REFRESH_MHZ);
    let nanos = 1_000_000_000_000_u64 / u64::from(mhz);
    Duration::from_nanos(nanos)
}

/// Initialize or attach a [`WindowGpuSurface`] sharing `shared_gpu` across all OS windows.
pub(super) fn init_window_gpu_surface(
    shared_gpu: &mut Option<Arc<GpuSharedContext>>,
    window: Arc<Window>,
) -> Option<WindowGpuSurface> {
    if let Some(shared) = shared_gpu.as_ref() {
        return match shared.create_window_surface(window) {
            Ok(surface) => Some(surface),
            Err(err) => {
                eprintln!("axp-browser-shell: secondary window GPU surface init failed ({err})");
                None
            }
        };
    }
    match GpuSharedContext::new_for_window(window) {
        Ok((shared, surface)) => {
            *shared_gpu = Some(shared);
            Some(surface)
        }
        Err(err) => {
            eprintln!("axp-browser-shell: GPU compositor unavailable ({err})");
            None
        }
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

/// Enqueue `state.settings` to the off-UI-thread [`SettingsWriter`] (zero UI-thread file I/O).
pub(super) fn persist_shell_settings_async(state: &ShellState, writer: Option<&SettingsWriter>) {
    let Some(dir) = state.data_dir.as_deref() else {
        return;
    };
    if let Some(w) = writer {
        let _ = w.write(dir.to_path_buf(), state.settings.clone());
    } else {
        let _ = crate::internal_pages::enqueue_settings_write(dir, &state.settings, None);
    }
}

/// Synchronize OS window IME enabled state and physical cursor area with shell text-field focus.
pub(super) fn sync_ime_state(
    state: &ShellState,
    transform: &ViewportTransform,
    layout: Option<&ShellLayout>,
    last_ime_allowed: &mut bool,
    last_ime_area: &mut Option<(i32, i32, u32, u32)>,
    window: &Window,
) {
    let want = state.omnibox.focused
        || state.home_search.focused
        || state.command_palette.open
        || state.profile_switcher.open
        || state.find_bar.open
        || state.custom_rule_editor_focused;
    if want != *last_ime_allowed {
        *last_ime_allowed = want;
        window.set_ime_allowed(want);
    }
    if !want {
        *last_ime_area = None;
        return;
    }
    let css_rect = layout.map_or(
        crate::shell::layout::PixelRect {
            x: 16,
            y: 12,
            width: 240,
            height: 28,
        },
        |l| {
            if state.omnibox.focused && l.omnibox.width > 0 {
                l.omnibox
            } else if state.home_search.focused {
                crate::internal_pages::home_search_pill_rect(l.content).unwrap_or(l.content)
            } else {
                l.content
            }
        },
    );
    let (px, py) = transform.css_to_physical(css_rect.x as f32, css_rect.y as f32);
    let (pw, ph) = transform.css_to_physical(css_rect.width as f32, css_rect.height as f32);
    let area = (
        px.round() as i32,
        py.round() as i32,
        pw.round().max(1.0) as u32,
        ph.round().max(1.0) as u32,
    );
    if *last_ime_area != Some(area) {
        *last_ime_area = Some(area);
        window.set_ime_cursor_area(
            PhysicalPosition::new(area.0, area.1),
            PhysicalSize::new(area.2, area.3),
        );
    }
}

/// Rebuild and store the latest AccessKit [`accesskit::TreeUpdate`] keyed by OS window ID.
pub(super) fn update_a11y_snapshot(
    state: &ShellState,
    window: Option<&Arc<Window>>,
    transform: &ViewportTransform,
    out: &mut Option<(u64, accesskit::TreeUpdate)>,
) {
    let win_key = window.map_or(1_u64, |w| u64::from(w.id()));
    let tree = crate::a11y::build_chrome_a11y_tree_with_size(
        state,
        "Browsr",
        transform.width,
        transform.height,
    );
    *out = Some((win_key, tree));
}

/// Outcome of routing an IME commit string against active shell focus.
pub(super) enum ImeCommitOutcome {
    None,
    Redraw,
    PageText(String),
}

/// Apply an IME commit string to the active chrome input or signal page text delivery.
pub(super) fn apply_ime_commit(state: &mut ShellState, text: String) -> ImeCommitOutcome {
    if text.is_empty() {
        return ImeCommitOutcome::None;
    }
    if state.command_palette.open {
        state.command_palette.query.push_str(&text);
        state.command_palette.selected_index = 0;
        ImeCommitOutcome::Redraw
    } else if state.profile_switcher.open {
        let mut q = state.profile_switcher.query.clone();
        q.push_str(&text);
        state.set_profile_switcher_query(q);
        ImeCommitOutcome::Redraw
    } else if state.find_bar.open {
        let mut q = state.find_bar.query.clone();
        q.push_str(&text);
        state.set_find_query(q);
        ImeCommitOutcome::Redraw
    } else if state.home_search.focused {
        state.home_search.input.insert_text(&text);
        ImeCommitOutcome::Redraw
    } else if state.omnibox.focused {
        if state.omnibox.input.text() != state.omnibox.text {
            state.omnibox.input.set_text(state.omnibox.text.clone());
        }
        state.omnibox.input.insert_text(&text);
        state.omnibox.text = state.omnibox.input.text().to_owned();
        ImeCommitOutcome::Redraw
    } else {
        ImeCommitOutcome::PageText(text)
    }
}

/// Apply `Ime::Preedit` / `Ime::Disabled` events to shell omnibox state.
pub(super) fn apply_ime_preedit(
    state: &mut ShellState,
    ime_preedit_active: &mut bool,
    preedit: Option<String>,
) -> bool {
    *ime_preedit_active = preedit.as_deref().is_some_and(|s| !s.is_empty());
    if state.home_search.focused {
        match preedit {
            Some(text) => state.home_search.input.set_preedit(Some(text)),
            None => state.home_search.input.clear_preedit(),
        }
        return true;
    }
    if state.omnibox.focused {
        match preedit {
            Some(text) => state.omnibox.input.set_preedit(Some(text)),
            None => state.omnibox.input.clear_preedit(),
        }
        return true;
    }
    false
}

/// Dispatch a pressed/released mouse button inside the content pane.
#[allow(clippy::too_many_arguments)]
pub(super) fn dispatch_content_pane_button(
    state: &mut ShellState,
    transform: &ViewportTransform,
    last_pointer_phys: (f64, f64),
    last_layout: Option<&ShellLayout>,
    hit_map: &FrameHitMap,
    active_dialog_request: &mut Option<u64>,
    active_dialog_kind: &mut Option<PendingFileDialogKind>,
    next_dialog_request_id: &mut u64,
    event_loop_proxy: Option<
        &winit::event_loop::EventLoopProxy<crate::sideband_bridge::ShellUserEvent>,
    >,
    parent_window: Option<&Window>,
    dialog_cancellation: &Arc<FileDialogCancellation>,
    pending_commands: &mut PendingCommandTracker,
    host_revision: u64,
    pending_inputs: &mut Vec<axp_browser_present::ViewerInputEvent>,
    button_state: winit::event::ElementState,
    button: winit::event::MouseButton,
    local_x: f32,
    local_y: f32,
) -> (bool, Vec<axp_browser_proto::ShellControlCommand>) {
    let on_internal = state
        .active_tab()
        .is_some_and(|t| crate::internal_pages::is_internal_url(&t.url));
    let (mut redraw, mut commands) = (false, Vec::new());
    if button_state == winit::event::ElementState::Pressed
        && button == winit::event::MouseButton::Left
    {
        let (cx, cy) =
            transform.physical_to_css(last_pointer_phys.0 as f32, last_pointer_phys.1 as f32);
        let outcome = crate::app_events::apply_content_left_press(
            state,
            on_internal,
            last_layout.map(|l| l.content),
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
        redraw = outcome.redraw;
        commands = outcome.commands;
    }
    if !on_internal {
        let (x, y) = (
            crate::app_events::css_coord_u32(local_x),
            crate::app_events::css_coord_u32(local_y),
        );
        let code = crate::app_events::mouse_button_code(button);
        let ev = match button_state {
            winit::event::ElementState::Pressed => {
                axp_browser_present::ViewerInputEvent::PointerDown { x, y, button: code }
            }
            winit::event::ElementState::Released => {
                axp_browser_present::ViewerInputEvent::PointerUp { x, y, button: code }
            }
        };
        pending_inputs.push(ev);
    }
    (redraw, commands)
}
