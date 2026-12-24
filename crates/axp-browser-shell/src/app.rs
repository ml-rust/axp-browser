//! Cross-OS `winit` application handler and event loop launcher for the desktop shell.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use axp_browser_present::{ViewerInputEvent, ViewportTransform};
use axp_browser_proto::ShellControlCommand;
use winit::application::ApplicationHandler;
use winit::event::{ElementState, Ime, KeyEvent, MouseButton, MouseScrollDelta, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop, EventLoopProxy};
use winit::keyboard::ModifiersState;
use winit::window::{Theme, Window, WindowId};

use crate::app_events::{
    OverlayClickOutcome, UserEventOutcome, apply_user_event, compute_viewport_size, css_coord_u32,
    is_profile_dismiss_hit, scroll_delta_to_pixels, take_overlay_bar_click,
};
use crate::app_input::{
    ChromeClickOutcome, ContextMenuPointerOutcome, apply_chrome_left_click, apply_chrome_wheel,
    apply_command_palette_key, apply_context_menu_key, apply_context_menu_pointer,
    apply_escape_dismiss, apply_find_bar_key, apply_internal_editor_key, apply_modal_dialog_key,
    apply_popover_key, apply_primary_shortcut, apply_profile_switcher_key, is_new_window_shortcut,
    save_page_dialog_request, translate_page_key,
};
pub use crate::app_windows::ShellLaunchConfig;
use crate::app_windows::{
    FrameCompositeIo, ImeCommitOutcome, MAX_SECONDARY_WINDOWS, apply_ime_commit, apply_ime_preedit,
    build_browsr_window_attributes, close_secondary_window, composite_and_upload_frame,
    create_secondary_window, dispatch_content_pane_button, persist_shell_settings,
    resolved_control_endpoint, resolved_sideband_endpoint, sync_ime_allowed_flag,
    update_a11y_snapshot,
};
use crate::control::ControlSender;
use crate::error::ShellError;
use crate::file_dialog::{
    FileDialogBackend, OsFileDialogBackend, build_fallback_page_html, write_saved_page_atomic,
};
use crate::gpu::GpuCompositor;
use crate::interaction::UiInteractionState;
use crate::model::ShellState;
use crate::omnibox::{OmniboxKeyOutcome, handle_omnibox_key};
use crate::rendr_bridge::RendrShellCompositor;
use crate::shell::layout::{ShellHitTarget, ShellLayout, hit_test_shell};
use crate::sideband_bridge::{ShellUserEvent, SidebandBridgeHandle};
use crate::window_manager::{ShellWindowId, WindowManager};

/// Cross-OS `winit` `ApplicationHandler` owning shell state, window, and GPU compositor.
pub struct ShellApp {
    config: ShellLaunchConfig,
    /// In-memory desktop shell state (`Profile -> Workspace -> Tab`).
    pub state: ShellState,
    window_manager: WindowManager,
    file_dialog: Box<dyn FileDialogBackend>,
    window: Option<Arc<Window>>,
    secondary_windows: HashMap<WindowId, (ShellWindowId, Arc<Window>)>,
    compositor: Option<GpuCompositor>,
    rendr_compositor: Option<RendrShellCompositor>,
    event_loop_proxy: Option<EventLoopProxy<ShellUserEvent>>,
    sideband: Option<SidebandBridgeHandle>,
    control_sender: Option<ControlSender>,
    modifiers: ModifiersState,
    transform: ViewportTransform,
    last_pointer_phys: (f64, f64),
    latest_web_frame: Option<(u32, u32, Vec<u8>)>,
    cached_chrome: Option<(u32, u32, Vec<u8>)>,
    web_pane_generation: u64,
    last_uploaded_generation: Option<u64>,
    last_layout: Option<ShellLayout>,
    chrome_dirty: bool,
    last_upload_skipped: bool,
    interaction: UiInteractionState,
    system_dark: bool,
    ime_preedit_active: bool,
    last_ime_allowed: bool,
    last_a11y_tree: Option<(u64, accesskit::TreeUpdate)>,
    pending_inputs: Vec<ViewerInputEvent>,
    next_dialog_request_id: u64,
    init_error: Option<ShellError>,
}

