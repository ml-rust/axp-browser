//! Cross-OS `winit` application handler and event loop launcher for the desktop shell.

use std::sync::Arc;

use axp_browser_present::{ViewerInputEvent, ViewportTransform};
use winit::application::ApplicationHandler;
use winit::dpi::LogicalSize;
use winit::event::{ElementState, Ime, KeyEvent, MouseButton, MouseScrollDelta, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop};
use winit::keyboard::{Key, ModifiersState, NamedKey};
use winit::window::{Window, WindowId};

use crate::error::ShellError;
use crate::gpu::GpuCompositor;
use crate::model::{ShellState, SplitAxis};

/// Startup configuration for launching the desktop shell window.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShellLaunchConfig {
    /// Profile identifier to activate on startup.
    pub profile: String,
    /// Optional initial URL to load in the first tab.
    pub initial_url: Option<String>,
    /// Initial logical window width in CSS pixels.
    pub width: u32,
    /// Initial logical window height in CSS pixels.
    pub height: u32,
}

impl Default for ShellLaunchConfig {
    fn default() -> Self {
        Self {
            profile: "default".to_owned(),
            initial_url: None,
            width: 1280,
            height: 720,
        }
    }
}

/// Cross-OS `winit` `ApplicationHandler` owning shell state, window, and GPU compositor.
pub struct ShellApp {
    config: ShellLaunchConfig,
    /// In-memory desktop shell state (`Profile -> Workspace -> Tab`).
    pub state: ShellState,
    window: Option<Arc<Window>>,
    compositor: Option<GpuCompositor>,
    modifiers: ModifiersState,
    transform: ViewportTransform,
    last_pointer_phys: (f64, f64),
    pending_inputs: Vec<ViewerInputEvent>,
    init_error: Option<ShellError>,
}

impl ShellApp {
    /// Construct a new [`ShellApp`] from `config`.
    #[must_use]
    pub fn new(config: ShellLaunchConfig) -> Self {
        let state = ShellState::new(&config.profile, config.initial_url.as_deref());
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
            modifiers: ModifiersState::empty(),
            transform,
            last_pointer_phys: (0.0, 0.0),
            pending_inputs: Vec::new(),
            init_error: None,
        }
    }

    /// Drain queued [`ViewerInputEvent`] items translated from window events.
    pub fn drain_inputs(&mut self) -> Vec<ViewerInputEvent> {
        std::mem::take(&mut self.pending_inputs)
    }

    /// Return and clear any fatal initialization error captured inside event callbacks.
    pub fn take_init_error(&mut self) -> Option<ShellError> {
        self.init_error.take()
    }

    fn map_physical_to_css_u32(&self, x: f64, y: f64) -> (u32, u32) {
        let (cx, cy) = self.transform.physical_to_css(x as f32, y as f32);
        let px = if cx.is_finite() && cx > 0.0 {
            cx.round() as u32
        } else {
            0
        };
        let py = if cy.is_finite() && cy > 0.0 {
            cy.round() as u32
        } else {
            0
        };
        (px, py)
    }

    fn handle_shortcut(&mut self, event: &KeyEvent) -> bool {
        if event.state != ElementState::Pressed || event.repeat || self.modifiers.alt_key() {
            return false;
        }
        let primary = self.modifiers.control_key() || self.modifiers.super_key();
        if !primary {
            return false;
        }
        let Key::Character(ref ch) = event.logical_key else {
            return false;
        };
        match ch.to_ascii_lowercase().as_str() {
            "k" => {
                self.state.toggle_command_palette();
                true
            }
            "t" => {
                self.state.open_tab("New Tab", "about:blank");
                true
            }
            "w" => {
                if let Some(tid) = self.state.active_workspace().and_then(|w| w.active_tab_id) {
                    self.state.close_tab(tid);
                }
                true
            }
            "f" => {
                self.state.toggle_find_bar();
                true
            }
            "l" => {
                self.state.omnibox.focused = true;
                true
            }
            "\\" => {
                let _ = self
                    .state
                    .split_active_tab(SplitAxis::Horizontal, "about:blank");
                true
            }
            _ => false,
        }
    }

    fn handle_key_event(&mut self, event: &KeyEvent) {
        if self.handle_shortcut(event) {
            if let Some(win) = &self.window {
                win.request_redraw();
            }
            return;
        }
        if event.state != ElementState::Pressed {
            return;
        }
        let key_name = match &event.logical_key {
            Key::Named(NamedKey::Enter) => "Enter".to_owned(),
            Key::Named(NamedKey::Escape) => "Escape".to_owned(),
            Key::Named(NamedKey::Backspace) => "Backspace".to_owned(),
            Key::Named(NamedKey::Tab) => "Tab".to_owned(),
            Key::Named(NamedKey::ArrowUp) => "ArrowUp".to_owned(),
            Key::Named(NamedKey::ArrowDown) => "ArrowDown".to_owned(),
            Key::Named(NamedKey::ArrowLeft) => "ArrowLeft".to_owned(),
            Key::Named(NamedKey::ArrowRight) => "ArrowRight".to_owned(),
            Key::Character(s) => s.to_string(),
            _ => return,
        };
        self.pending_inputs
            .push(ViewerInputEvent::KeyDown { key: key_name });
        if let Some(text) = &event.text {
            let s = text.to_string();
            if !s.is_empty() {
                self.pending_inputs
                    .push(ViewerInputEvent::TextInput { text: s });
            }
        }
    }

    fn handle_pointer_button(&mut self, state: ElementState, button: MouseButton) {
        let (x, y) =
            self.map_physical_to_css_u32(self.last_pointer_phys.0, self.last_pointer_phys.1);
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

    fn handle_wheel(&mut self, delta: MouseScrollDelta) {
        let (dx, dy) = match delta {
            MouseScrollDelta::LineDelta(lx, ly) => (lx * 16.0, ly * 16.0),
            MouseScrollDelta::PixelDelta(pos) => {
                let scale = self.transform.scale.max(0.01);
                (pos.x as f32 / scale, pos.y as f32 / scale)
            }
        };
        self.pending_inputs.push(ViewerInputEvent::Wheel { dx, dy });
    }
}

