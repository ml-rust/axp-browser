//! Window interaction state tracking hover, press, keyboard focus, and OS cursor resolution.

use std::time::Instant;

use winit::window::{CursorIcon, ResizeDirection};

use crate::model::{ShellState, SidebarMode};
use crate::shell::control_hit::{ModalDialogHit, ShellControlHit};
use crate::shell::layout::ShellHitTarget;
use crate::tokens::{SIDEBAR_COMPACT_WIDTH, SIDEBAR_EXPANDED_WIDTH};

use super::hit_map::{FrameHitEntry, FrameHitMap, FrameHitTarget, InternalHitKind};
use super::springs::SpringAnimator;

/// Per-surface hover or press slot across chrome, overlays, dialogs, and internal pages.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct SurfacePointerSlot {
    pub(crate) control: Option<ShellControlHit>,
    pub(crate) tab_close: Option<u64>,
    pub(crate) context_row: Option<usize>,
    pub(crate) popover_row: Option<usize>,
    pub(crate) modal_button: Option<ModalDialogHit>,
    pub(crate) internal_id: Option<String>,
}

impl SurfacePointerSlot {
    fn is_any(&self) -> bool {
        self.control.is_some()
            || self.tab_close.is_some()
            || self.context_row.is_some()
            || self.popover_row.is_some()
            || self.modal_button.is_some()
            || self.internal_id.is_some()
    }

    fn clear(&mut self) -> bool {
        let had = self.is_any();
        *self = Self::default();
        had
    }

    fn apply_entry(&mut self, entry: &FrameHitEntry, chrome_slot: &mut Option<ShellHitTarget>) {
        if !entry.enabled {
            return;
        }
        match &entry.target {
            FrameHitTarget::ShellControl(c) => self.control = Some(*c),
            FrameHitTarget::TabClose(id) => {
                self.tab_close = Some(*id);
                *chrome_slot = Some(ShellHitTarget::Tab(*id));
            }
            FrameHitTarget::Chrome(t) if !matches!(t, ShellHitTarget::ContentPane { .. }) => {
                *chrome_slot = Some(t.clone());
            }
            FrameHitTarget::ContextMenuRow(idx) => self.context_row = Some(*idx),
            FrameHitTarget::PopoverRow { row_index, .. } => self.popover_row = Some(*row_index),
            FrameHitTarget::PaletteRow(idx) => self.popover_row = Some(*idx),
            FrameHitTarget::ModalDialog(btn) if !matches!(btn, ModalDialogHit::Outside) => {
                self.modal_button = Some(*btn);
            }
            FrameHitTarget::InternalPage(hit) => self.internal_id = Some(hit.id.clone()),
            _ => {}
        }
    }
}

/// Purpose of an in-flight asynchronous native file dialog request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PendingFileDialogKind {
    /// Directory picker for changing the default downloads folder.
    ChangeDownloadDir,
    /// Save-file picker for persisting the active page snapshot.
    SavePage,
}

/// Tracks hover, press, keyboard-focus, spring physics, and hit-test state for desktop chrome.
#[derive(Debug, Clone, PartialEq)]
pub struct UiInteractionState {
    /// Currently hovered chrome target, if any.
    pub hovered: Option<ShellHitTarget>,
    /// Currently pressed chrome target, if any.
    pub pressed: Option<ShellHitTarget>,
    /// Animated sidebar width in logical pixels (mirrored from `springs.sidebar_width`).
    pub sidebar_width_px: f32,
    /// Animated popover opacity in `[0.0, 1.0]` (mirrored from `springs.popover_alpha`).
    pub popover_alpha: f32,
    /// Animated omnibox focus interpolation factor in `[0.0, 1.0]` (mirrored from `springs`).
    pub omnibox_focus_t: f32,
    /// Timestamp of the previous animation tick.
    pub last_tick: Option<Instant>,
    /// Disable transition interpolation and snap immediately when true.
    pub reduced_motion: bool,
    /// Active asynchronous file dialog request identifier, if one is in flight.
    pub active_dialog_request: Option<u64>,
    /// Purpose of `active_dialog_request`, if one is in flight.
    pub active_dialog_kind: Option<PendingFileDialogKind>,
    /// Whether the omnibox text caret is currently visible in the 530ms blink cycle.
    pub caret_visible: bool,
    /// Damped spring animator and smooth sub-pixel scroll state.
    pub springs: SpringAnimator,
    /// Revisioned hit-test map populated during layout/paint.
    pub hit_map: FrameHitMap,
    /// Authoritative cursor reported by the web content renderer (`HostEvent::CursorChanged`).
    pub renderer_cursor: CursorIcon,
    /// Currently keyboard-focused general chrome target.
    pub focused_target: Option<ShellHitTarget>,
    /// Keyboard-focused internal-page control ID.
    pub focused_internal_id: Option<String>,
    pub(crate) focused_control: Option<ShellControlHit>,
    pub(crate) hover_slot: SurfacePointerSlot,
    pub(crate) press_slot: SurfacePointerSlot,
}

