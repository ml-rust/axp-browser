//! Per-window [`WindowCtx`], [`DirtyFlags`], hidden-first cross-OS window creation,
//! display-refresh pacing, IME cursor sync, and off-UI-thread settings persistence helpers.

use std::fmt;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use axp_browser_present::{DamageRect, ViewportTransform};
use winit::dpi::{LogicalSize, PhysicalPosition, PhysicalSize};
use winit::window::{CursorIcon, Theme, Window, WindowAttributes};

use crate::control::ControlEndpoint;
use crate::error::ShellError;
use crate::file_dialog::FileDialogCancellation;
use crate::gpu::{GpuSharedContext, WindowGpuSurface};
use crate::interaction::{FrameHitMap, UiInteractionState};
use crate::model::ShellState;
use crate::settings_writer::SettingsWriter;
use crate::shell::icons::build_browsr_window_icon;
use crate::shell::layout::ShellLayout;
use crate::shell::paint::render_browser_frame_with_hit_map;
use crate::shell::vector::{clamp_scale_factor, scale_rect, scale_u32};
use crate::sideband_bridge::SidebandEndpoint;
use crate::tokens::{resolve_theme_mode, tokens_for_theme};
use crate::window_manager::ShellWindowId;

/// Maximum number of concurrent secondary OS windows permitted.
pub(super) const MAX_SECONDARY_WINDOWS: usize = 16;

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
    /// Accumulated pinch gesture scale delta while a pinch is active.
    pub pinch_delta_accum: f64,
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

/// Borrowed state required to composite and upload a shell frame without `rendr` or `cached_chrome`.
pub(super) struct FrameCompositeIo<'a> {
    pub(super) state: &'a mut ShellState,
    pub(super) interaction: &'a mut UiInteractionState,
    pub(super) transform: &'a ViewportTransform,
    pub(super) layout_revision: u64,
    pub(super) system_dark: bool,
    pub(super) latest_web_frame: Option<(u32, u32, &'a [u8])>,
    pub(super) last_layout: &'a mut Option<ShellLayout>,
    pub(super) gpu: Option<&'a mut WindowGpuSurface>,
    pub(super) web_pane_only: bool,
}