impl ShellApp {
    /// Construct a new [`ShellApp`] from `config`.
    #[must_use]
    pub fn new(config: ShellLaunchConfig) -> Self {
        let host_backed = config.sideband_socket.is_some()
            || config.sideband_endpoint.is_some()
            || config.control_socket.is_some()
            || config.control_endpoint.is_some();
        let mut state = if host_backed {
            ShellState::new_host_backed_for_profile(&config.profile)
        } else {
            ShellState::new(&config.profile, config.initial_url.as_deref())
        };
        state.data_dir = config.data_dir.clone();
        if host_backed && let Some(url) = &config.initial_url {
            state.reconcile_host_tabs(&[(1, "Loading".to_owned(), url.clone())], Some(1));
        }
        let mut window_manager = WindowManager::new();
        window_manager.create_window(&config.profile, config.initial_url.as_deref());
        let interaction = UiInteractionState::settled_for(&state);
        let transform = ViewportTransform {
            viewport_revision: 1,
            scale: 1.0,
            scroll_x: 0.0,
            scroll_y: 0.0,
            width: config.width,
            height: config.height,
        };
        Self {
            config,
            state,
            window_manager,
            file_dialog: Box::new(OsFileDialogBackend),
            window: None,
            secondary_windows: HashMap::new(),
            compositor: None,
            rendr_compositor: None,
            event_loop_proxy: None,
            sideband: None,
            control_sender: None,
            modifiers: ModifiersState::empty(),
            transform,
            last_pointer_phys: (0.0, 0.0),
            latest_web_frame: None,
            cached_chrome: None,
            web_pane_generation: 0,
            last_uploaded_generation: None,
            last_layout: None,
            chrome_dirty: true,
            last_upload_skipped: false,
            interaction,
            system_dark: true,
            ime_preedit_active: false,
            last_ime_allowed: false,
            last_a11y_tree: None,
            pending_inputs: Vec::new(),
            next_dialog_request_id: 1,
            init_error: None,
        }
    }

    /// Borrow the latest AccessKit [`accesskit::TreeUpdate`] built from chrome state.
    #[must_use]
    pub fn latest_a11y_tree(&self) -> Option<(u64, &accesskit::TreeUpdate)> {
        self.last_a11y_tree.as_ref().map(|(id, tree)| (*id, tree))
    }

    /// Replace the active [`FileDialogBackend`] (used by tests to inject mocks).
    pub fn set_file_dialog_backend(&mut self, backend: Box<dyn FileDialogBackend>) {
        self.file_dialog = backend;
    }

    /// Borrow the multi-window [`WindowManager`].
    #[must_use]
    pub fn window_manager(&self) -> &WindowManager {
        &self.window_manager
    }

    /// Open a new independent window entry in [`WindowManager`] for the active profile.
    pub fn open_new_window(&mut self) -> ShellWindowId {
        let profile = self.state.active_profile_id.clone();
        self.window_manager.create_window(&profile, None)
    }

    /// Present the save-page file picker and atomically persist the active page snapshot.
    pub fn trigger_save_page_dialog(&mut self) -> Result<Option<PathBuf>, ShellError> {
        let req = save_page_dialog_request();
        let Some(path) = self.file_dialog.pick(&req)? else {
            return Ok(None);
        };
        let (title, url) = self
            .state
            .active_tab()
            .map(|tab| (tab.title.as_str(), tab.url.as_str()))
            .unwrap_or(("Saved Page", "about:blank"));
        let html = build_fallback_page_html(title, url);
        write_saved_page_atomic(&path, html.as_bytes())?;
        Ok(Some(path))
    }

    /// Return `true` when the most recent `composite_and_upload` skipped `upload_damage`.
    #[must_use]
    pub fn last_upload_skipped(&self) -> bool {
        self.last_upload_skipped
    }

