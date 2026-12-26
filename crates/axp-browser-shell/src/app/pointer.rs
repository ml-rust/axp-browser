//! Window lifecycle, pointer, keyboard, pinch, IME, and redraw handlers for [`ShellApp`].

use std::sync::Arc;
use std::time::Instant;

use axp_browser_present::ViewerInputEvent;
use axp_browser_proto::ShellControlCommand;
use winit::event::{ElementState, Ime, KeyEvent, MouseButton, TouchPhase, WindowEvent};
use winit::event_loop::ActiveEventLoop;
use winit::keyboard::ModifiersState;
use winit::window::{CursorIcon, Theme, WindowId};

use crate::app_events::{
    OverlayClickOutcome, css_coord_u32, drain_async_feedback, is_profile_dismiss_hit,
    scroll_delta_to_pixels, take_overlay_bar_click,
};
use crate::app_input::{
    ContextMenuPointerOutcome, PrimaryShortcutOutcome, apply_chrome_left_click_with_layout,
    apply_chrome_wheel, apply_command_palette_key, apply_context_menu_key,
    apply_context_menu_pointer, apply_escape_dismiss, apply_find_bar_key,
    apply_internal_editor_key, apply_modal_dialog_key, apply_popover_key, apply_primary_shortcut,
    apply_profile_switcher_key, is_new_window_shortcut, save_page_dialog_request,
    translate_page_key,
};
use crate::app_windows::{
    DirtyFlags, ImeCommitOutcome, WindowCtx, apply_ime_commit, apply_ime_preedit,
    dispatch_content_pane_button, render_window_frame, sync_window_theme,
};
use crate::file_dialog::spawn_native_file_dialog;
use crate::interaction::{FrameHitTarget, PendingFileDialogKind};
use crate::omnibox::{OmniboxKeyOutcome, handle_omnibox_key};
use crate::shell::layout::{ChromeControlOutcome, ShellHitTarget, hit_test_shell};

use super::handler::ShellApp;

const DOUBLE_CLICK_MS: u128 = 400;

impl ShellApp {
    pub(super) fn handle_key_event(
        &mut self,
        event_loop: &ActiveEventLoop,
        window_id: WindowId,
        event: &KeyEvent,
    ) {
        if self.ime_preedit_active {
            return;
        }
        let mut dirty = DirtyFlags::NONE;
        if event.state == ElementState::Pressed && self.state.modal_dialog.is_open() {
            if apply_modal_dialog_key(&mut self.state, self.modifiers, event) {
                dirty = DirtyFlags::OVERLAY.union(DirtyFlags::A11Y);
            }
        } else if event.state == ElementState::Pressed && self.state.popovers.is_open() {
            if apply_popover_key(&mut self.state, event) {
                dirty = DirtyFlags::OVERLAY.union(DirtyFlags::A11Y);
            }
        } else if is_new_window_shortcut(self.modifiers, event) {
            self.spawn_secondary_window(event_loop);
            return;
        } else {
            match apply_primary_shortcut(
                &mut self.state,
                self.modifiers,
                event,
                &mut self.clipboard,
            ) {
                PrimaryShortcutOutcome::Quit => {
                    event_loop.exit();
                    return;
                }
                PrimaryShortcutOutcome::Command(cmd) => {
                    self.send_control_command(cmd);
                    dirty = DirtyFlags::CHROME.union(DirtyFlags::A11Y);
                }
                PrimaryShortcutOutcome::Redraw => {
                    dirty = DirtyFlags::CHROME.union(DirtyFlags::A11Y);
                }
                PrimaryShortcutOutcome::None => dirty = self.handle_non_shortcut_key(event),
            }
        }
        if !dirty.is_empty()
            && let Some(ctx) = self.windows.get_mut(&window_id)
        {
            ctx.interaction.sync_from_state(&self.state);
            ctx.mark_dirty_and_schedule(dirty);
        }
    }