impl Default for UiInteractionState {
    fn default() -> Self {
        let sidebar_w = SIDEBAR_EXPANDED_WIDTH as f32;
        Self {
            hovered: None,
            pressed: None,
            sidebar_width_px: sidebar_w,
            popover_alpha: 0.0,
            omnibox_focus_t: 0.0,
            last_tick: None,
            reduced_motion: false,
            active_dialog_request: None,
            active_dialog_kind: None,
            caret_visible: true,
            springs: SpringAnimator::new(sidebar_w, 0.0, 0.0),
            hit_map: FrameHitMap::new(),
            renderer_cursor: CursorIcon::Default,
            focused_target: None,
            focused_internal_id: None,
            focused_control: None,
            hover_slot: SurfacePointerSlot::default(),
            press_slot: SurfacePointerSlot::default(),
        }
    }
}

impl UiInteractionState {
    /// Construct a settled interaction state matching `state` with no active animations.
    #[must_use]
    pub fn settled_for(state: &ShellState) -> Self {
        let sidebar_w = target_sidebar_width(state.sidebar_mode);
        let popover = if state.profile_switcher.open
            || state.command_palette.open
            || state.popovers.is_open()
        {
            1.0
        } else {
            0.0
        };
        let focus = if state.omnibox.focused { 1.0 } else { 0.0 };
        Self {
            sidebar_width_px: sidebar_w,
            popover_alpha: popover,
            omnibox_focus_t: focus,
            springs: SpringAnimator::new(sidebar_w, popover, focus),
            ..Self::default()
        }
    }

    /// Update animation target values. When `reduced_motion` is enabled, values snap immediately.
    pub fn set_targets(&mut self, sidebar_width_px: f32, popover_alpha: f32, omnibox_focus_t: f32) {
        let sw = if sidebar_width_px.is_finite() {
            sidebar_width_px.max(0.0)
        } else {
            0.0
        };
        let pa = if popover_alpha.is_finite() {
            popover_alpha.clamp(0.0, 1.0)
        } else {
            0.0
        };
        let of = if omnibox_focus_t.is_finite() {
            omnibox_focus_t.clamp(0.0, 1.0)
        } else {
            0.0
        };
        self.springs.reduced_motion = self.reduced_motion;
        self.springs.sidebar_width.set_target(sw);
        self.springs.popover_alpha.set_target(pa);
        self.springs
            .popover_scale
            .set_target(if pa > 0.5 { 1.0 } else { 0.94 });
        self.springs.omnibox_focus_t.set_target(of);
        if self.reduced_motion {
            self.springs.snap_all();
            self.sync_mirrored_fields();
        }
    }

    /// Sync animation targets from the current [`ShellState`].
    pub fn sync_from_state(&mut self, state: &ShellState) {
        let sw = target_sidebar_width(state.sidebar_mode);
        let pa = if state.profile_switcher.open
            || state.command_palette.open
            || state.popovers.is_open()
        {
            1.0
        } else {
            0.0
        };
        self.set_targets(sw, pa, if state.omnibox.focused { 1.0 } else { 0.0 });
    }

    /// Return `true` when any animated spring or smooth scroll has not yet settled.
    #[must_use]
    pub fn is_animating(&self) -> bool {
        !self.reduced_motion && self.springs.is_animating()
    }

    /// Advance spring animations and smooth scroll to monotonic `now`.
    pub fn step(&mut self, now: Instant) -> bool {
        self.springs.reduced_motion = self.reduced_motion;
        let active = self.springs.step(now);
        self.sync_mirrored_fields();
        active
    }

    fn sync_mirrored_fields(&mut self) {
        self.sidebar_width_px = self.springs.sidebar_width.position;
        self.popover_alpha = self.springs.popover_alpha.position.clamp(0.0, 1.0);
        self.omnibox_focus_t = self.springs.omnibox_focus_t.position.clamp(0.0, 1.0);
        self.last_tick = self.springs.last_tick;
    }

    /// Return `true` when `target` is currently hovered.
    #[must_use]
    pub fn is_hovered(&self, target: &ShellHitTarget) -> bool {
        self.hovered.as_ref() == Some(target)
    }