    /// Run a frame composite check, skipping rasterization and upload when nothing is dirty.
    pub fn composite_and_upload(&mut self) -> Result<(), ShellError> {
        let web_pane_only = !self.chrome_dirty
            && self.last_layout.is_some()
            && self.last_uploaded_generation != Some(self.web_pane_generation);
        let can_skip = !self.chrome_dirty
            && self.last_layout.is_some()
            && self.last_uploaded_generation == Some(self.web_pane_generation);
        if can_skip {
            self.last_upload_skipped = true;
            return Ok(());
        }
        let mut frame_io = FrameCompositeIo {
            state: &mut self.state,
            interaction: &self.interaction,
            transform: &self.transform,
            system_dark: self.system_dark,
            latest_web_frame: self.latest_web_frame.as_ref(),
            cached_chrome: &mut self.cached_chrome,
            last_layout: &mut self.last_layout,
            rendr_compositor: &mut self.rendr_compositor,
            compositor: self.compositor.as_mut(),
            web_pane_generation: self.web_pane_generation,
            web_pane_only,
        };
        composite_and_upload_frame(&mut frame_io)?;
        self.chrome_dirty = false;
        self.last_uploaded_generation = Some(self.web_pane_generation);
        self.last_upload_skipped = false;
        Ok(())
    }

    /// Attach an [`EventLoopProxy`] used to receive frames from a background sideband bridge.
    pub fn set_event_loop_proxy(&mut self, proxy: EventLoopProxy<ShellUserEvent>) {
        self.event_loop_proxy = Some(proxy);
    }

    /// Drain queued [`ViewerInputEvent`] items translated from window events.
    pub fn drain_inputs(&mut self) -> Vec<ViewerInputEvent> {
        std::mem::take(&mut self.pending_inputs)
    }

    /// Return and clear any fatal initialization error captured inside event callbacks.
    pub fn take_init_error(&mut self) -> Option<ShellError> {
        self.init_error.take()
    }

    fn flush_inputs_to_sideband(&mut self) {
        for cmd in self.state.drain_control_commands() {
            self.send_control_command(cmd);
        }
        let Some(bridge) = self.sideband.as_ref() else {
            return;
        };
        for ev in self.pending_inputs.drain(..) {
            let _ = bridge.send_input(ev);
        }
    }

    fn spawn_sideband_if_configured(&mut self) {
        if self.sideband.is_some() {
            return;
        }
        let (Some(endpoint), Some(token), Some(proxy)) = (
            resolved_sideband_endpoint(&self.config),
            self.config.surface_token.clone(),
            self.event_loop_proxy.clone(),
        ) else {
            return;
        };
        match SidebandBridgeHandle::spawn_endpoint(endpoint, token, proxy) {
            Ok(handle) => self.sideband = Some(handle),
            Err(err) => self.init_error = Some(err),
        }
    }

    fn update_viewport_size(&mut self, phys_width: u32, phys_height: u32) {
        let (w, h) = compute_viewport_size(phys_width, phys_height, self.transform.scale);
        self.transform.width = w;
        self.transform.height = h;
        self.transform.viewport_revision = self.transform.viewport_revision.saturating_add(1);
        self.web_pane_generation = self.web_pane_generation.wrapping_add(1);
        self.state.context_menu.viewport = Some((w, h));
    }

    fn hit_test_pointer(&self, phys_x: f64, phys_y: f64) -> Option<ShellHitTarget> {
        let layout = self.last_layout.as_ref()?;
        let (cx, cy) = self.transform.physical_to_css(phys_x as f32, phys_y as f32);
        Some(hit_test_shell(layout, cx, cy))
    }

