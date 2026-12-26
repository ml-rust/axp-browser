//! Window lifecycle, pointer, keyboard, pinch, IME, and redraw handlers for [`ShellApp`].

use std::sync::Arc;

use axp_browser_present::ViewerInputEvent;
use axp_browser_proto::{LastTabCloseBehavior, ShellControlCommand};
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
    apply_internal_editor_key, apply_modal_dialog_key, apply_omnibox_pointer_click,
    apply_popover_key, apply_primary_shortcut, apply_profile_switcher_key, is_new_window_shortcut,
    next_omnibox_click_count, omnibox_byte_index_at_x, save_page_dialog_request,
    translate_page_key, try_handle_csd_press,
};
use crate::app_windows::{
    DirtyFlags, ImeCommitOutcome, WindowCtx, apply_ime_commit, apply_ime_preedit,
    dispatch_content_pane_button, render_window_frame, sync_window_theme,
};
use crate::file_dialog::spawn_native_file_dialog;
use crate::interaction::{FrameHitTarget, PendingFileDialogKind};
use crate::omnibox::{OmniboxKeyOutcome, handle_omnibox_key};
use crate::shell::layout::{
    ChromeControlOutcome, PixelRect, ShellHitTarget, apply_modal_dialog_left_click,
    apply_popover_left_click, hit_test_shell,
};
use crate::text_input::ClipboardBackend;

