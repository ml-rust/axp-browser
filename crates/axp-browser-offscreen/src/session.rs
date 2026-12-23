//! Headless offscreen browser window state, virtual pointer routing, and frame rendering.

use std::collections::BTreeMap;

use axp_browser_compositor::{
    CompositedFrame, CompositorFrameInput, OverlayKind, OverlayLayer, WebPaneSurface,
    composite_frame,
};
use axp_browser_ui::{
    ChromeHitTarget, ControlNode, ControlRegistry, LayoutInput, UiModifiers,
    build_chrome_control_tree, compute_chrome_layout, hit_test_chrome,
};

use crate::error::OffscreenError;

/// Window-independent offscreen browser window driving deterministic CPU frame composition.
#[derive(Debug, Clone)]
pub struct OffscreenWindow {
    /// Stable window identifier.
    pub window_id: u64,
    /// Logical window width in pixels.
    pub width: u32,
    /// Logical window height in pixels.
    pub height: u32,
    /// Display scale factor applied to logical coordinates.
    pub scale_factor: f64,
    /// Opaque control identifier currently holding focus, if any.
    pub focus: Option<String>,
    /// Last virtual pointer position `(x, y)` in window coordinates.
    pub cursor_pos: (f32, f32),
    /// Current keyboard modifier flags.
    pub modifiers: UiModifiers,
    /// Active overlay layers ordered back-to-front.
    pub active_overlays: Vec<OverlayLayer>,
    /// Unified control tree synchronized with the latest layout input.
    pub control_tree: ControlRegistry,
    /// Per-tab scroll offsets `(scroll_x, scroll_y)`.
    pub scroll_offsets: BTreeMap<u64, (f32, f32)>,
    /// Deterministic virtual animation clock in milliseconds.
    pub animation_clock_ms: u64,
    /// Monotonic revision incremented on visible state mutations.
    pub frame_rev: u64,
    /// Rendered RGBA8 web pane surfaces keyed by tab id order.
    pub web_panes: Vec<WebPaneSurface>,
    /// Current chrome layout input snapshot.
    pub layout_input: LayoutInput,
}

impl OffscreenWindow {
    /// Construct a new headless offscreen window with default layout input.
    #[must_use]
    pub fn new(window_id: u64, width: u32, height: u32) -> Self {
        let layout_input = LayoutInput {
            window_id,
            ..LayoutInput::default()
        };
        let mut window = Self {
            window_id,
            width,
            height,
            scale_factor: 1.0,
            focus: None,
            cursor_pos: (0.0, 0.0),
            modifiers: UiModifiers::default(),
            active_overlays: Vec::new(),
            control_tree: ControlRegistry::new(),
            scroll_offsets: BTreeMap::new(),
            animation_clock_ms: 0,
            frame_rev: 0,
            web_panes: Vec::new(),
            layout_input,
        };
        window.rebuild_controls();
        window
    }

    /// Replace the window layout input, rebuild controls, and advance `frame_rev`.
    pub fn set_layout_input(&mut self, mut input: LayoutInput) {
        input.window_id = self.window_id;
        self.layout_input = input;
        self.frame_rev = self.frame_rev.saturating_add(1);
        self.rebuild_controls();
    }

    /// Rebuild [`Self::control_tree`] from the current layout geometry and input snapshot.
    pub fn rebuild_controls(&mut self) {
        let layout = compute_chrome_layout(&self.layout_input, self.width, self.height);
        self.control_tree = build_chrome_control_tree(&layout, &self.layout_input);
    }

    /// Move the virtual cursor to `(x, y)` and return the topmost control under it, if any.
    pub fn apply_pointer_move(&mut self, x: f32, y: f32) -> Option<&ControlNode> {
        self.cursor_pos = (x, y);
        self.control_tree.hit_test(x, y)
    }

    /// Click at `(x, y)`, updating cursor position, focus, and returning the chrome hit target.
    pub fn apply_click(&mut self, x: f32, y: f32) -> ChromeHitTarget {
        self.cursor_pos = (x, y);
        let focus_id = self.control_tree.hit_test(x, y).map(|node| node.id.clone());
        self.focus = focus_id;
        let layout = compute_chrome_layout(&self.layout_input, self.width, self.height);
        let hit = hit_test_chrome(&layout, x, y);
        self.frame_rev = self.frame_rev.saturating_add(1);
        hit
    }

    /// Advance the deterministic animation clock by `delta_ms` milliseconds.
    pub fn advance_clock(&mut self, delta_ms: u64) {
        self.animation_clock_ms = self.animation_clock_ms.saturating_add(delta_ms);
        self.frame_rev = self.frame_rev.saturating_add(1);
    }

    /// Insert or replace the RGBA8 web pane surface for `tab_id`.
    pub fn set_web_pane(&mut self, surface: WebPaneSurface) {
        if let Some(existing) = self
            .web_panes
            .iter_mut()
            .find(|pane| pane.tab_id == surface.tab_id)
        {
            *existing = surface;
        } else {
            self.web_panes.push(surface);
        }
        self.frame_rev = self.frame_rev.saturating_add(1);
    }

    /// Insert or replace an active overlay layer of the same [`OverlayKind`].
    pub fn set_overlay(&mut self, overlay: OverlayLayer) {
        if let Some(existing) = self
            .active_overlays
            .iter_mut()
            .find(|layer| layer.kind == overlay.kind)
        {
            *existing = overlay;
        } else {
            self.active_overlays.push(overlay);
        }
        self.frame_rev = self.frame_rev.saturating_add(1);
    }

    /// Remove any active overlay matching `kind`.
    pub fn clear_overlay(&mut self, kind: OverlayKind) {
        let before = self.active_overlays.len();
        self.active_overlays.retain(|layer| layer.kind != kind);
        if self.active_overlays.len() != before {
            self.frame_rev = self.frame_rev.saturating_add(1);
        }
    }

    /// Render the current window state into a deterministic CPU RGBA8 [`CompositedFrame`].
    pub fn render_frame(&self) -> Result<CompositedFrame, OffscreenError> {
        let frame = composite_frame(&CompositorFrameInput {
            width: self.width,
            height: self.height,
            layout_input: &self.layout_input,
            web_panes: &self.web_panes,
            overlays: &self.active_overlays,
            frame_rev: self.frame_rev,
        })?;
        Ok(frame)
    }
}
