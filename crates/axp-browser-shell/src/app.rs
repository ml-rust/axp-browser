//! Cross-OS `winit` application handler and event loop launcher for the desktop shell.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use axp_browser_present::{DamageRect, ViewerInputEvent, ViewportTransform};
use axp_browser_proto::ShellControlCommand;
use winit::application::ApplicationHandler;
use winit::dpi::LogicalSize;
use winit::event::{ElementState, Ime, KeyEvent, MouseButton, MouseScrollDelta, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop, EventLoopProxy};
use winit::keyboard::ModifiersState;
use winit::window::{Window, WindowId};

use crate::app_input::{
    apply_context_menu_key, apply_context_menu_pointer, apply_find_bar_key,
    apply_internal_editor_key, apply_primary_shortcut, apply_profile_switcher_key,
    translate_page_key,
};
use crate::chrome::{ChromeHitTarget, ChromeLayout, hit_test_chrome};
use crate::chrome_icons::build_browsr_window_icon;
use crate::chrome_paint::render_browser_frame_with_interaction;
use crate::control::{ControlEndpoint, ControlSender};
use crate::error::ShellError;
use crate::gpu::GpuCompositor;
use crate::interaction::UiInteractionState;
use crate::internal_pages::{
    apply_internal_action, hit_test_internal_page, is_internal_url, open_or_focus_settings,
    toggle_theme_mode,
};
use crate::model::ShellState;
use crate::omnibox::{OmniboxKeyOutcome, blur_omnibox_for_content_click, handle_omnibox_key};
use crate::rendr_bridge::RendrShellCompositor;
use crate::sideband_bridge::{ShellUserEvent, SidebandBridgeHandle, SidebandEndpoint};
use crate::tokens::tokens_for_theme;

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

/// Cross-OS `winit` `ApplicationHandler` owning shell state, window, and GPU compositor.
pub struct ShellApp {
    config: ShellLaunchConfig,
    /// In-memory desktop shell state (`Profile -> Workspace -> Tab`).
    pub state: ShellState,
    window: Option<Arc<Window>>,
    compositor: Option<GpuCompositor>,
    rendr_compositor: Option<RendrShellCompositor>,
    event_loop_proxy: Option<EventLoopProxy<ShellUserEvent>>,
    sideband: Option<SidebandBridgeHandle>,
    control_sender: Option<ControlSender>,
    modifiers: ModifiersState,
    transform: ViewportTransform,
    last_pointer_phys: (f64, f64),
    latest_web_frame: Option<(u32, u32, Vec<u8>)>,
    last_layout: Option<ChromeLayout>,
    interaction: UiInteractionState,
    pending_inputs: Vec<ViewerInputEvent>,
    init_error: Option<ShellError>,
}