    /// Return `true` when `target` is currently pressed.
    #[must_use]
    pub fn is_pressed(&self, target: &ShellHitTarget) -> bool {
        self.pressed.as_ref() == Some(target)
    }

    /// Return `true` when `target` currently holds keyboard focus.
    #[must_use]
    pub fn is_focused(&self, target: &ShellHitTarget) -> bool {
        self.focused_target.as_ref() == Some(target)
    }

    pub(crate) fn is_control_hovered(&self, ctrl: ShellControlHit) -> bool {
        self.hover_slot.control == Some(ctrl)
    }

    pub(crate) fn is_control_pressed(&self, ctrl: ShellControlHit) -> bool {
        self.press_slot.control == Some(ctrl)
    }

    pub(crate) fn is_control_focused(&self, ctrl: ShellControlHit) -> bool {
        self.focused_control == Some(ctrl)
    }

    /// Return `true` when the independent close button for `tab_id` is hovered.
    #[must_use]
    pub fn is_tab_close_hovered(&self, tab_id: u64) -> bool {
        self.hover_slot.tab_close == Some(tab_id)
    }

    /// Return `true` when the independent close button for `tab_id` is pressed.
    #[must_use]
    pub fn is_tab_close_pressed(&self, tab_id: u64) -> bool {
        self.press_slot.tab_close == Some(tab_id)
    }

    /// Return `true` when internal-page control `id` is hovered.
    #[must_use]
    pub fn is_internal_hovered(&self, id: &str) -> bool {
        self.hover_slot.internal_id.as_deref() == Some(id)
    }

    /// Return `true` when internal-page control `id` is pressed.
    #[must_use]
    pub fn is_internal_pressed(&self, id: &str) -> bool {
        self.press_slot.internal_id.as_deref() == Some(id)
    }

    /// Return `true` when internal-page control `id` has keyboard focus.
    #[must_use]
    pub fn is_internal_focused(&self, id: &str) -> bool {
        self.focused_internal_id.as_deref() == Some(id)
    }

    /// Clear all hover states across chrome, overlays, dialogs, and internal pages.
    pub fn clear_hover(&mut self) -> bool {
        let changed = self.hovered.take().is_some() | self.hover_slot.clear();
        if changed {
            self.springs.hover_t.set_target(0.0);
        }
        changed
    }

    /// Clear all pressed states across chrome, overlays, dialogs, and internal pages.
    pub fn clear_press(&mut self) -> bool {
        let changed = self.pressed.take().is_some() | self.press_slot.clear();
        if changed {
            self.springs.press_t.set_target(0.0);
        }
        changed
    }

    /// Update hovered chrome target (ignoring content panes). Returns `true` if it changed.
    pub fn update_hover(&mut self, hit: Option<&ShellHitTarget>) -> bool {
        let next = hit
            .filter(|t| !matches!(t, ShellHitTarget::ContentPane { .. }))
            .cloned();
        if self.hovered != next {
            self.hovered = next;
            self.springs
                .hover_t
                .set_target(if self.hovered.is_some() { 1.0 } else { 0.0 });
            true
        } else {
            false
        }
    }

    /// Update pressed chrome target (ignoring content panes). Returns `true` if it changed.
    pub fn update_press(&mut self, hit: Option<&ShellHitTarget>, pressed: bool) -> bool {
        let next = if pressed {
            hit.filter(|t| !matches!(t, ShellHitTarget::ContentPane { .. }))
                .cloned()
        } else {
            None
        };
        if self.pressed != next {
            self.pressed = next;
            self.springs
                .press_t
                .set_target(if self.pressed.is_some() { 1.0 } else { 0.0 });
            true
        } else {
            false
        }
    }

    /// Update hover state across all surfaces by querying `self.hit_map` at logical `pos_css`.
    pub fn update_hover_from_hit_map(&mut self, pos_css: (f32, f32)) -> bool {
        let prev = (self.hovered.clone(), self.hover_slot.clone());
        self.hovered = None;
        self.hover_slot.clear();
        if let Some(entry) = self.hit_map.hit_test(pos_css.0, pos_css.1).cloned() {
            self.hover_slot.apply_entry(&entry, &mut self.hovered);
        }
        let active = self.hovered.is_some() || self.hover_slot.is_any();
        self.springs
            .hover_t
            .set_target(if active { 1.0 } else { 0.0 });
        prev.0 != self.hovered || prev.1 != self.hover_slot
    }