    fn handle_key_event(&mut self, event_loop: &ActiveEventLoop, event: &KeyEvent) {
        if self.ime_preedit_active {
            return;
        }
        if event.state == ElementState::Pressed && self.state.modal_dialog.is_open() {
            if apply_modal_dialog_key(&mut self.state, self.modifiers, event) {
                self.request_redraw_with_chrome();
            }
            return;
        }
        if event.state == ElementState::Pressed && self.state.popovers.is_open() {
            if apply_popover_key(&mut self.state, event) {
                self.request_redraw_with_chrome();
            }
            return;
        }
        if is_new_window_shortcut(self.modifiers, event) {
            if self.secondary_windows.len() >= MAX_SECONDARY_WINDOWS {
                self.init_error = Some(ShellError::WindowInit(format!(
                    "secondary window limit reached (max {MAX_SECONDARY_WINDOWS})"
                )));
                self.request_redraw_with_chrome();
                return;
            }
            let sw_id = self.open_new_window();
            if let Err(err) = create_secondary_window(
                event_loop,
                sw_id,
                self.config.width,
                self.config.height,
                &mut self.secondary_windows,
            ) {
                self.window_manager.close_window(sw_id);
                self.init_error = Some(err);
            }
            self.request_redraw_with_chrome();
            return;
        }
        if apply_primary_shortcut(&mut self.state, self.modifiers, event) {
            self.request_redraw_with_chrome();
            return;
        }
        if event.state != ElementState::Pressed {
            return;
        }
        if matches!(
            event.logical_key,
            winit::keyboard::Key::Named(winit::keyboard::NamedKey::Escape)
        ) && apply_escape_dismiss(&mut self.state)
        {
            self.request_redraw_with_chrome();
            return;
        }
        if apply_context_menu_key(&mut self.state, event) {
            self.request_redraw_with_chrome();
            return;
        }
        if self.state.command_palette.open && apply_command_palette_key(&mut self.state, event) {
            self.request_redraw_with_chrome();
            return;
        }
        if self.state.profile_switcher.open {
            if apply_profile_switcher_key(&mut self.state, event) {
                self.request_redraw_with_chrome();
            }
            return;
        }
        if self.state.custom_rule_editor_focused {
            if apply_internal_editor_key(&mut self.state, event) {
                self.request_redraw_with_chrome();
            }
            return;
        }
        if self.state.find_bar.open {
            if apply_find_bar_key(&mut self.state, self.modifiers, event) {
                self.request_redraw_with_chrome();
            }
            return;
        }
        if self.state.omnibox.focused {
            match handle_omnibox_key(&mut self.state, self.modifiers, event) {
                OmniboxKeyOutcome::None => {}
                OmniboxKeyOutcome::Redraw => self.request_redraw_with_chrome(),
                OmniboxKeyOutcome::Navigate { tab_id, url } => {
                    self.send_control_command(ShellControlCommand::Navigate { tab_id, url });
                    self.request_redraw_with_chrome();
                }
            }
            return;
        }
        translate_page_key(event, &mut self.pending_inputs);
    }

    fn request_redraw_with_chrome(&mut self) {
        self.chrome_dirty = true;
        self.interaction.sync_from_state(&self.state);
        sync_ime_allowed_flag(
            &self.state,
            &mut self.last_ime_allowed,
            self.window.as_ref(),
        );
        update_a11y_snapshot(
            &self.state,
            self.window.as_ref(),
            &self.transform,
            &mut self.last_a11y_tree,
        );
        if let Err(err) = self.composite_and_upload() {
            self.init_error = Some(err);
        }
        if let Some(win) = &self.window {
            win.request_redraw();
        }
    }

