//! Pointer click, context menu, secondary text-field key, and smooth wheel helpers for [`crate::ShellApp`].

use axp_browser_present::ViewerInputEvent;
use axp_browser_proto::ShellControlCommand;
use winit::event::{ElementState, KeyEvent, MouseScrollDelta};
use winit::keyboard::{Key, ModifiersState, NamedKey};

use crate::context_menu::ContextMenuAction;
use crate::file_dialog::{FileDialogFilter, FileDialogMode, FileDialogRequest};
use crate::interaction::SmoothScrollState;
use crate::internal_pages::{
    handle_internal_key, is_internal_url, open_or_focus_settings, toggle_theme_mode,
};
use crate::model::ShellState;
use crate::shell::layout::{
    ChromeControlOutcome, PixelRect, ShellHitTarget, ShellLayout, apply_chrome_control_click,
    apply_modal_dialog_left_click, apply_popover_left_click, hit_test_shell_control,
};

/// Build the default [`FileDialogRequest`] for saving the active page as HTML.
pub(crate) fn save_page_dialog_request() -> FileDialogRequest {
    FileDialogRequest {
        mode: FileDialogMode::SaveFile,
        title: "Save Page As".to_owned(),
        default_path: Some(std::path::PathBuf::from("page.html")),
        filters: vec![FileDialogFilter {
            name: "HTML Documents".to_owned(),
            extensions: vec!["html".to_owned(), "htm".to_owned()],
        }],
    }
}

/// Outcome of handling a pointer event against the right-click context menu.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ContextMenuPointerOutcome {
    Ignored,
    Redraw,
    SavePage,
    Command(ShellControlCommand),
}

/// Handle a pointer button press for the right-click context menu.
///
/// Right-click opens the menu at `(x, y)`. Left-click dispatches the hit action
/// (or closes the menu when clicking outside).
pub(crate) fn apply_context_menu_pointer(
    state: &mut ShellState,
    x: f32,
    y: f32,
    is_right_press: bool,
    is_left_press: bool,
) -> ContextMenuPointerOutcome {
    if is_right_press {
        state.context_menu.open_at(x, y, None);
        return ContextMenuPointerOutcome::Redraw;
    }
    if is_left_press && state.context_menu.open {
        if let Some(action) = state.context_menu.hit_test(x, y) {
            let active_tab_id = state.active_workspace().and_then(|w| w.active_tab_id);
            let nav_cmd = match (&action, active_tab_id) {
                (ContextMenuAction::Back, Some(tab_id)) => {
                    Some(ShellControlCommand::Back { tab_id })
                }
                (ContextMenuAction::Forward, Some(tab_id)) => {
                    Some(ShellControlCommand::Forward { tab_id })
                }
                (ContextMenuAction::Reload, Some(tab_id)) => {
                    Some(ShellControlCommand::Reload { tab_id })
                }
                _ => None,
            };
            let is_save = matches!(action, ContextMenuAction::SavePage);
            if let Some(copied) = crate::context_menu::ContextMenuState::apply_action(state, action)
            {
                state.last_copied_url = Some(crate::text_input::strip_url_credentials(&copied));
            }
            if let Some(cmd) = nav_cmd {
                return ContextMenuPointerOutcome::Command(cmd);
            }
            return if is_save {
                ContextMenuPointerOutcome::SavePage
            } else {
                ContextMenuPointerOutcome::Redraw
            };
        }
        state.context_menu.close();
        return ContextMenuPointerOutcome::Redraw;
    }
    ContextMenuPointerOutcome::Ignored
}

/// Handle a key event while the top-bar profile switcher popover is open.
pub(crate) fn apply_profile_switcher_key(state: &mut ShellState, event: &KeyEvent) -> bool {
    match &event.logical_key {
        Key::Named(NamedKey::Escape) => {
            state.toggle_profile_switcher();
            true
        }
        Key::Named(NamedKey::Backspace) => {
            let mut query = state.profile_switcher.query.clone();
            if query.pop().is_some() {
                state.set_profile_switcher_query(query);
                true
            } else {
                false
            }
        }
        _ => {
            let text = event.text.as_deref().or(match &event.logical_key {
                Key::Character(s) => Some(s.as_str()),
                _ => None,
            });
            let Some(text) = text else {
                return false;
            };
            let printable: String = text.chars().filter(|c| !c.is_control()).collect();
            if printable.is_empty() {
                return false;
            }
            let mut query = state.profile_switcher.query.clone();
            query.push_str(&printable);
            state.set_profile_switcher_query(query);
            true
        }
    }
}

