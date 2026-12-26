//! Window lifecycle, pinch-zoom, IME, and redraw handlers for [`ShellApp`].

use axp_browser_present::ViewerInputEvent;
use axp_browser_proto::ShellControlCommand;
use winit::event::{Ime, TouchPhase, WindowEvent};
use winit::event_loop::ActiveEventLoop;
use winit::keyboard::ModifiersState;
use winit::window::{CursorIcon, Theme, WindowId};

use crate::app_events::drain_async_feedback;
use crate::app_windows::{
    DirtyFlags, ImeCommitOutcome, apply_ime_commit, apply_ime_preedit, render_window_frame,
    sync_window_theme,
};

use super::handler::ShellApp;

impl ShellApp {
    pub(super) fn handle_lifecycle_event(
        &mut self,
        event_loop: &ActiveEventLoop,
        window_id: WindowId,
        event: &WindowEvent,
    ) -> bool {
        match event {
            WindowEvent::CloseRequested => {
                if let Some(ctx) = self.windows.remove(&window_id) {
                    ctx.window.set_visible(false);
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
                    for ctx in self.windows.values() {
                        ctx.window.set_visible(false);
                    }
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
                        ctx.home_search_dragging = false;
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

    pub(super) fn handle_pinch_gesture(
        &mut self,
        window_id: WindowId,
        delta: f64,
        phase: TouchPhase,
    ) {
        let Some(ctx) = self.windows.get_mut(&window_id) else {
            return;
        };
        match phase {
            TouchPhase::Started => ctx.pinch_delta_accum = 0.0,
            TouchPhase::Moved if delta.is_finite() => {
                const MAX_ZOOM_DELTA_MILLI: f64 = 4000.0;
                ctx.pinch_delta_accum += delta;
                let delta_milli = (ctx.pinch_delta_accum * 1000.0)
                    .round()
                    .clamp(-MAX_ZOOM_DELTA_MILLI, MAX_ZOOM_DELTA_MILLI)
                    as i32;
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

    pub(super) fn handle_ime_event(&mut self, window_id: WindowId, ime: Ime) {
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

    pub(super) fn handle_redraw(&mut self, event_loop: &ActiveEventLoop, window_id: WindowId) {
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