use super::handler::ShellApp;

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
            if let Some(outcome) =
                apply_modal_dialog_key(&mut self.state, self.modifiers, event, &mut self.clipboard)
            {
                dirty = self.finish_chrome_control_outcome(
                    outcome,
                    DirtyFlags::CHROME
                        .union(DirtyFlags::OVERLAY)
                        .union(DirtyFlags::A11Y),
                );
            }
        } else if event.state == ElementState::Pressed && self.state.popovers.is_open() {
            if let Some(outcome) = apply_popover_key(&mut self.state, event, &mut self.clipboard) {
                dirty = self.finish_chrome_control_outcome(
                    outcome,
                    DirtyFlags::CHROME
                        .union(DirtyFlags::OVERLAY)
                        .union(DirtyFlags::A11Y),
                );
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
                PrimaryShortcutOutcome::CloseWindow { tab_id } => {
                    if let Some(tid) = tab_id {
                        self.send_control_command(ShellControlCommand::CloseTab { tab_id: tid });
                    }
                    self.windows.clear();
                    self.sideband = None;
                    self.control_sender = None;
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
        event_loop: &ActiveEventLoop,
        window_id: WindowId,
        button_state: ElementState,
        button: MouseButton,
    ) {
        let Some(mut ctx) = self.windows.remove(&window_id) else {
            return;
        };
        if button_state == ElementState::Released && button == MouseButton::Left {
            ctx.omnibox_dragging = false;
        }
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
        if is_left && self.try_close_window_on_last_tab_close_hit(&ctx, cx, cy) {
            self.windows.clear();
            self.sideband = None;
            self.control_sender = None;
            event_loop.exit();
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

    fn try_close_window_on_last_tab_close_hit(
        &mut self,
        ctx: &WindowCtx,
        cx: f32,
        cy: f32,
    ) -> bool {
        if self.state.modal_dialog.is_open() || self.state.popovers.is_open() {
            return false;
        }
        if self.state.settings.last_tab_close_behavior != LastTabCloseBehavior::CloseWindow {
            return false;
        }
        let Some(entry) = ctx.interaction.hit_map.hit_test(cx, cy) else {
            return false;
        };
        let FrameHitTarget::TabClose(tab_id) = entry.target else {
            return false;
        };
        let is_last = self
            .state
            .active_workspace()
            .is_some_and(|ws| ws.tabs.len() <= 1 && ws.tabs.iter().any(|t| t.tab_id == tab_id));
        if is_last {
            self.send_control_command(ShellControlCommand::CloseTab { tab_id });
            true
        } else {
            false
        }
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
        if let Some(flags) = self.dispatch_context_menu_click(ctx, is_left, is_right, cx, cy) {
            return flags;
        }
        if is_left && let Some(flags) = self.try_dispatch_overlay_or_tab_close_click(ctx, cx, cy) {
            return flags;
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
            let (redraw, cmds) = dispatch_content_pane_button(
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
            for cmd in cmds {
                self.send_control_command(cmd);
            }
            return if redraw {
                DirtyFlags::CHROME.union(DirtyFlags::A11Y)
            } else {
                DirtyFlags::NONE
            };
        }
        if is_left {
            return self.dispatch_left_chrome_click(ctx, hit, cx, cy);
        }
        DirtyFlags::NONE
    }

    fn dispatch_context_menu_click(
        &mut self,
        ctx: &mut WindowCtx,
        is_left: bool,
        is_right: bool,
        cx: f32,
        cy: f32,
    ) -> Option<DirtyFlags> {
        let was_dt = self.state.devtools.open;
        match apply_context_menu_pointer(
            &mut self.state,
            ctx.last_layout.as_ref(),
            &mut self.clipboard,
            cx,
            cy,
            is_right,
            is_left,
        ) {
            ContextMenuPointerOutcome::Ignored => None,
            ContextMenuPointerOutcome::Redraw => {
                if self.state.devtools.open != was_dt {
                    self.send_control_command(ShellControlCommand::SetDevToolsOpen {
                        open: self.state.devtools.open,
                    });
                }
                Some(
                    DirtyFlags::CHROME
                        .union(DirtyFlags::OVERLAY)
                        .union(DirtyFlags::A11Y),
                )
            }
            ContextMenuPointerOutcome::SavePage => {
                self.spawn_save_page_dialog(ctx);
                Some(DirtyFlags::OVERLAY)
            }
            ContextMenuPointerOutcome::Command(cmd) => {
                self.send_control_command(cmd);
                Some(
                    DirtyFlags::CHROME
                        .union(DirtyFlags::OVERLAY)
                        .union(DirtyFlags::A11Y),
                )
            }
        }
    }

    fn dispatch_left_chrome_click(
        &mut self,
        ctx: &mut WindowCtx,
        hit: ShellHitTarget,
        cx: f32,
        cy: f32,
    ) -> DirtyFlags {
        if matches!(hit, ShellHitTarget::Omnibox)
            && !self.state.modal_dialog.is_open()
            && !self.state.popovers.is_open()
            && let Some(layout) = ctx.last_layout.as_ref()
            && crate::shell::layout::hit_test_shell_control(layout, cx, cy).is_none()
        {
            let click_count = next_omnibox_click_count(&mut ctx.last_omnibox_click, cx, cy);
            ctx.omnibox_dragging = apply_omnibox_pointer_click(
                &mut self.state,
                layout,
                cx,
                click_count,
                self.modifiers.shift_key(),
            );
            return DirtyFlags::CHROME.union(DirtyFlags::A11Y);
        }
        let prev_copied = self.state.last_copied_url.take();
        let outcome = apply_chrome_left_click_with_layout(
            &mut self.state,
            ctx.last_layout.as_ref(),
            cx,
            cy,
            hit,
        );
        if let Some(ref url) = self.state.last_copied_url {
            self.clipboard.set_text(url);
        } else {
            self.state.last_copied_url = prev_copied;
        }
        self.finish_chrome_control_outcome(outcome, DirtyFlags::CHROME.union(DirtyFlags::A11Y))
    }

    fn try_dispatch_overlay_or_tab_close_click(
        &mut self,
        ctx: &WindowCtx,
        cx: f32,
        cy: f32,
    ) -> Option<DirtyFlags> {
        let prev_copied = self.state.last_copied_url.take();
        let res = dispatch_overlay_or_tab_close_left_click(
            &mut self.state,
            ctx.last_layout.as_ref(),
            &ctx.interaction.hit_map,
            cx,
            cy,
        );
        if let Some(ref url) = self.state.last_copied_url {
            self.clipboard.set_text(url);
        } else {
            self.state.last_copied_url = prev_copied;
        }
        let (outcome, flags) = res?;
        Some(self.finish_chrome_control_outcome(outcome, flags))
    }

    fn finish_chrome_control_outcome(
        &mut self,
        outcome: ChromeControlOutcome,
        flags: DirtyFlags,
    ) -> DirtyFlags {
        match outcome {
            ChromeControlOutcome::None => DirtyFlags::NONE,
            ChromeControlOutcome::Redraw => flags,
            ChromeControlOutcome::Command(cmd) => {
                self.send_control_command(cmd);
                flags
            }
        }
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
        if ctx.omnibox_dragging
            && self.state.omnibox.focused
            && let Some(layout) = ctx.last_layout.as_ref()
        {
            let byte_idx = omnibox_byte_index_at_x(&self.state.omnibox.input, cx, layout);
            self.state.omnibox.input.set_caret(byte_idx, true);
            ctx.mark_dirty_and_schedule(DirtyFlags::CHROME);
            return;
        }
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
                        ctx.omnibox_dragging = false;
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
                self.handle_pointer_button(event_loop, window_id, state, button);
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
            &mut self.web_pane_valid,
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

fn dispatch_overlay_or_tab_close_left_click(
    state: &mut crate::model::ShellState,
    layout: Option<&crate::shell::layout::ShellLayout>,
    hit_map: &crate::interaction::FrameHitMap,
    cx: f32,
    cy: f32,
) -> Option<(ChromeControlOutcome, DirtyFlags)> {
    let overlay_flags = DirtyFlags::CHROME
        .union(DirtyFlags::OVERLAY)
        .union(DirtyFlags::A11Y);
    if state.modal_dialog.is_open()
        && let Some(layout) = layout
    {
        let viewport = PixelRect {
            x: 0,
            y: 0,
            width: layout.window_w,
            height: layout.window_h,
        };
        return Some((
            apply_modal_dialog_left_click(state, viewport, cx, cy),
            overlay_flags,
        ));
    }
    if state.popovers.is_open()
        && let Some(layout) = layout
    {
        return Some((
            apply_popover_left_click(state, layout, cx, cy),
            overlay_flags,
        ));
    }
    if let Some(entry) = hit_map.hit_test(cx, cy)
        && let FrameHitTarget::TabClose(tab_id) = entry.target
    {
        return Some((
            ChromeControlOutcome::Command(ShellControlCommand::CloseTab { tab_id }),
            DirtyFlags::CHROME.union(DirtyFlags::A11Y),
        ));
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::interaction::FrameHitMap;
    use crate::model::ShellState;
    use crate::shell::control_hit::{
        POPOVER_HEADER_H_PX, POPOVER_PAD_PX, POPOVER_ROW_H_PX, POPOVER_SEP_H_PX,
        active_popover_rect_for_state,
    };
    use crate::shell::layout::compute_shell_layout;

    #[test]
    fn tab_close_hit_emits_close_tab_command() {
        let mut state = ShellState::new("default", Some("browsr://home"));
        state.apply_host_tab_sync(
            &[
                (1, "Home".to_owned(), "browsr://home".to_owned()),
                (2, "Docs".to_owned(), "https://example.com".to_owned()),
            ],
            Some(2),
        );
        let layout = compute_shell_layout(&state, 1280, 800);
        let mut hit_map = FrameHitMap::new();
        hit_map.populate_from_layout_with_internal(&layout, &state, 1, Vec::new());
        let close_entry = hit_map
            .entries
            .iter()
            .find(|e| matches!(e.target, FrameHitTarget::TabClose(2)))
            .expect("TabClose(2) hit entry");
        let cx = close_entry.rect.x as f32 + close_entry.rect.width as f32 * 0.5;
        let cy = close_entry.rect.y as f32 + close_entry.rect.height as f32 * 0.5;
        let (outcome, _) =
            dispatch_overlay_or_tab_close_left_click(&mut state, Some(&layout), &hit_map, cx, cy)
                .expect("handled tab close");
        assert_eq!(
            outcome,
            ChromeControlOutcome::Command(ShellControlCommand::CloseTab { tab_id: 2 })
        );
    }

    #[test]
    fn popover_click_over_content_pane_dispatches_popover_action() {
        let mut state = ShellState::new("default", Some("browsr://home"));
        state.apply_host_tab_sync(
            &[(1, "Home".to_owned(), "browsr://home".to_owned())],
            Some(1),
        );
        state.popovers.open("extensions-pop");
        let layout = compute_shell_layout(&state, 1280, 800);
        let hit_map = FrameHitMap::new();
        let pop_rect = active_popover_rect_for_state("extensions-pop", &state, &layout)
            .expect("extensions popover");
        let spec = crate::popovers::menu_spec_for_state("extensions-pop", &state).expect("spec");
        let mut cursor_y = pop_rect.y + POPOVER_PAD_PX + POPOVER_HEADER_H_PX;
        let mut manage_y = cursor_y + POPOVER_ROW_H_PX / 2;
        for row in &spec.rows {
            match row {
                crate::popovers::DynamicMenuRowKind::Separator => {
                    cursor_y += POPOVER_SEP_H_PX;
                }
                crate::popovers::DynamicMenuRowKind::Action { target, .. } => {
                    if target == "extensions" {
                        manage_y = cursor_y + POPOVER_ROW_H_PX / 2;
                    }
                    cursor_y += POPOVER_ROW_H_PX;
                }
            }
        }
        let cx = (pop_rect.x + pop_rect.width / 2) as f32;
        let cy = manage_y as f32;
        assert!(
            matches!(
                hit_test_shell(&layout, cx, cy),
                ShellHitTarget::ContentPane { .. }
            ),
            "popover row floats over ContentPane"
        );
        let _ = state.drain_control_commands();
        let (outcome, _) =
            dispatch_overlay_or_tab_close_left_click(&mut state, Some(&layout), &hit_map, cx, cy)
                .expect("popover click must intercept before ContentPane");
        assert_eq!(outcome, ChromeControlOutcome::Redraw);
        assert!(!state.popovers.is_open());
        let cmds = state.drain_control_commands();
        assert!(
            cmds.iter().any(|c| matches!(
                c,
                ShellControlCommand::CreateTab { url: Some(u) } if u == "browsr://extensions"
            )),
            "Manage extensions must emit CreateTab(browsr://extensions), got {cmds:?}"
        );
    }
}