    fn handle_non_shortcut_key(&mut self, event: &KeyEvent) -> DirtyFlags {
        if event.state != ElementState::Pressed {
            return DirtyFlags::NONE;
        }
        if matches!(
            event.logical_key,
            winit::keyboard::Key::Named(winit::keyboard::NamedKey::Escape)
        ) && apply_escape_dismiss(&mut self.state)
        {
            return DirtyFlags::CHROME
                .union(DirtyFlags::OVERLAY)
                .union(DirtyFlags::A11Y);
        }
        if apply_context_menu_key(&mut self.state, event)
            || (self.state.command_palette.open
                && apply_command_palette_key(&mut self.state, event))
            || (self.state.profile_switcher.open
                && apply_profile_switcher_key(&mut self.state, event))
            || (self.state.custom_rule_editor_focused
                && apply_internal_editor_key(&mut self.state, event))
            || (self.state.find_bar.open
                && apply_find_bar_key(&mut self.state, self.modifiers, event))
        {
            return DirtyFlags::CHROME
                .union(DirtyFlags::OVERLAY)
                .union(DirtyFlags::A11Y);
        }
        if self.state.omnibox.focused {
            match handle_omnibox_key(&mut self.state, self.modifiers, event) {
                OmniboxKeyOutcome::None => return DirtyFlags::NONE,
                OmniboxKeyOutcome::Redraw => return DirtyFlags::CHROME.union(DirtyFlags::A11Y),
                OmniboxKeyOutcome::Navigate { tab_id, url } => {
                    self.send_control_command(ShellControlCommand::Navigate { tab_id, url });
                    return DirtyFlags::CHROME.union(DirtyFlags::A11Y);
                }
            }
        }
        translate_page_key(event, &mut self.pending_inputs);
        DirtyFlags::NONE
    }

    fn handle_pointer_button(
        &mut self,
        window_id: WindowId,
        button_state: ElementState,
        button: MouseButton,
    ) {
        let Some(mut ctx) = self.windows.remove(&window_id) else {
            return;
        };
        let (cx, cy) = ctx.transform.physical_to_css(
            ctx.last_pointer_phys.0 as f32,
            ctx.last_pointer_phys.1 as f32,
        );
        let is_left = button_state == ElementState::Pressed && button == MouseButton::Left;
        let is_right = button_state == ElementState::Pressed && button == MouseButton::Right;

        let mut dirty = DirtyFlags::NONE;
        if ctx
            .interaction
            .update_press_from_hit_map((cx, cy), button_state == ElementState::Pressed)
        {
            dirty.insert(DirtyFlags::CHROME.union(DirtyFlags::OVERLAY));
        }
        if is_left && try_handle_csd_press(&mut ctx, cx, cy) {
            self.windows.insert(window_id, ctx);
            return;
        }
        dirty.insert(self.dispatch_pointer_click(
            &mut ctx,
            button_state,
            button,
            is_left,
            is_right,
            cx,
            cy,
        ));
        if !dirty.is_empty() {
            ctx.interaction.sync_from_state(&self.state);
            ctx.mark_dirty_and_schedule(dirty);
        }
        self.windows.insert(window_id, ctx);
    }