/// Handle a key event while the Find-in-Page bar is open.
pub(crate) fn apply_find_bar_key(
    state: &mut ShellState,
    modifiers: ModifiersState,
    event: &KeyEvent,
) -> bool {
    if !state.find_bar.open || event.state != ElementState::Pressed {
        return false;
    }
    match &event.logical_key {
        Key::Named(NamedKey::Escape) => {
            state.close_find_bar();
            true
        }
        Key::Named(NamedKey::Enter) => {
            if modifiers.shift_key() {
                state.find_prev();
            } else {
                state.find_next();
            }
            true
        }
        Key::Named(NamedKey::Backspace) => {
            let mut q = state.find_bar.query.clone();
            if q.pop().is_some() {
                state.set_find_query(q);
            }
            true
        }
        _ => {
            if modifiers.control_key() || modifiers.super_key() || modifiers.alt_key() {
                return false;
            }
            let text = event.text.as_deref().or(match &event.logical_key {
                Key::Character(s) => Some(s.as_str()),
                _ => None,
            });
            let Some(text) = text else {
                return false;
            };
            let printable: String = text.chars().filter(|c| !c.is_control()).collect();
            if printable.is_empty() {
                return false;
            }
            let mut q = state.find_bar.query.clone();
            q.push_str(&printable);
            state.set_find_query(q);
            true
        }
    }
}

/// Handle a key event while the custom Adblock rule editor on `browsr://settings` is focused.
pub(crate) fn apply_internal_editor_key(state: &mut ShellState, event: &KeyEvent) -> bool {
    let is_bs = matches!(event.logical_key, Key::Named(NamedKey::Backspace));
    let is_en = matches!(event.logical_key, Key::Named(NamedKey::Enter));
    let is_esc = matches!(event.logical_key, Key::Named(NamedKey::Escape));
    let txt = event.text.as_deref().or(match &event.logical_key {
        Key::Character(s) => Some(s.as_str()),
        _ => None,
    });
    handle_internal_key(state, txt, is_bs, is_en, is_esc)
}

/// Translate a non-chrome key press into sideband [`ViewerInputEvent`] messages.
pub(crate) fn translate_page_key(event: &KeyEvent, out: &mut Vec<ViewerInputEvent>) {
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
    out.push(ViewerInputEvent::KeyDown { key: key_name });
    if let Some(text) = &event.text {
        let s: String = text.chars().filter(|ch| !ch.is_control()).collect();
        if !s.is_empty() {
            out.push(ViewerInputEvent::TextInput { text: s });
        }
    }
}

/// Outcome of handling a left-click against browser chrome elements.
pub(crate) enum ChromeClickOutcome {
    None,
    Redraw,
    Command(ShellControlCommand),
    Takeover { tab_id: u64, agent_active: bool },
}

/// Dispatch a left-click on a chrome [`ShellHitTarget`].
pub(crate) fn apply_chrome_left_click(
    state: &mut ShellState,
    hit: ShellHitTarget,
) -> ChromeClickOutcome {
    match hit {
        ShellHitTarget::Tab(tab_id) => {
            state.custom_rule_editor_focused = false;
            state.internal_page_scroll_y = 0;
            let profile_id = state.active_profile_id.clone();
            if let Some(ws_id) = state.active_workspace().map(|ws| ws.id.clone()) {
                let _ = state.switch_to(&profile_id, &ws_id, Some(tab_id));
            }
            ChromeClickOutcome::Command(ShellControlCommand::ActivateTab { tab_id })
        }
        ShellHitTarget::Omnibox => {
            state.custom_rule_editor_focused = false;
            state.omnibox.focused = true;
            ChromeClickOutcome::Redraw
        }
        ShellHitTarget::ThemeToggle => {
            toggle_theme_mode(state);
            ChromeClickOutcome::Redraw
        }
        ShellHitTarget::SettingsButton => {
            state.internal_page_scroll_y = 0;
            open_or_focus_settings(state);
            ChromeClickOutcome::Redraw
        }
        ShellHitTarget::Home => {
            state.internal_page_scroll_y = 0;
            state.open_home();
            ChromeClickOutcome::Redraw
        }
        ShellHitTarget::NewTabButton => {
            state.internal_page_scroll_y = 0;
            state.open_tab("New Tab", "about:blank");
            ChromeClickOutcome::Redraw
        }
        ShellHitTarget::LayoutToggle => {
            state.cycle_tab_layout();
            ChromeClickOutcome::Redraw
        }
        ShellHitTarget::ProfileButton => {
            state.toggle_profile_switcher();
            ChromeClickOutcome::Redraw
        }
        ShellHitTarget::ProfileSwitcherItem(profile_id) => {
            if state.select_profile(&profile_id) {
                state.custom_rule_editor_focused = false;
                ChromeClickOutcome::Redraw
            } else {
                ChromeClickOutcome::None
            }
        }
        ShellHitTarget::TakeoverBanner => {
            let Some(ws) = state.active_workspace_mut() else {
                return ChromeClickOutcome::None;
            };
            let Some(active_id) = ws.active_tab_id else {
                return ChromeClickOutcome::None;
            };
            let Some(tab) = ws.tabs.iter_mut().find(|t| t.tab_id == active_id) else {
                return ChromeClickOutcome::None;
            };
            tab.agent_active = !tab.agent_active;
            ChromeClickOutcome::Takeover {
                tab_id: tab.tab_id,
                agent_active: tab.agent_active,
            }
        }
        ShellHitTarget::DevToolsTab(tab) => {
            state.devtools.set_active_tab(tab);
            ChromeClickOutcome::Redraw
        }
        ShellHitTarget::ContentPane { .. }
        | ShellHitTarget::ChromeBackground
        | ShellHitTarget::DevToolsBody => ChromeClickOutcome::None,
    }
}