impl ApplicationHandler for ShellApp {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.window.is_some() {
            return;
        }
        let attrs = Window::default_attributes()
            .with_title("AXP Browser")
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
                window.request_redraw();
                self.window = Some(window);
            }
            Err(err) => {
                self.init_error = Some(err);
                event_loop.exit();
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
            WindowEvent::CloseRequested => event_loop.exit(),
            WindowEvent::Resized(size) => {
                let scale = self.transform.scale;
                if scale.is_finite() && scale > 0.0 {
                    self.transform.width = (size.width as f32 / scale).round().max(0.0) as u32;
                    self.transform.height = (size.height as f32 / scale).round().max(0.0) as u32;
                } else {
                    self.transform.width = size.width;
                    self.transform.height = size.height;
                }
                self.transform.viewport_revision =
                    self.transform.viewport_revision.saturating_add(1);
                if let Some(comp) = self.compositor.as_mut() {
                    comp.resize(size.width, size.height);
                }
                if let Some(win) = &self.window {
                    win.request_redraw();
                }
            }
            WindowEvent::ScaleFactorChanged { scale_factor, .. } => {
                let s = scale_factor as f32;
                if s.is_finite() && s > 0.0 {
                    self.transform.scale = s;
                }
            }
            WindowEvent::ModifiersChanged(mods) => {
                self.modifiers = mods.state();
            }
            WindowEvent::CursorMoved { position, .. } => {
                self.last_pointer_phys = (position.x, position.y);
                let (x, y) = self.map_physical_to_css_u32(position.x, position.y);
                self.pending_inputs
                    .push(ViewerInputEvent::PointerMove { x, y });
            }
            WindowEvent::MouseInput { state, button, .. } => {
                self.handle_pointer_button(state, button);
            }
            WindowEvent::MouseWheel { delta, .. } => {
                self.handle_wheel(delta);
            }
            WindowEvent::KeyboardInput { event, .. } => {
                self.handle_key_event(&event);
            }
            WindowEvent::Ime(Ime::Commit(text)) => {
                if !text.is_empty() {
                    self.pending_inputs
                        .push(ViewerInputEvent::TextInput { text });
                }
            }
            WindowEvent::RedrawRequested => {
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
}

/// Launch the cross-OS desktop shell window and run its event loop until closed.
pub fn run_desktop_shell(config: ShellLaunchConfig) -> Result<(), ShellError> {
    let event_loop = EventLoop::new().map_err(|err| ShellError::WindowInit(err.to_string()))?;
    event_loop.set_control_flow(ControlFlow::Wait);
    let mut app = ShellApp::new(config);
    event_loop
        .run_app(&mut app)
        .map_err(|err| ShellError::WindowInit(err.to_string()))?;
    if let Some(err) = app.take_init_error() {
        return Err(err);
    }
    Ok(())
}