    #[allow(clippy::too_many_arguments)]
    fn dispatch_pointer_click(
        &mut self,
        ctx: &mut WindowCtx,
        button_state: ElementState,
        button: MouseButton,
        is_left: bool,
        is_right: bool,
        cx: f32,
        cy: f32,
    ) -> DirtyFlags {
        let was_dt = self.state.devtools.open;
        match apply_context_menu_pointer(&mut self.state, cx, cy, is_right, is_left) {
            ContextMenuPointerOutcome::Ignored => {}
            ContextMenuPointerOutcome::Redraw => {
                if self.state.devtools.open != was_dt {
                    self.send_control_command(ShellControlCommand::SetDevToolsOpen {
                        open: self.state.devtools.open,
                    });
                }
                return DirtyFlags::OVERLAY.union(DirtyFlags::A11Y);
            }
            ContextMenuPointerOutcome::SavePage => {
                self.spawn_save_page_dialog(ctx);
                return DirtyFlags::OVERLAY;
            }
            ContextMenuPointerOutcome::Command(cmd) => {
                self.send_control_command(cmd);
                return DirtyFlags::CHROME
                    .union(DirtyFlags::OVERLAY)
                    .union(DirtyFlags::A11Y);
            }
        }
        let Some(hit) = ctx.last_layout.as_ref().map(|l| hit_test_shell(l, cx, cy)) else {
            return DirtyFlags::NONE;
        };
        if is_left && self.state.profile_switcher.open && is_profile_dismiss_hit(&hit) {
            self.state.toggle_profile_switcher();
            return DirtyFlags::OVERLAY.union(DirtyFlags::A11Y);
        }
        if is_left
            && let OverlayClickOutcome::Handled(maybe_cmd) = take_overlay_bar_click(
                &mut self.state,
                ctx.transform.width,
                ctx.last_layout.as_ref().map_or(0.0, |l| l.content.y as f32),
                cx,
                cy,
            )
        {
            if let Some(cmd) = maybe_cmd {
                self.send_control_command(cmd);
            }
            return DirtyFlags::OVERLAY.union(DirtyFlags::A11Y);
        }
        if let ShellHitTarget::ContentPane {
            local_x, local_y, ..
        } = hit
        {
            let (redraw, cmd) = dispatch_content_pane_button(
                &mut self.state,
                &ctx.transform,
                ctx.last_pointer_phys,
                ctx.last_layout.as_ref(),
                &ctx.interaction.hit_map,
                &mut ctx.interaction.active_dialog_request,
                &mut ctx.interaction.active_dialog_kind,
                &mut self.next_dialog_request_id,
                self.event_loop_proxy.as_ref(),
                Some(&ctx.window),
                &self.dialog_cancellation,
                &mut self.pending_commands,
                self.host_revision,
                &mut self.pending_inputs,
                button_state,
                button,
                local_x,
                local_y,
            );
            if let Some(cmd) = cmd {
                self.send_control_command(cmd);
            }
            return if redraw {
                DirtyFlags::CHROME.union(DirtyFlags::A11Y)
            } else {
                DirtyFlags::NONE
            };
        }
        if is_left {
            return match apply_chrome_left_click_with_layout(
                &mut self.state,
                ctx.last_layout.as_ref(),
                cx,
                cy,
                hit,
            ) {
                ChromeControlOutcome::None => DirtyFlags::NONE,
                ChromeControlOutcome::Redraw => DirtyFlags::CHROME.union(DirtyFlags::A11Y),
                ChromeControlOutcome::Command(cmd) => {
                    self.send_control_command(cmd);
                    DirtyFlags::CHROME.union(DirtyFlags::A11Y)
                }
            };
        }
        DirtyFlags::NONE
    }

    fn spawn_save_page_dialog(&mut self, ctx: &mut WindowCtx) {
        if ctx.interaction.active_dialog_request.is_some() {
            return;
        }
        let Some(proxy) = self.event_loop_proxy.clone() else {
            return;
        };
        let req_id = self.next_dialog_request_id;
        self.next_dialog_request_id = req_id.saturating_add(1);
        ctx.interaction.active_dialog_request = Some(req_id);
        ctx.interaction.active_dialog_kind = Some(PendingFileDialogKind::SavePage);
        let req = save_page_dialog_request();
        if let Err(err) = spawn_native_file_dialog(
            req_id,
            req,
            Some(&ctx.window),
            Arc::clone(&self.dialog_cancellation),
            proxy,
        ) {
            ctx.interaction.active_dialog_request = None;
            ctx.interaction.active_dialog_kind = None;
            self.init_error = Some(err);
        }
    }