/// Dispatch a left-click against modal dialogs, popovers, toolbar/sidebar controls,
/// or fallback chrome elements (`tabs`, `omnibox`, etc.).
pub(crate) fn apply_chrome_left_click_with_layout(
    state: &mut ShellState,
    layout: Option<&ShellLayout>,
    cx: f32,
    cy: f32,
    hit: ShellHitTarget,
) -> ChromeControlOutcome {
    if state.modal_dialog.is_open()
        && let Some(layout) = layout
    {
        let viewport = PixelRect {
            x: 0,
            y: 0,
            width: layout.window_w,
            height: layout.window_h,
        };
        return apply_modal_dialog_left_click(state, viewport, cx, cy);
    }
    if state.popovers.is_open()
        && let Some(layout) = layout
    {
        return apply_popover_left_click(state, layout, cx, cy);
    }
    if let Some(ctrl_hit) = layout.and_then(|l| hit_test_shell_control(l, cx, cy)) {
        return apply_chrome_control_click(state, ctrl_hit);
    }
    match apply_chrome_left_click(state, hit) {
        ChromeClickOutcome::None => ChromeControlOutcome::None,
        ChromeClickOutcome::Redraw => ChromeControlOutcome::Redraw,
        ChromeClickOutcome::Command(cmd) => ChromeControlOutcome::Command(cmd),
        ChromeClickOutcome::Takeover {
            tab_id,
            agent_active,
        } => {
            let cmd = if agent_active {
                ShellControlCommand::ResumeAgent { tab_id }
            } else {
                ShellControlCommand::TakeOver { tab_id }
            };
            ChromeControlOutcome::Command(cmd)
        }
    }
}

const MAX_INTERNAL_SCROLL_Y: f32 = 10_000.0;

/// Apply a wheel event to chrome popovers, docks, or internal pages using smooth sub-pixel scroll.
pub(crate) fn apply_chrome_wheel(
    state: &mut ShellState,
    layout: Option<&ShellLayout>,
    scroll: &mut SmoothScrollState,
    scale: f32,
    cx: f32,
    cy: f32,
    delta: MouseScrollDelta,
) -> bool {
    let s = if scale.is_finite() && scale > 0.0 {
        scale
    } else {
        1.0
    };
    let dy_css = match delta {
        MouseScrollDelta::LineDelta(_, ly) => -ly * 48.0,
        MouseScrollDelta::PixelDelta(pos) if pos.y.is_finite() => -(pos.y as f32) / s,
        MouseScrollDelta::PixelDelta(_) => 0.0,
    };
    let row_delta = if dy_css > 0.5 {
        1
    } else if dy_css < -0.5 {
        -1
    } else {
        0
    };
    if state.profile_switcher.open
        && layout
            .and_then(|l| l.profile_switcher_popover)
            .is_some_and(|p| p.contains(cx, cy))
    {
        if row_delta != 0 {
            state.scroll_profile_switcher(row_delta);
            return true;
        }
        return false;
    }
    if state.devtools.open
        && let Some(dock) = layout.and_then(|l| l.devtools_dock)
        && dock.contains(cx, cy)
    {
        if row_delta != 0 {
            let visible =
                usize::try_from((dock.height.saturating_sub(56) / 18).max(1)).unwrap_or(1);
            state.devtools.scroll_rows(row_delta, visible);
            return true;
        }
        return false;
    }
    if state.active_tab().is_some_and(|t| is_internal_url(&t.url))
        && layout.is_none_or(|l| l.content.contains(cx, cy))
    {
        scroll.max_offset_px = MAX_INTERNAL_SCROLL_Y;
        match delta {
            MouseScrollDelta::PixelDelta(pos) if pos.y.is_finite() => {
                scroll.apply_pixel_delta(-(pos.y as f32) / s);
            }
            MouseScrollDelta::LineDelta(_, ly) if ly.is_finite() => {
                scroll.apply_line_delta(ly, 48.0);
            }
            _ => {}
        }
        state.internal_page_scroll_y =
            scroll.offset_px.round().clamp(0.0, MAX_INTERNAL_SCROLL_Y) as u32;
        return true;
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tab_click_emits_activate_tab_command() {
        let mut state = ShellState::new("default", Some("browsr://home"));
        state.apply_host_tab_sync(
            &[
                (1, "Home".to_owned(), "browsr://home".to_owned()),
                (2, "Docs".to_owned(), "https://example.com".to_owned()),
            ],
            Some(1),
        );
        let outcome =
            apply_chrome_left_click_with_layout(&mut state, None, 0.0, 0.0, ShellHitTarget::Tab(2));
        assert_eq!(
            outcome,
            ChromeControlOutcome::Command(ShellControlCommand::ActivateTab { tab_id: 2 })
        );
    }
}