    fn handle_pointer_button(&mut self, state: ElementState, button: MouseButton) {
        let Some(hit) = self.hit_test_pointer(self.last_pointer_phys.0, self.last_pointer_phys.1)
        else {
            return;
        };
        let is_left_press = state == ElementState::Pressed && button == MouseButton::Left;
        let is_right_press = state == ElementState::Pressed && button == MouseButton::Right;
        let (cx, cy) = self.transform.physical_to_css(
            self.last_pointer_phys.0 as f32,
            self.last_pointer_phys.1 as f32,
        );
        let was_devtools_open = self.state.devtools.open;
        match apply_context_menu_pointer(&mut self.state, cx, cy, is_right_press, is_left_press) {
            ContextMenuPointerOutcome::Ignored => {}
            ContextMenuPointerOutcome::Redraw => {
                if self.state.devtools.open != was_devtools_open {
                    self.send_control_command(ShellControlCommand::SetDevToolsOpen {
                        open: self.state.devtools.open,
                    });
                }
                self.request_redraw_with_chrome();
                return;
            }
            ContextMenuPointerOutcome::SavePage => {
                if let Err(err) = self.trigger_save_page_dialog() {
                    self.init_error = Some(err);
                }
                self.request_redraw_with_chrome();
                return;
            }
            ContextMenuPointerOutcome::Command(cmd) => {
                self.send_control_command(cmd);
                self.request_redraw_with_chrome();
                return;
            }
        }
        if is_left_press && self.state.profile_switcher.open && is_profile_dismiss_hit(&hit) {
            self.state.toggle_profile_switcher();
            self.request_redraw_with_chrome();
            return;
        }
        if is_left_press {
            let top_y = self
                .last_layout
                .as_ref()
                .map_or(0.0, |l| l.content.y as f32);
            if let OverlayClickOutcome::Handled(maybe_cmd) =
                take_overlay_bar_click(&mut self.state, self.transform.width, top_y, cx, cy)
            {
                if let Some(cmd) = maybe_cmd {
                    self.send_control_command(cmd);
                }
                self.request_redraw_with_chrome();
                return;
            }
        }
        if let ShellHitTarget::ContentPane {
            local_x, local_y, ..
        } = hit
        {
            self.handle_content_pane_button(state, button, local_x, local_y);
            return;
        }
        if is_left_press {
            match apply_chrome_left_click(&mut self.state, hit) {
                ChromeClickOutcome::None => {}
                ChromeClickOutcome::Redraw => self.request_redraw_with_chrome(),
                ChromeClickOutcome::Takeover {
                    tab_id,
                    agent_active,
                } => {
                    let cmd = if agent_active {
                        ShellControlCommand::ResumeAgent { tab_id }
                    } else {
                        ShellControlCommand::TakeOver { tab_id }
                    };
                    self.send_control_command(cmd);
                    self.request_redraw_with_chrome();
                }
            }
        }
    }

    fn handle_content_pane_button(
        &mut self,
        state: ElementState,
        button: MouseButton,
        local_x: f32,
        local_y: f32,
    ) {
        let (redraw, cmd) = dispatch_content_pane_button(
            &mut self.state,
            &self.transform,
            self.last_pointer_phys,
            self.last_layout.as_ref(),
            &mut self.interaction.active_dialog_request,
            &mut self.next_dialog_request_id,
            self.event_loop_proxy.as_ref(),
            &mut self.pending_inputs,
            state,
            button,
            local_x,
            local_y,
        );
        if let Some(cmd) = cmd {
            self.send_control_command(cmd);
        }
        if redraw {
            self.request_redraw_with_chrome();
        }
    }

    fn send_control_command(&mut self, command: ShellControlCommand) {
        if self.control_sender.is_none() {
            let (Some(endpoint), Some(token)) = (
                resolved_control_endpoint(&self.config),
                self.config.control_token.clone(),
            ) else {
                return;
            };
            self.control_sender = ControlSender::spawn(endpoint, token);
        }
        if let Some(sender) = self.control_sender.as_ref() {
            sender.send(command);
        }
    }

    fn handle_wheel(&mut self, delta: MouseScrollDelta) {
        let (cx, cy) = self.transform.physical_to_css(
            self.last_pointer_phys.0 as f32,
            self.last_pointer_phys.1 as f32,
        );
        if apply_chrome_wheel(&mut self.state, self.last_layout.as_ref(), cx, cy, delta) {
            self.request_redraw_with_chrome();
            return;
        }
        let (dx, dy) = scroll_delta_to_pixels(delta, self.transform.scale);
        self.pending_inputs.push(ViewerInputEvent::Wheel { dx, dy });
    }

    fn handle_resize(&mut self, event_loop: &ActiveEventLoop, width: u32, height: u32) {
        self.chrome_dirty = true;
        self.update_viewport_size(width, height);
        if let Some(comp) = self.compositor.as_mut() {
            comp.resize(width, height);
        }
        self.redraw_or_exit(event_loop);
    }