    fn handle_pointer_moved(&mut self, window_id: WindowId, phys_x: f64, phys_y: f64) {
        let Some(ctx) = self.windows.get_mut(&window_id) else {
            return;
        };
        ctx.last_pointer_phys = (phys_x, phys_y);
        let (cx, cy) = ctx.transform.physical_to_css(phys_x as f32, phys_y as f32);
        let mut hover_changed = ctx.interaction.update_hover_from_hit_map((cx, cy));
        if self.state.context_menu.open && self.state.context_menu.update_hover(cx, cy) {
            hover_changed = true;
        }
        let next_cursor = ctx.interaction.desired_cursor_icon((cx, cy));
        ctx.sync_cursor(next_cursor);
        if hover_changed {
            ctx.mark_dirty_and_schedule(DirtyFlags::CHROME.union(DirtyFlags::OVERLAY));
        }
        if let Some(layout) = ctx.last_layout.as_ref()
            && let ShellHitTarget::ContentPane {
                local_x, local_y, ..
            } = hit_test_shell(layout, cx, cy)
        {
            self.pending_inputs.push(ViewerInputEvent::PointerMove {
                x: css_coord_u32(local_x),
                y: css_coord_u32(local_y),
            });
            self.flush_inputs_to_sideband();
        }
    }

    pub(super) fn handle_lifecycle_event(
        &mut self,
        event_loop: &ActiveEventLoop,
        window_id: WindowId,
        event: &WindowEvent,
    ) -> bool {
        match event {
            WindowEvent::CloseRequested => {
                if let Some(ctx) = self.windows.remove(&window_id) {
                    if let Some(req_id) = ctx.interaction.active_dialog_request {
                        self.dialog_cancellation.cancel(req_id);
                    }
                    self.canceled_targets
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .cancel_window(ctx.shell_window_id.0);
                    self.window_manager.close_window(ctx.shell_window_id);
                }
                if self.windows.is_empty() || self.primary_window_id == Some(window_id) {
                    self.dialog_cancellation
                        .cancel_all(1..self.next_dialog_request_id);
                    self.windows.clear();
                    self.sideband = None;
                    self.control_sender = None;
                    event_loop.exit();
                }
                true
            }
            WindowEvent::Resized(size) => {
                if let Some(ctx) = self.windows.get_mut(&window_id) {
                    ctx.pending_physical_size = Some((size.width, size.height));
                    ctx.dirty.insert(
                        DirtyFlags::SURFACE_RESIZE
                            .union(DirtyFlags::CHROME)
                            .union(DirtyFlags::CONTENT),
                    );
                    ctx.redraw_scheduled = true;
                    ctx.window.request_redraw();
                }
                true
            }
            WindowEvent::ScaleFactorChanged { scale_factor, .. } => {
                if let Some(shared) = self.shared_gpu.as_ref() {
                    shared.evict_scale_dependent_caches();
                }
                if let Some(ctx) = self.windows.get_mut(&window_id) {
                    let s = *scale_factor as f32;
                    if s.is_finite() && s > 0.0 {
                        ctx.transform.scale = s;
                    }
                    let size = ctx.window.inner_size();
                    ctx.pending_physical_size = Some((size.width, size.height));
                    ctx.dirty.insert(DirtyFlags::ALL);
                    ctx.redraw_scheduled = true;
                    ctx.window.request_redraw();
                }
                true
            }
            WindowEvent::ThemeChanged(theme) => {
                self.system_dark = *theme == Theme::Dark;
                for ctx in self.windows.values_mut() {
                    sync_window_theme(&ctx.window, &self.state, self.system_dark);
                    ctx.mark_dirty_and_schedule(DirtyFlags::CHROME.union(DirtyFlags::OVERLAY));
                }
                true
            }
            WindowEvent::Focused(focused) => {
                if !focused {
                    self.modifiers = ModifiersState::empty();
                    self.state.context_menu.close();
                    self.state.popovers.dismiss_all();
                }
                if let Some(ctx) = self.windows.get_mut(&window_id) {
                    ctx.focused = *focused;
                    if !focused {
                        let _ = ctx.interaction.clear_hover();
                        let _ = ctx.interaction.clear_press();
                        ctx.sync_cursor(CursorIcon::Default);
                        ctx.mark_dirty_and_schedule(DirtyFlags::CHROME.union(DirtyFlags::OVERLAY));
                    } else {
                        ctx.mark_dirty_and_schedule(DirtyFlags::CHROME.union(DirtyFlags::A11Y));
                    }
                }
                true
            }
            _ => false,
        }
    }