    /// Update pressed state across all surfaces by querying `self.hit_map` at logical `pos_css`.
    pub fn update_press_from_hit_map(&mut self, pos_css: (f32, f32), pressed: bool) -> bool {
        if !pressed {
            return self.clear_press();
        }
        let prev = (self.pressed.clone(), self.press_slot.clone());
        self.pressed = None;
        self.press_slot.clear();
        if let Some(entry) = self.hit_map.hit_test(pos_css.0, pos_css.1).cloned() {
            self.press_slot.apply_entry(&entry, &mut self.pressed);
        }
        let active = self.pressed.is_some() || self.press_slot.is_any();
        self.springs
            .press_t
            .set_target(if active { 1.0 } else { 0.0 });
        prev.0 != self.pressed || prev.1 != self.press_slot
    }

    /// Resolve the desired OS cursor icon for logical CSS coordinate `pos_css`.
    #[must_use]
    pub fn desired_cursor_icon(&self, pos_css: (f32, f32)) -> CursorIcon {
        let Some(entry) = self.hit_map.hit_test(pos_css.0, pos_css.1) else {
            return CursorIcon::Default;
        };
        match &entry.target {
            FrameHitTarget::ResizeEdge(dir) => resize_direction_cursor(*dir),
            FrameHitTarget::TitlebarDrag
            | FrameHitTarget::PopoverBackdrop
            | FrameHitTarget::PaletteBackdrop
            | FrameHitTarget::ModalDialog(ModalDialogHit::Outside) => CursorIcon::Default,
            FrameHitTarget::ShellControl(_)
            | FrameHitTarget::ContextMenuRow(_)
            | FrameHitTarget::PopoverRow { .. } => {
                if entry.enabled {
                    CursorIcon::Pointer
                } else {
                    CursorIcon::Default
                }
            }
            FrameHitTarget::TabClose(_)
            | FrameHitTarget::FindPrev
            | FrameHitTarget::FindNext
            | FrameHitTarget::FindClose
            | FrameHitTarget::DevToolsElementPicker
            | FrameHitTarget::DevToolsDeviceEmulation
            | FrameHitTarget::DevToolsClose
            | FrameHitTarget::DevToolsDockToggle
            | FrameHitTarget::DevToolsSettings
            | FrameHitTarget::PaletteRow(_)
            | FrameHitTarget::ModalDialog(ModalDialogHit::Primary | ModalDialogHit::Cancel) => {
                CursorIcon::Pointer
            }
            FrameHitTarget::FindInput | FrameHitTarget::ModalDialog(ModalDialogHit::Field(_)) => {
                CursorIcon::Text
            }
            FrameHitTarget::InternalPage(hit) => match hit.kind {
                InternalHitKind::TextInput => CursorIcon::Text,
                _ if entry.enabled => CursorIcon::Pointer,
                _ => CursorIcon::Default,
            },
            FrameHitTarget::Chrome(target) => match target {
                ShellHitTarget::Omnibox => CursorIcon::Text,
                ShellHitTarget::ContentPane { .. } => self.renderer_cursor,
                ShellHitTarget::ChromeBackground | ShellHitTarget::DevToolsBody => {
                    CursorIcon::Default
                }
                _ => CursorIcon::Pointer,
            },
        }
    }
}

fn resize_direction_cursor(dir: ResizeDirection) -> CursorIcon {
    match dir {
        ResizeDirection::North => CursorIcon::NResize,
        ResizeDirection::South => CursorIcon::SResize,
        ResizeDirection::East => CursorIcon::EResize,
        ResizeDirection::West => CursorIcon::WResize,
        ResizeDirection::NorthEast => CursorIcon::NeResize,
        ResizeDirection::NorthWest => CursorIcon::NwResize,
        ResizeDirection::SouthEast => CursorIcon::SeResize,
        ResizeDirection::SouthWest => CursorIcon::SwResize,
    }
}