    fn handle_scale_factor_changed(&mut self, event_loop: &ActiveEventLoop, scale_factor: f64) {
        self.chrome_dirty = true;
        let s = scale_factor as f32;
        if s.is_finite() && s > 0.0 {
            self.transform.scale = s;
        }
        if let Some(size) = self.window.as_ref().map(|win| win.inner_size()) {
            self.update_viewport_size(size.width, size.height);
        } else {
            self.transform.viewport_revision = self.transform.viewport_revision.saturating_add(1);
        }
        self.redraw_or_exit(event_loop);
    }

    fn redraw_or_exit(&mut self, event_loop: &ActiveEventLoop) {
        if let Err(err) = self.composite_and_upload() {
            self.init_error = Some(err);
            event_loop.exit();
            return;
        }
        if let Some(win) = &self.window {
            win.request_redraw();
        }
    }
    fn handle_redraw_requested(&mut self, event_loop: &ActiveEventLoop) {
        let animating = self.interaction.step(Instant::now());
        if animating {
            self.chrome_dirty = true;
        }
        let frame_dirty = self.last_uploaded_generation != Some(self.web_pane_generation);
        if (self.last_layout.is_none() || animating || self.chrome_dirty || frame_dirty)
            && let Err(err) = self.composite_and_upload()
        {
            self.init_error = Some(err);
            event_loop.exit();
            return;
        }
        if let Some(comp) = self.compositor.as_mut()
            && let Err(err) = comp.render()
        {
            self.init_error = Some(err);
            event_loop.exit();
        }
    }
}