    pub(super) fn handle_input_event(
        &mut self,
        event_loop: &ActiveEventLoop,
        window_id: WindowId,
        event: WindowEvent,
    ) {
        match event {
            WindowEvent::ModifiersChanged(mods) => self.modifiers = mods.state(),
            WindowEvent::CursorMoved { position, .. } => {
                self.handle_pointer_moved(window_id, position.x, position.y);
            }
            WindowEvent::CursorLeft { .. } => {
                if let Some(ctx) = self.windows.get_mut(&window_id) {
                    let mut changed = ctx.interaction.clear_hover();
                    if self.state.context_menu.hovered_index.take().is_some() {
                        changed = true;
                    }
                    ctx.sync_cursor(CursorIcon::Default);
                    if changed {
                        ctx.mark_dirty_and_schedule(DirtyFlags::CHROME.union(DirtyFlags::OVERLAY));
                    }
                }
            }
            WindowEvent::PinchGesture { delta, phase, .. } => {
                self.handle_pinch_gesture(window_id, delta, phase);
            }
            WindowEvent::MouseInput { state, button, .. } => {
                self.handle_pointer_button(window_id, state, button);
                self.flush_inputs_to_sideband();
            }
            WindowEvent::MouseWheel { delta, .. } => {
                if let Some(ctx) = self.windows.get_mut(&window_id) {
                    let (cx, cy) = ctx.transform.physical_to_css(
                        ctx.last_pointer_phys.0 as f32,
                        ctx.last_pointer_phys.1 as f32,
                    );
                    if apply_chrome_wheel(
                        &mut self.state,
                        ctx.last_layout.as_ref(),
                        &mut ctx.interaction.springs.scroll,
                        ctx.transform.scale,
                        cx,
                        cy,
                        delta,
                    ) {
                        ctx.bump_layout_revision();
                        ctx.mark_dirty_and_schedule(DirtyFlags::CHROME.union(DirtyFlags::OVERLAY));
                    } else {
                        let (dx, dy) = scroll_delta_to_pixels(delta, ctx.transform.scale);
                        self.pending_inputs.push(ViewerInputEvent::Wheel { dx, dy });
                        self.flush_inputs_to_sideband();
                    }
                }
            }
            WindowEvent::KeyboardInput { event, .. } => {
                self.handle_key_event(event_loop, window_id, &event);
                self.flush_inputs_to_sideband();
            }
            WindowEvent::Ime(ime) => self.handle_ime_event(window_id, ime),
            WindowEvent::RedrawRequested => self.handle_redraw(event_loop, window_id),
            _ => {}
        }
    }

    fn handle_pinch_gesture(&mut self, window_id: WindowId, delta: f64, phase: TouchPhase) {
        let Some(ctx) = self.windows.get_mut(&window_id) else {
            return;
        };
        match phase {
            TouchPhase::Started => ctx.pinch_delta_accum = 0.0,
            TouchPhase::Moved if delta.is_finite() => {
                ctx.pinch_delta_accum += delta;
                let delta_milli = (ctx.pinch_delta_accum * 1000.0)
                    .round()
                    .clamp(-4750.0, 4750.0) as i32;
                if delta_milli.abs() >= 25
                    && let Some(tab_id) =
                        self.state.active_workspace().and_then(|w| w.active_tab_id)
                {
                    ctx.pinch_delta_accum = 0.0;
                    self.send_control_command(ShellControlCommand::SetZoom {
                        tab_id,
                        delta_milli,
                    });
                }
            }
            _ => ctx.pinch_delta_accum = 0.0,
        }
    }