impl ShellApp {
    /// Construct a new [`ShellApp`] from `config`.
    #[must_use]
    pub fn new(config: ShellLaunchConfig) -> Self {
        let state = ShellState::new(&config.profile, config.initial_url.as_deref());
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
            window: None,
            compositor: None,
            rendr_compositor: None,
            event_loop_proxy: None,
            sideband: None,
            control_sender: None,
            modifiers: ModifiersState::empty(),
            transform,
            last_pointer_phys: (0.0, 0.0),
            latest_web_frame: None,
            last_layout: None,
            interaction,
            pending_inputs: Vec::new(),
            init_error: None,
        }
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
        let Some(bridge) = self.sideband.as_ref() else {
            return;
        };
        for ev in self.pending_inputs.drain(..) {
            let _ = bridge.send_input(ev);
        }
    }

    fn resolved_sideband_endpoint(&self) -> Option<SidebandEndpoint> {
        if let Some(ep) = &self.config.sideband_endpoint {
            return Some(ep.clone());
        }
        #[cfg(target_os = "linux")]
        {
            self.config
                .sideband_socket
                .clone()
                .map(SidebandEndpoint::Unix)
        }
        #[cfg(not(target_os = "linux"))]
        {
            None
        }
    }

    fn resolved_control_endpoint(&self) -> Option<ControlEndpoint> {
        if let Some(ep) = &self.config.control_endpoint {
            return Some(ep.clone());
        }
        #[cfg(unix)]
        {
            self.config
                .control_socket
                .clone()
                .map(ControlEndpoint::Unix)
        }
        #[cfg(not(unix))]
        {
            None
        }
    }

    fn spawn_sideband_if_configured(&mut self) {
        if self.sideband.is_some() {
            return;
        }
        let (Some(endpoint), Some(token), Some(proxy)) = (
            self.resolved_sideband_endpoint(),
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
        let scale = self.transform.scale;
        if scale.is_finite() && scale > 0.0 {
            self.transform.width = (phys_width as f32 / scale).round().max(0.0) as u32;
            self.transform.height = (phys_height as f32 / scale).round().max(0.0) as u32;
        } else {
            self.transform.width = phys_width;
            self.transform.height = phys_height;
        }
        self.transform.viewport_revision = self.transform.viewport_revision.saturating_add(1);
        self.state.context_menu.viewport = Some((self.transform.width, self.transform.height));
    }

    fn hit_test_pointer(&self, phys_x: f64, phys_y: f64) -> Option<ChromeHitTarget> {
        let layout = self.last_layout.as_ref()?;
        let (cx, cy) = self.transform.physical_to_css(phys_x as f32, phys_y as f32);
        Some(hit_test_chrome(layout, cx, cy))
    }

    fn css_coord_u32(v: f32) -> u32 {
        if v.is_finite() && v > 0.0 {
            v.round() as u32
        } else {
            0
        }
    }

    fn handle_key_event(&mut self, event: &KeyEvent) {
        if apply_primary_shortcut(&mut self.state, self.modifiers, event) {
            self.request_redraw_with_chrome();
            return;
        }
        if event.state != ElementState::Pressed {
            return;
        }
        if apply_context_menu_key(&mut self.state, event) {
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
            match handle_omnibox_key(&mut self.state, event) {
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

    fn composite_and_upload(&mut self) -> Result<(), ShellError> {
        let width = self.transform.width.max(1);
        let height = self.transform.height.max(1);
        self.state.context_menu.viewport = Some((width, height));
        let web_pane = self
            .latest_web_frame
            .as_ref()
            .map(|(pw, ph, rgba)| (*pw, *ph, rgba.as_slice()));
        let (layout, rgba) = render_browser_frame_with_interaction(
            &self.state,
            &self.interaction,
            width,
            height,
            web_pane,
        )?;
        let tokens = tokens_for_theme(self.state.theme_mode);
        let rc = match self.rendr_compositor.as_mut() {
            Some(existing) => existing,
            None => self
                .rendr_compositor
                .insert(RendrShellCompositor::new(&layout, &tokens)?),
        };
        let _ = rc.sync_frame(&layout, &tokens, web_pane)?;
        self.last_layout = Some(layout);
        if let Some(comp) = self.compositor.as_mut() {
            comp.upload_damage(
                width,
                height,
                &rgba,
                DamageRect {
                    x: 0,
                    y: 0,
                    width,
                    height,
                },
            )?;
        }
        Ok(())
    }

    fn request_redraw_with_chrome(&mut self) {
        self.interaction.sync_from_state(&self.state);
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
        if apply_context_menu_pointer(&mut self.state, cx, cy, is_right_press, is_left_press) {
            self.request_redraw_with_chrome();
            return;
        }
        if is_left_press
            && self.state.profile_switcher.open
            && matches!(
                hit,
                ChromeHitTarget::ContentPane { .. }
                    | ChromeHitTarget::Omnibox
                    | ChromeHitTarget::Tab(_)
                    | ChromeHitTarget::ChromeBackground
                    | ChromeHitTarget::TakeoverBanner
            )
        {
            self.state.toggle_profile_switcher();
            self.request_redraw_with_chrome();
            return;
        }
        if let ChromeHitTarget::ContentPane {
            local_x, local_y, ..
        } = hit
        {
            self.handle_content_pane_button(state, button, local_x, local_y);
            return;
        }
        if is_left_press {
            self.dispatch_chrome_left_click(hit);
        }
    }

    fn dispatch_chrome_left_click(&mut self, hit: ChromeHitTarget) {
        match hit {
            ChromeHitTarget::Tab(tab_id) => {
                self.state.custom_rule_editor_focused = false;
                let profile_id = self.state.active_profile_id.clone();
                if let Some(ws_id) = self.state.active_workspace().map(|ws| ws.id.clone()) {
                    let _ = self.state.switch_to(&profile_id, &ws_id, Some(tab_id));
                }
                self.request_redraw_with_chrome();
            }
            ChromeHitTarget::Omnibox => {
                self.state.custom_rule_editor_focused = false;
                self.state.omnibox.focused = true;
                self.request_redraw_with_chrome();
            }
            ChromeHitTarget::ThemeToggle => {
                toggle_theme_mode(&mut self.state);
                self.request_redraw_with_chrome();
            }
            ChromeHitTarget::SettingsButton => {
                open_or_focus_settings(&mut self.state);
                self.request_redraw_with_chrome();
            }
            ChromeHitTarget::Home => {
                self.state.open_home();
                self.request_redraw_with_chrome();
            }
            ChromeHitTarget::NewTabButton => {
                self.state.open_tab("New Tab", "about:blank");
                self.request_redraw_with_chrome();
            }
            ChromeHitTarget::LayoutToggle => {
                self.state.cycle_tab_layout();
                self.request_redraw_with_chrome();
            }
            ChromeHitTarget::ProfileButton => {
                self.state.toggle_profile_switcher();
                self.request_redraw_with_chrome();
            }
            ChromeHitTarget::ProfileSwitcherItem(profile_id) => {
                if self.state.select_profile(&profile_id) {
                    self.state.custom_rule_editor_focused = false;
                    self.request_redraw_with_chrome();
                }
            }
            ChromeHitTarget::TakeoverBanner => {
                if let Some((tab_id, new_agent_active)) = self.toggle_active_tab_agent() {
                    self.send_takeover_command(tab_id, new_agent_active);
                    self.request_redraw_with_chrome();
                }
            }
            ChromeHitTarget::DevToolsTab(tab) => {
                self.state.devtools.set_active_tab(tab);
                self.request_redraw_with_chrome();
            }
            ChromeHitTarget::ContentPane { .. }
            | ChromeHitTarget::ChromeBackground
            | ChromeHitTarget::DevToolsBody => {}
        }
    }

    fn handle_content_pane_button(
        &mut self,
        state: ElementState,
        button: MouseButton,
        local_x: f32,
        local_y: f32,
    ) {
        let is_left_press = state == ElementState::Pressed && button == MouseButton::Left;
        let on_internal = self
            .state
            .active_tab()
            .is_some_and(|t| is_internal_url(&t.url));
        if is_left_press {
            let mut redraw = blur_omnibox_for_content_click(&mut self.state);
            if on_internal && let Some(content) = self.last_layout.as_ref().map(|l| l.content) {
                let (cx, cy) = self.transform.physical_to_css(
                    self.last_pointer_phys.0 as f32,
                    self.last_pointer_phys.1 as f32,
                );
                if let Some(target) = hit_test_internal_page(&self.state, content, cx, cy) {
                    redraw |= apply_internal_action(&mut self.state, target);
                } else if self.state.custom_rule_editor_focused {
                    self.state.custom_rule_editor_focused = false;
                    redraw = true;
                }
            } else if self.state.custom_rule_editor_focused {
                self.state.custom_rule_editor_focused = false;
                redraw = true;
            }
            if redraw {
                self.request_redraw_with_chrome();
            }
        }
        if on_internal {
            return;
        }
        let x = Self::css_coord_u32(local_x);
        let y = Self::css_coord_u32(local_y);
        let btn = match button {
            MouseButton::Left => 0,
            MouseButton::Middle => 1,
            MouseButton::Right => 2,
            MouseButton::Back => 3,
            MouseButton::Forward => 4,
            MouseButton::Other(n) => u8::try_from(n).unwrap_or(5),
        };
        let ev = match state {
            ElementState::Pressed => ViewerInputEvent::PointerDown { x, y, button: btn },
            ElementState::Released => ViewerInputEvent::PointerUp { x, y, button: btn },
        };
        self.pending_inputs.push(ev);
    }

    fn toggle_active_tab_agent(&mut self) -> Option<(u64, bool)> {
        let ws = self.state.active_workspace_mut()?;
        let active_id = ws.active_tab_id?;
        let tab = ws.tabs.iter_mut().find(|t| t.tab_id == active_id)?;
        tab.agent_active = !tab.agent_active;
        Some((tab.tab_id, tab.agent_active))
    }

    fn send_control_command(&mut self, command: ShellControlCommand) {
        if self.control_sender.is_none() {
            let (Some(endpoint), Some(token)) = (
                self.resolved_control_endpoint(),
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

    fn send_takeover_command(&mut self, tab_id: u64, agent_active: bool) {
        let command = if agent_active {
            ShellControlCommand::ResumeAgent { tab_id }
        } else {
            ShellControlCommand::TakeOver { tab_id }
        };
        self.send_control_command(command);
    }

    fn wheel_row_delta(delta: MouseScrollDelta) -> isize {
        match delta {
            MouseScrollDelta::LineDelta(_, ly) if ly < 0.0 => 1,
            MouseScrollDelta::LineDelta(_, ly) if ly > 0.0 => -1,
            MouseScrollDelta::PixelDelta(pos) if pos.y < 0.0 => 1,
            MouseScrollDelta::PixelDelta(pos) if pos.y > 0.0 => -1,
            _ => 0,
        }
    }

    fn handle_wheel(&mut self, delta: MouseScrollDelta) {
        let (cx, cy) = self.transform.physical_to_css(
            self.last_pointer_phys.0 as f32,
            self.last_pointer_phys.1 as f32,
        );
        if self.state.profile_switcher.open
            && let Some(popover) = self
                .last_layout
                .as_ref()
                .and_then(|l| l.profile_switcher_popover)
            && popover.contains(cx, cy)
        {
            let row_delta = Self::wheel_row_delta(delta);
            if row_delta != 0 {
                self.state.scroll_profile_switcher(row_delta);
                self.request_redraw_with_chrome();
            }
            return;
        }
        if self.state.devtools.open
            && let Some(dock) = self.last_layout.as_ref().and_then(|l| l.devtools_dock)
            && dock.contains(cx, cy)
        {
            let row_delta = Self::wheel_row_delta(delta);
            if row_delta != 0 {
                let body_h = dock.height.saturating_sub(56);
                let visible = usize::try_from((body_h / 18).max(1)).unwrap_or(1);
                self.state.devtools.scroll_rows(row_delta, visible);
                self.request_redraw_with_chrome();
            }
            return;
        }
        let (dx, dy) = match delta {
            MouseScrollDelta::LineDelta(lx, ly) => (lx * 16.0, ly * 16.0),
            MouseScrollDelta::PixelDelta(pos) => {
                let scale = self.transform.scale.max(0.01);
                (pos.x as f32 / scale, pos.y as f32 / scale)
            }
        };
        self.pending_inputs.push(ViewerInputEvent::Wheel { dx, dy });
    }

    fn handle_resize(&mut self, event_loop: &ActiveEventLoop, width: u32, height: u32) {
        self.update_viewport_size(width, height);
        if let Some(comp) = self.compositor.as_mut() {
            comp.resize(width, height);
        }
        self.redraw_or_exit(event_loop);
    }

    fn handle_scale_factor_changed(&mut self, event_loop: &ActiveEventLoop, scale_factor: f64) {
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
}

impl ApplicationHandler<ShellUserEvent> for ShellApp {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.window.is_some() {
            return;
        }
        let attrs = Window::default_attributes()
            .with_title("Browsr")
            .with_window_icon(build_browsr_window_icon())
            .with_inner_size(LogicalSize::new(
                f64::from(self.config.width),
                f64::from(self.config.height),
            ));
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
        match event {
            ShellUserEvent::Frame {
                width,
                height,
                damage: _,
                rgba,
                devtools,
            } => {
                self.latest_web_frame = Some((width, height, rgba));
                if let Some(snapshot) = devtools {
                    self.state.devtools.apply_snapshot(*snapshot);
                }
                if let Err(err) = self.composite_and_upload() {
                    self.init_error = Some(err);
                    event_loop.exit();
                    return;
                }
                if let Some(win) = &self.window {
                    win.request_redraw();
                }
            }
            ShellUserEvent::Disconnected(_reason) => {
                self.sideband = None;
            }
        }
    }

    fn window_event(
        &mut self,
        event_loop: &ActiveEventLoop,
        _window_id: WindowId,
        event: WindowEvent,
    ) {
        match event {
            WindowEvent::CloseRequested => {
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
            WindowEvent::ModifiersChanged(mods) => {
                self.modifiers = mods.state();
            }
            WindowEvent::CursorMoved { position, .. } => {
                self.last_pointer_phys = (position.x, position.y);
                let hit = self.hit_test_pointer(position.x, position.y);
                if self.interaction.update_hover(hit.as_ref()) {
                    self.request_redraw_with_chrome();
                }
                if let Some(ChromeHitTarget::ContentPane {
                    local_x, local_y, ..
                }) = hit
                {
                    self.pending_inputs.push(ViewerInputEvent::PointerMove {
                        x: Self::css_coord_u32(local_x),
                        y: Self::css_coord_u32(local_y),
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
                self.handle_key_event(&event);
                self.flush_inputs_to_sideband();
            }
            WindowEvent::Ime(Ime::Commit(text)) => {
                if !text.is_empty() {
                    self.pending_inputs
                        .push(ViewerInputEvent::TextInput { text });
                    self.flush_inputs_to_sideband();
                }
            }
            WindowEvent::RedrawRequested => {
                let animating = self.interaction.step(Instant::now());
                if (self.last_layout.is_none() || animating)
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