impl ApplicationHandler<ShellUserEvent> for ShellApp {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.window.is_some() {
            return;
        }
        let attrs = build_browsr_window_attributes(self.config.width, self.config.height);
        let window = match event_loop.create_window(attrs) {
            Ok(w) => Arc::new(w),
            Err(err) => {
                self.init_error = Some(ShellError::WindowInit(err.to_string()));
                event_loop.exit();
                return;
            }
        };
        let scale = window.scale_factor() as f32;
        if scale.is_finite() && scale > 0.0 {
            self.transform.scale = scale;
        }
        self.system_dark = window.theme() != Some(Theme::Light);
        match GpuCompositor::new(Arc::clone(&window)) {
            Ok(comp) => {
                self.compositor = Some(comp);
                if let Err(err) = self.composite_and_upload() {
                    self.init_error = Some(err);
                    event_loop.exit();
                    return;
                }
                window.request_redraw();
                self.window = Some(window);
                self.spawn_sideband_if_configured();
                if self.init_error.is_some() {
                    event_loop.exit();
                }
            }
            Err(err) => {
                self.init_error = Some(err);
                event_loop.exit();
            }
        }
    }

    fn user_event(&mut self, event_loop: &ActiveEventLoop, event: ShellUserEvent) {
        match apply_user_event(
            event,
            &mut self.latest_web_frame,
            &mut self.web_pane_generation,
            &mut self.state,
            self.last_layout.is_some(),
            &mut self.chrome_dirty,
            &mut self.interaction.active_dialog_request,
        ) {
            UserEventOutcome::None => {}
            UserEventOutcome::CompositeAndRedraw => {
                if let Some(win) = &self.window {
                    win.request_redraw();
                }
            }
            UserEventOutcome::SettingsChangedAndRedraw => {
                persist_shell_settings(&self.state);
                self.redraw_or_exit(event_loop);
            }
            UserEventOutcome::Disconnected => self.sideband = None,
        }
    }

    fn window_event(
        &mut self,
        event_loop: &ActiveEventLoop,
        window_id: WindowId,
        event: WindowEvent,
    ) {
        match event {
            WindowEvent::CloseRequested => {
                if close_secondary_window(
                    window_id,
                    &mut self.secondary_windows,
                    &mut self.window_manager,
                ) {
                    return;
                }
                self.sideband = None;
                self.control_sender = None;
                event_loop.exit();
            }
            WindowEvent::Resized(size) => {
                self.handle_resize(event_loop, size.width, size.height);
            }
            WindowEvent::ScaleFactorChanged { scale_factor, .. } => {
                self.handle_scale_factor_changed(event_loop, scale_factor);
            }
            WindowEvent::ThemeChanged(theme) => {
                self.system_dark = theme == Theme::Dark;
                self.chrome_dirty = true;
                self.request_redraw_with_chrome();
            }
            WindowEvent::ModifiersChanged(mods) => {
                self.modifiers = mods.state();
            }
            WindowEvent::CursorMoved { position, .. } => {
                self.last_pointer_phys = (position.x, position.y);
                let hit = self.hit_test_pointer(position.x, position.y);
                if self.interaction.update_hover(hit.as_ref()) {
                    self.request_redraw_with_chrome();
                }
                if let Some(ShellHitTarget::ContentPane {
                    local_x, local_y, ..
                }) = hit
                {
                    self.pending_inputs.push(ViewerInputEvent::PointerMove {
                        x: css_coord_u32(local_x),
                        y: css_coord_u32(local_y),
                    });
                    self.flush_inputs_to_sideband();
                }
            }
            WindowEvent::MouseInput { state, button, .. } => {
                let hit = self.hit_test_pointer(self.last_pointer_phys.0, self.last_pointer_phys.1);
                if self
                    .interaction
                    .update_press(hit.as_ref(), state == ElementState::Pressed)
                {
                    self.request_redraw_with_chrome();
                }
                self.handle_pointer_button(state, button);
                self.flush_inputs_to_sideband();
            }
            WindowEvent::MouseWheel { delta, .. } => {
                self.handle_wheel(delta);
                self.flush_inputs_to_sideband();
            }
            WindowEvent::KeyboardInput { event, .. } => {
                self.handle_key_event(event_loop, &event);
                self.flush_inputs_to_sideband();
            }
            WindowEvent::Ime(Ime::Preedit(text, _)) => {
                if apply_ime_preedit(&mut self.state, &mut self.ime_preedit_active, Some(text)) {
                    self.request_redraw_with_chrome();
                }
            }
            WindowEvent::Ime(Ime::Disabled) => {
                if apply_ime_preedit(&mut self.state, &mut self.ime_preedit_active, None) {
                    self.request_redraw_with_chrome();
                }
            }
            WindowEvent::Ime(Ime::Commit(text)) => {
                self.ime_preedit_active = false;
                match apply_ime_commit(&mut self.state, text) {
                    ImeCommitOutcome::None => {}
                    ImeCommitOutcome::Redraw => self.request_redraw_with_chrome(),
                    ImeCommitOutcome::PageText(text) => {
                        self.pending_inputs
                            .push(ViewerInputEvent::TextInput { text });
                        self.flush_inputs_to_sideband();
                    }
                }
            }
            WindowEvent::RedrawRequested => self.handle_redraw_requested(event_loop),
            _ => {}
        }
    }

    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        if self.interaction.is_animating() {
            event_loop.set_control_flow(ControlFlow::WaitUntil(
                Instant::now() + Duration::from_millis(16),
            ));
            if let Some(win) = &self.window {
                win.request_redraw();
            }
        } else {
            event_loop.set_control_flow(ControlFlow::Wait);
        }
    }
}

/// Launch the cross-OS desktop shell window and run its event loop until closed.
pub fn run_desktop_shell(config: ShellLaunchConfig) -> Result<(), ShellError> {
    let event_loop = EventLoop::<ShellUserEvent>::with_user_event()
        .build()
        .map_err(|err| ShellError::WindowInit(err.to_string()))?;
    event_loop.set_control_flow(ControlFlow::Wait);
    let proxy = event_loop.create_proxy();
    let mut app = ShellApp::new(config);
    app.set_event_loop_proxy(proxy);
    event_loop
        .run_app(&mut app)
        .map_err(|err| ShellError::WindowInit(err.to_string()))?;
    if let Some(err) = app.take_init_error() {
        return Err(err);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn launch_config_debug_redacts_tokens() {
        let cfg = ShellLaunchConfig {
            surface_token: Some("secret-surface".to_owned()),
            control_token: Some("secret-control".to_owned()),
            ..ShellLaunchConfig::default()
        };
        let dbg = format!("{cfg:?}");
        assert!(!dbg.contains("secret-surface"));
        assert!(!dbg.contains("secret-control"));
        assert!(dbg.contains("[REDACTED]"));
    }
}
