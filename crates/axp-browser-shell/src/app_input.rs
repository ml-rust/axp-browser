//! Keyboard shortcut, profile switcher, and internal-page input helpers for [`ShellApp`].

use axp_browser_present::ViewerInputEvent;
use winit::event::{ElementState, KeyEvent};
use winit::keyboard::{Key, ModifiersState, NamedKey};

use crate::app::ShellLaunchConfig;
use crate::internal_pages::{handle_internal_key, open_or_focus_settings};
use crate::model::{ShellState, SplitAxis};

impl std::fmt::Debug for ShellLaunchConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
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
        }
    }
}

/// Apply a primary-modifier keyboard shortcut (`Ctrl`/`Cmd`), returning `true` when handled.
pub(crate) fn apply_primary_shortcut(
    state: &mut ShellState,
    modifiers: ModifiersState,
    event: &KeyEvent,
) -> bool {
    if event.state != ElementState::Pressed || event.repeat || modifiers.alt_key() {
        return false;
    }
    let primary = modifiers.control_key() || modifiers.super_key();
    if !primary {
        return false;
    }
    let Key::Character(ref ch) = event.logical_key else {
        return false;
    };
    let handled = match ch.to_ascii_lowercase().as_str() {
        "a" if modifiers.shift_key() => {
            state.ai_drawer.toggle();
            true
        }
        "k" => {
            state.toggle_command_palette();
            true
        }
        "t" => {
            state.open_tab("New Tab", "about:blank");
            true
        }
        "w" => {
            if let Some(tid) = state.active_workspace().and_then(|w| w.active_tab_id) {
                state.close_tab(tid);
            }
            true
        }
        "f" => {
            state.toggle_find_bar();
            true
        }
        "l" => {
            state.omnibox.focused = true;
            true
        }
        "\\" => {
            let _ = state.split_active_tab(SplitAxis::Horizontal, "about:blank");
            true
        }
        "," => {
            open_or_focus_settings(state);
            true
        }
        _ => false,
    };
    if handled {
        state.custom_rule_editor_focused = false;
    }
    handled
}

/// Handle a key event while the right-click context menu is open (Escape closes it).
pub(crate) fn apply_context_menu_key(state: &mut ShellState, event: &KeyEvent) -> bool {
    if state.context_menu.open && matches!(event.logical_key, Key::Named(NamedKey::Escape)) {
        state.context_menu.close();
        return true;
    }
    false
}

/// Handle a pointer button press for the right-click context menu.
///
/// Right-click opens the menu at `(x, y)`. Left-click dispatches the hit action
/// (or closes the menu when clicking outside). Returns `true` when consumed.
pub(crate) fn apply_context_menu_pointer(
    state: &mut ShellState,
    x: f32,
    y: f32,
    is_right_press: bool,
    is_left_press: bool,
) -> bool {
    if is_right_press {
        state.context_menu.open_at(x, y, None);
        return true;
    }
    if is_left_press && state.context_menu.open {
        if let Some(action) = state.context_menu.hit_test(x, y) {
            let _ = crate::context_menu::ContextMenuState::apply_action(state, action);
        } else {
            state.context_menu.close();
        }
        return true;
    }
    false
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