fn target_sidebar_width(mode: SidebarMode) -> f32 {
    match mode {
        SidebarMode::VerticalExpanded => SIDEBAR_EXPANDED_WIDTH as f32,
        SidebarMode::VerticalCompact => SIDEBAR_COMPACT_WIDTH as f32,
        SidebarMode::TopTabStrip | SidebarMode::AutoHide => 0.0,
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use crate::interaction::springs::{SIDEBAR_SETTLE_PX, SmoothScrollState, UNIT_EPSILON};
    use crate::shell::layout::PixelRect;
    use crate::tokens::ease_standard;

    use super::*;

    #[test]
    fn ease_standard_bounds_and_curve() {
        assert_eq!(ease_standard(-0.5), 0.0);
        assert_eq!(ease_standard(0.0), 0.0);
        assert_eq!(ease_standard(1.0), 1.0);
        assert_eq!(ease_standard(1.5), 1.0);
        assert_eq!(ease_standard(f32::NAN), 0.0);
        let early = ease_standard(0.2);
        let mid = ease_standard(0.5);
        let late = ease_standard(0.8);
        assert!(early > 0.2 && mid > early && mid > 0.5 && late > mid && late < 1.0);
    }

    #[test]
    fn step_converges_and_reports_settled() {
        let mut ui = UiInteractionState::default();
        ui.set_targets(SIDEBAR_COMPACT_WIDTH as f32, 1.0, 1.0);
        assert!(ui.is_animating());
        let mut now = Instant::now();
        let mut still_running = ui.step(now);
        assert!(still_running);
        for _ in 0..120 {
            now += Duration::from_millis(8);
            still_running = ui.step(now);
            if !still_running {
                break;
            }
        }
        assert!(!still_running);
        assert!((ui.popover_alpha - 1.0).abs() <= UNIT_EPSILON);
        assert!((ui.omnibox_focus_t - 1.0).abs() <= UNIT_EPSILON);
        assert!((ui.sidebar_width_px - SIDEBAR_COMPACT_WIDTH as f32).abs() <= SIDEBAR_SETTLE_PX);
        assert!(ui.last_tick.is_none());
    }

    #[test]
    fn reduced_motion_snaps_immediately() {
        let mut ui = UiInteractionState {
            reduced_motion: true,
            ..UiInteractionState::default()
        };
        ui.set_targets(SIDEBAR_COMPACT_WIDTH as f32, 1.0, 1.0);
        assert_eq!(ui.sidebar_width_px, SIDEBAR_COMPACT_WIDTH as f32);
        assert_eq!(ui.popover_alpha, 1.0);
        assert_eq!(ui.omnibox_focus_t, 1.0);
        assert!(!ui.step(Instant::now()));
    }

    #[test]
    fn smooth_scroll_pixel_and_exponential_decay() {
        let mut scroll = SmoothScrollState::default();
        scroll.apply_pixel_delta(13.5);
        assert!((scroll.offset_px - 13.5).abs() < 1e-4);
        assert!(!scroll.is_moving());
        scroll.apply_line_delta(-2.0, 24.0);
        assert!(scroll.is_moving());
        let start = scroll.offset_px;
        for _ in 0..80 {
            if !scroll.step(1.0 / 120.0) {
                break;
            }
        }
        assert!(!scroll.is_moving());
        assert!(scroll.offset_px > start + 40.0);
    }

    #[test]
    fn frame_hit_map_invalidation_csd_edges_and_cursor_resolution() {
        let mut ui = UiInteractionState::default();
        ui.hit_map.invalidate(1);
        ui.hit_map.populate_csd_edges(
            1280,
            800,
            6,
            Some(PixelRect {
                x: 100,
                y: 0,
                width: 600,
                height: 36,
            }),
        );
        ui.hit_map.push(
            PixelRect {
                x: 200,
                y: 50,
                width: 300,
                height: 34,
            },
            FrameHitTarget::Chrome(ShellHitTarget::Omnibox),
            true,
        );
        ui.hit_map.push(
            PixelRect {
                x: 40,
                y: 50,
                width: 32,
                height: 32,
            },
            FrameHitTarget::ShellControl(ShellControlHit::Back),
            false,
        );
        ui.hit_map.push(
            PixelRect {
                x: 80,
                y: 50,
                width: 32,
                height: 32,
            },
            FrameHitTarget::ShellControl(ShellControlHit::Reload),
            true,
        );
        assert!(ui.hit_map.is_valid_for(1));
        assert!(!ui.hit_map.is_valid_for(2));
        assert_eq!(ui.desired_cursor_icon((2.0, 2.0)), CursorIcon::NwResize);
        assert_eq!(
            ui.desired_cursor_icon((1278.0, 798.0)),
            CursorIcon::SeResize
        );
        assert_eq!(ui.desired_cursor_icon((640.0, 2.0)), CursorIcon::NResize);
        assert_eq!(ui.desired_cursor_icon((2.0, 400.0)), CursorIcon::WResize);
        assert_eq!(ui.desired_cursor_icon((250.0, 60.0)), CursorIcon::Text);
        assert_eq!(ui.desired_cursor_icon((50.0, 60.0)), CursorIcon::Default);
        assert_eq!(ui.desired_cursor_icon((90.0, 60.0)), CursorIcon::Pointer);
        assert!(ui.update_hover_from_hit_map((90.0, 60.0)));
        assert!(ui.is_control_hovered(ShellControlHit::Reload));
        assert!(ui.clear_hover());
        assert!(!ui.is_control_hovered(ShellControlHit::Reload));
    }
}