    fn handle_ime_event(&mut self, window_id: WindowId, ime: Ime) {
        match ime {
            Ime::Preedit(text, _) => {
                if apply_ime_preedit(&mut self.state, &mut self.ime_preedit_active, Some(text))
                    && let Some(ctx) = self.windows.get_mut(&window_id)
                {
                    ctx.mark_dirty_and_schedule(DirtyFlags::CHROME.union(DirtyFlags::A11Y));
                }
            }
            Ime::Disabled => {
                if apply_ime_preedit(&mut self.state, &mut self.ime_preedit_active, None)
                    && let Some(ctx) = self.windows.get_mut(&window_id)
                {
                    ctx.mark_dirty_and_schedule(DirtyFlags::CHROME.union(DirtyFlags::A11Y));
                }
            }
            Ime::Commit(text) => {
                self.ime_preedit_active = false;
                match apply_ime_commit(&mut self.state, text) {
                    ImeCommitOutcome::None => {}
                    ImeCommitOutcome::Redraw => {
                        if let Some(ctx) = self.windows.get_mut(&window_id) {
                            ctx.mark_dirty_and_schedule(DirtyFlags::CHROME.union(DirtyFlags::A11Y));
                        }
                    }
                    ImeCommitOutcome::PageText(text) => {
                        self.pending_inputs
                            .push(ViewerInputEvent::TextInput { text });
                        self.flush_inputs_to_sideband();
                    }
                }
            }
            Ime::Enabled => {}
        }
    }

    fn handle_redraw(&mut self, event_loop: &ActiveEventLoop, window_id: WindowId) {
        let (async_dirty, cmds) = drain_async_feedback(
            &mut self.state,
            &mut self.pending_commands,
            &self.control_outcomes,
            &self.settings_errors,
            &self.a11y_actions,
        );
        for cmd in cmds {
            self.send_control_command(cmd);
        }
        let Some(mut ctx) = self.windows.remove(&window_id) else {
            return;
        };
        ctx.redraw_scheduled = false;
        if async_dirty {
            ctx.dirty
                .insert(DirtyFlags::CHROME.union(DirtyFlags::OVERLAY));
        }
        if let Err(err) = render_window_frame(
            &mut self.state,
            &mut ctx,
            self.system_dark,
            self.latest_web_frame.as_ref(),
            self.sideband.as_ref(),
            &mut self.last_a11y_tree,
            &mut self.render_pass_count,
            &mut self.skipped_present_retry,
        ) {
            self.init_error = Some(err);
            self.windows.insert(window_id, ctx);
            event_loop.exit();
            return;
        }
        self.windows.insert(window_id, ctx);
    }
}

fn try_handle_csd_press(ctx: &mut WindowCtx, cx: f32, cy: f32) -> bool {
    let Some(entry) = ctx.interaction.hit_map.hit_test(cx, cy) else {
        return false;
    };
    match &entry.target {
        FrameHitTarget::ResizeEdge(dir) => {
            let _ = ctx.window.drag_resize_window(*dir);
            true
        }
        FrameHitTarget::TitlebarDrag => {
            let now = Instant::now();
            if ctx
                .last_titlebar_click
                .is_some_and(|t| now.duration_since(t).as_millis() <= DOUBLE_CLICK_MS)
            {
                ctx.last_titlebar_click = None;
                ctx.window.set_maximized(!ctx.window.is_maximized());
            } else {
                ctx.last_titlebar_click = Some(now);
                let _ = ctx.window.drag_window();
            }
            true
        }
        _ => false,
    }
}