/// Render dirty chrome/internal pages, populate `FrameHitMap`, and upload to `WindowGpuSurface`.
pub(super) fn composite_and_upload_frame(
    io: &mut FrameCompositeIo<'_>,
) -> Result<bool, ShellError> {
    let logical_w = io.transform.width.max(1);
    let logical_h = io.transform.height.max(1);
    let scale = clamp_scale_factor(io.transform.scale);
    let phys_w = scale_u32(logical_w, scale).max(1);
    let phys_h = scale_u32(logical_h, scale).max(1);
    io.state.context_menu.viewport = Some((logical_w, logical_h));

    let effective_theme = resolve_theme_mode(io.state.theme_mode, io.system_dark);
    let tokens = tokens_for_theme(effective_theme);
    if let Some(gpu) = io.gpu.as_mut() {
        gpu.set_clear_color_srgb([tokens.shell[0], tokens.shell[1], tokens.shell[2]]);
    }

    let mut internal_hit_map = FrameHitMap::new();
    internal_hit_map.invalidate(io.layout_revision);

    let saved_theme = io.state.theme_mode;
    io.state.theme_mode = effective_theme;
    let (layout, rgba) = render_browser_frame_with_hit_map(
        io.state,
        io.interaction,
        phys_w,
        phys_h,
        scale,
        io.latest_web_frame,
        Some(&mut internal_hit_map),
    )?;
    io.state.theme_mode = saved_theme;

    let mut next_hit_map = FrameHitMap::new();
    next_hit_map.populate_from_layout(&layout, io.state, io.layout_revision);
    next_hit_map.entries.extend(internal_hit_map.entries);
    let titlebar = (layout.omnibox.height > 0).then_some(layout.omnibox);
    next_hit_map.populate_csd_edges(layout.window_w, layout.window_h, 6, titlebar);
    io.interaction.hit_map = next_hit_map;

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
    if let Some(gpu) = io.gpu.as_mut() {
        gpu.upload_damage(phys_w, phys_h, &rgba, damage)?;
    }
    Ok(true)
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
    active_dialog_request: &mut Option<u64>,
    next_dialog_request_id: &mut u64,
    event_loop_proxy: Option<
        &winit::event_loop::EventLoopProxy<crate::sideband_bridge::ShellUserEvent>,
    >,
    parent_window: Option<&Window>,
    dialog_cancellation: &Arc<FileDialogCancellation>,
    host_revision: u64,
    pending_inputs: &mut Vec<axp_browser_present::ViewerInputEvent>,
    button_state: winit::event::ElementState,
    button: winit::event::MouseButton,
    local_x: f32,
    local_y: f32,
) -> (bool, Option<axp_browser_proto::ShellControlCommand>) {
    let on_internal = state
        .active_tab()
        .is_some_and(|t| crate::internal_pages::is_internal_url(&t.url));
    let (mut redraw, mut command) = (false, None);
    if button_state == winit::event::ElementState::Pressed
        && button == winit::event::MouseButton::Left
    {
        let (cx, cy) =
            transform.physical_to_css(last_pointer_phys.0 as f32, last_pointer_phys.1 as f32);
        let outcome = crate::app_events::apply_content_left_press(
            state,
            on_internal,
            last_layout.map(|l| l.content),
            cx,
            cy,
            active_dialog_request,
            next_dialog_request_id,
            event_loop_proxy,
            parent_window,
            dialog_cancellation,
            host_revision,
        );
        redraw = outcome.redraw;
        command = outcome.command;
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
    (redraw, command)
}

/// Advance springs and apply any pending physical resize on `ctx` before rendering.
pub(super) fn prepare_window_frame(state: &mut ShellState, ctx: &mut WindowCtx) {
    let animating = ctx.interaction.step(Instant::now());
    if animating {
        ctx.dirty
            .insert(DirtyFlags::CHROME.union(DirtyFlags::OVERLAY));
        if ctx.interaction.springs.scroll.is_moving() {
            state.internal_page_scroll_y =
                ctx.interaction.springs.scroll.offset_px.round().max(0.0) as u32;
        }
    }
    if let Some((pw, ph)) = ctx.pending_physical_size.take() {
        let (cw, ch) = crate::app_events::compute_viewport_size(pw, ph, ctx.transform.scale);
        ctx.transform.width = cw.max(1);
        ctx.transform.height = ch.max(1);
        ctx.transform.viewport_revision = ctx.transform.viewport_revision.saturating_add(1);
        ctx.bump_layout_revision();
        if let Some(gpu) = ctx.gpu.as_mut() {
            gpu.resize(pw, ph);
        }
    }
}

/// Render dirty layers, present via `WindowGpuSurface`, sync AccessKit if `A11Y` dirty, and sync IME.
#[allow(clippy::too_many_arguments)]
pub(super) fn render_window_frame(
    state: &mut ShellState,
    ctx: &mut WindowCtx,
    system_dark: bool,
    latest_web_frame: Option<&(u32, u32, Vec<u8>)>,
    sideband: Option<&crate::sideband_bridge::SidebandBridgeHandle>,
    last_a11y_tree: &mut Option<(u64, accesskit::TreeUpdate)>,
    render_pass_count: &mut u64,
    skipped_present_retry: &mut bool,
) -> Result<(), ShellError> {
    prepare_window_frame(state, ctx);

    #[cfg(target_os = "linux")]
    let memfd_frame =
        sideband.and_then(crate::sideband_bridge::SidebandBridgeHandle::take_latest_memfd_frame);
    #[cfg(not(target_os = "linux"))]
    let _ = sideband;
    #[cfg(target_os = "linux")]
    if let Some(ref mf) = memfd_frame {
        if let Some(dt) = mf.devtools.as_ref() {
            state.devtools.apply_snapshot((**dt).clone());
            ctx.dirty.insert(DirtyFlags::CHROME);
        }
        ctx.dirty.insert(DirtyFlags::CONTENT);
    }

    if ctx.dirty.any_visual() || ctx.last_layout.is_none() {
        let web_slice: Option<(u32, u32, &[u8])> = {
            #[cfg(target_os = "linux")]
            {
                memfd_frame
                    .as_ref()
                    .map(|f| (f.width, f.height, f.as_rgba_slice()))
                    .or_else(|| latest_web_frame.map(|(w, h, rgba)| (*w, *h, rgba.as_slice())))
            }
            #[cfg(not(target_os = "linux"))]
            {
                latest_web_frame.map(|(w, h, rgba)| (*w, *h, rgba.as_slice()))
            }
        };
        let web_pane_only = !ctx.dirty.contains(DirtyFlags::CHROME)
            && !ctx.dirty.contains(DirtyFlags::OVERLAY)
            && !ctx.dirty.contains(DirtyFlags::SURFACE_RESIZE)
            && ctx.last_layout.is_some()
            && ctx.dirty.contains(DirtyFlags::CONTENT);
        let mut frame_io = FrameCompositeIo {
            state,
            interaction: &mut ctx.interaction,
            transform: &ctx.transform,
            layout_revision: ctx.layout_revision,
            system_dark,
            latest_web_frame: web_slice,
            last_layout: &mut ctx.last_layout,
            gpu: ctx.gpu.as_mut(),
            web_pane_only,
        };
        let _ = composite_and_upload_frame(&mut frame_io)?;
        ctx.dirty.remove(
            DirtyFlags::CHROME
                .union(DirtyFlags::OVERLAY)
                .union(DirtyFlags::CONTENT)
                .union(DirtyFlags::SURFACE_RESIZE),
        );
        *render_pass_count = render_pass_count.saturating_add(1);
    }

    if let Some(gpu) = ctx.gpu.as_mut() {
        ctx.window.pre_present_notify();
        match gpu.render()? {
            crate::gpu::PresentOutcome::Presented => *skipped_present_retry = false,
            crate::gpu::PresentOutcome::PresentedSuboptimal
            | crate::gpu::PresentOutcome::NeedsReconfigure => {
                let s = ctx.window.inner_size();
                ctx.pending_physical_size = Some((s.width, s.height));
                ctx.mark_dirty_and_schedule(DirtyFlags::SURFACE_RESIZE);
            }
            crate::gpu::PresentOutcome::SkippedOccluded
            | crate::gpu::PresentOutcome::SkippedTimeout => {
                *skipped_present_retry = ctx.visible;
            }
            crate::gpu::PresentOutcome::SkippedZeroSize => {}
        }
    }

    if ctx.dirty.contains(DirtyFlags::A11Y) {
        let mut a11y_dirty = true;
        if let Some(adapter) = ctx.accesskit.as_mut() {
            crate::a11y::sync_a11y_tree_if_dirty(
                adapter,
                &mut a11y_dirty,
                state,
                "Browsr",
                ctx.transform.width,
                ctx.transform.height,
            );
        }
        update_a11y_snapshot(state, Some(&ctx.window), &ctx.transform, last_a11y_tree);
        ctx.dirty.remove(DirtyFlags::A11Y);
    }
    sync_ime_state(
        state,
        &ctx.transform,
        ctx.last_layout.as_ref(),
        &mut ctx.last_ime_allowed,
        &mut ctx.last_ime_area,
        &ctx.window,
    );
    if ctx.interaction.is_animating() && ctx.visible {
        ctx.schedule_redraw();
    }
    Ok(())
}
