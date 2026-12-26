//! OS-native keyboard shortcut and overlay key handlers for [`crate::ShellApp`].

use axp_browser_proto::{LayoutPreference, ShellControlCommand};
use winit::event::{ElementState, KeyEvent};
use winit::keyboard::{Key, ModifiersState, NamedKey};

use crate::devtools::DevToolsTab;
use crate::internal_pages::{enqueue_settings_write, open_or_focus_settings};
use crate::model::{ShellState, SidebarMode, SplitAxis};
use crate::palette::execute_selected_palette_entry;
use crate::text_input::ClipboardBackend;

/// Return `true` when `mods` has the OS-native primary accelerator pressed (`Cmd` on macOS,
/// `Ctrl` on Windows and Linux) without the opposite modifier.
#[must_use]
pub fn is_primary_accel_for_os(mods: ModifiersState, is_macos: bool) -> bool {
    if is_macos {
        mods.super_key() && !mods.control_key()
    } else {
        mods.control_key() && !mods.super_key()
    }
}

/// Return `true` when `mods` has the host OS's primary accelerator pressed.
#[must_use]
pub fn is_primary_accel(mods: ModifiersState) -> bool {
    is_primary_accel_for_os(mods, cfg!(target_os = "macos"))
}

/// Outcome of dispatching an OS-native primary keyboard shortcut.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum PrimaryShortcutOutcome {
    None,
    Redraw,
    Command(ShellControlCommand),
    Quit,
}

fn is_profile_switch_mods(mods: ModifiersState) -> bool {
    if cfg!(target_os = "macos") {
        mods.control_key() && mods.alt_key() && !mods.super_key() && !mods.shift_key()
    } else {
        mods.alt_key() && !mods.control_key() && !mods.super_key() && !mods.shift_key()
    }
}

fn digit_index_1_to_9(key: &Key) -> Option<usize> {
    let Key::Character(ch) = key else {
        return None;
    };
    let bytes = ch.as_bytes();
    if bytes.len() == 1 && (b'1'..=b'9').contains(&bytes[0]) {
        Some(usize::from(bytes[0] - b'1'))
    } else {
        None
    }
}

/// Apply an OS-native global shell keyboard shortcut (`Cmd` on macOS, `Ctrl` on Win/Linux).
pub(crate) fn apply_primary_shortcut(
    state: &mut ShellState,
    modifiers: ModifiersState,
    event: &KeyEvent,
    clipboard: &mut dyn ClipboardBackend,
) -> PrimaryShortcutOutcome {
    if event.state != ElementState::Pressed || event.repeat {
        return PrimaryShortcutOutcome::None;
    }
    if matches!(event.logical_key, Key::Named(NamedKey::F12)) {
        state.devtools.open = !state.devtools.open;
        if state.devtools.open {
            state.devtools.set_active_tab(DevToolsTab::Network);
        }
        state.custom_rule_editor_focused = false;
        return PrimaryShortcutOutcome::Redraw;
    }
    if !cfg!(target_os = "macos")
        && modifiers.alt_key()
        && !modifiers.control_key()
        && !modifiers.super_key()
        && !modifiers.shift_key()
    {
        if matches!(event.logical_key, Key::Named(NamedKey::F4)) {
            return PrimaryShortcutOutcome::Quit;
        }
        if let Some(tab_id) = state.active_workspace().and_then(|w| w.active_tab_id) {
            if matches!(event.logical_key, Key::Named(NamedKey::ArrowLeft)) {
                return PrimaryShortcutOutcome::Command(ShellControlCommand::Back { tab_id });
            }
            if matches!(event.logical_key, Key::Named(NamedKey::ArrowRight)) {
                return PrimaryShortcutOutcome::Command(ShellControlCommand::Forward { tab_id });
            }
        }
    }
    if is_profile_switch_mods(modifiers) {
        if let Some(idx) = digit_index_1_to_9(&event.logical_key)
            && state.switch_profile_index(idx)
        {
            state.custom_rule_editor_focused = false;
            return PrimaryShortcutOutcome::Redraw;
        }
        return PrimaryShortcutOutcome::None;
    }
    if !is_primary_accel(modifiers) || modifiers.alt_key() {
        return PrimaryShortcutOutcome::None;
    }
    if !modifiers.shift_key()
        && let Some(idx) = digit_index_1_to_9(&event.logical_key)
    {
        let target_tab = state
            .active_workspace()
            .and_then(|ws| ws.tabs.get(idx))
            .map(|t| t.tab_id);
        if let Some(tab_id) = target_tab {
            let profile_id = state.active_profile_id.clone();
            if let Some(ws_id) = state.active_workspace().map(|ws| ws.id.clone()) {
                let _ = state.switch_to(&profile_id, &ws_id, Some(tab_id));
            }
            state.custom_rule_editor_focused = false;
            return PrimaryShortcutOutcome::Command(ShellControlCommand::ActivateTab { tab_id });
        }
        return PrimaryShortcutOutcome::None;
    }
    let Key::Character(ch) = &event.logical_key else {
        return PrimaryShortcutOutcome::None;
    };
    let lower = ch.to_ascii_lowercase();
    if cfg!(target_os = "macos") && !modifiers.shift_key() {
        if let Some(tab_id) = state.active_workspace().and_then(|w| w.active_tab_id) {
            if lower == "[" {
                return PrimaryShortcutOutcome::Command(ShellControlCommand::Back { tab_id });
            }
            if lower == "]" {
                return PrimaryShortcutOutcome::Command(ShellControlCommand::Forward { tab_id });
            }
        }
        if lower == "q" {
            return PrimaryShortcutOutcome::Quit;
        }
    } else if !cfg!(target_os = "macos") && modifiers.shift_key() && lower == "q" {
        return PrimaryShortcutOutcome::Quit;
    }
    apply_primary_char_shortcut(state, modifiers, lower.as_str(), clipboard)
}

fn apply_primary_char_shortcut(
    state: &mut ShellState,
    modifiers: ModifiersState,
    key: &str,
    clipboard: &mut dyn ClipboardBackend,
) -> PrimaryShortcutOutcome {
    let outcome = match key {
        "a" if modifiers.shift_key() => {
            state.ai_drawer.toggle();
            PrimaryShortcutOutcome::Redraw
        }
        "s" if modifiers.shift_key() => {
            toggle_sidebar_mode(state);
            PrimaryShortcutOutcome::Redraw
        }
        "p" if modifiers.shift_key() => {
            state.toggle_profile_switcher();
            PrimaryShortcutOutcome::Redraw
        }
        "c" if modifiers.shift_key() => {
            if let Some(tab) = state.active_tab() {
                let clean = crate::text_input::strip_url_credentials(&tab.url);
                clipboard.set_text(&clean);
                state.last_copied_url = Some(clean);
            }
            PrimaryShortcutOutcome::Redraw
        }
        "d" => {
            state.toggle_pin_active_tab();
            PrimaryShortcutOutcome::Redraw
        }
        "k" => {
            state.toggle_command_palette();
            PrimaryShortcutOutcome::Redraw
        }
        "t" => {
            state.open_tab("New Tab", "about:blank");
            state.omnibox.focused = true;
            PrimaryShortcutOutcome::Command(ShellControlCommand::CreateTab { url: None })
        }
        "w" => {
            if let Some(tid) = state.active_workspace().and_then(|w| w.active_tab_id) {
                state.close_tab(tid);
                PrimaryShortcutOutcome::Command(ShellControlCommand::CloseTab { tab_id: tid })
            } else {
                PrimaryShortcutOutcome::Redraw
            }
        }
        "f" => {
            if !state.find_bar.open {
                state.toggle_find_bar();
            }
            PrimaryShortcutOutcome::Redraw
        }
        "l" => {
            state.omnibox.focused = true;
            PrimaryShortcutOutcome::Redraw
        }
        "\\" => {
            let _ = state.split_active_tab(SplitAxis::Horizontal, "about:blank");
            PrimaryShortcutOutcome::Command(ShellControlCommand::ToggleSplitPane { window_id: 1 })
        }
        "," => {
            open_or_focus_settings(state);
            PrimaryShortcutOutcome::Redraw
        }
        _ => PrimaryShortcutOutcome::None,
    };
    if !matches!(outcome, PrimaryShortcutOutcome::None) {
        state.custom_rule_editor_focused = false;
    }
    outcome
}

fn toggle_sidebar_mode(state: &mut ShellState) {
    state.sidebar_mode = match state.sidebar_mode {
        SidebarMode::VerticalExpanded => SidebarMode::VerticalCompact,
        SidebarMode::VerticalCompact => SidebarMode::VerticalExpanded,
        SidebarMode::TopTabStrip | SidebarMode::AutoHide => SidebarMode::VerticalExpanded,
    };
    state.settings.layout = match state.sidebar_mode {
        SidebarMode::VerticalExpanded => LayoutPreference::TabsOnSide,
        SidebarMode::VerticalCompact => LayoutPreference::UnifiedSidebar,
        SidebarMode::TopTabStrip | SidebarMode::AutoHide => LayoutPreference::TabsOnTop,
    };
    if let Some(dir) = state.data_dir.as_deref() {
        let _ = enqueue_settings_write(dir, &state.settings, None);
    }
}

/// Layered `Escape` dismissal: `context_menu` -> `popovers` -> `profile_switcher` -> `modal_dialog` -> `command_palette` -> `find_bar` -> `glance` -> `omnibox.focused`.
pub(crate) fn apply_escape_dismiss(state: &mut ShellState) -> bool {
    if state.context_menu.open {
        state.context_menu.close();
    } else if state.popovers.is_open() {
        state.popovers.dismiss_all();
    } else if state.profile_switcher.open {
        state.toggle_profile_switcher();
    } else if state.modal_dialog.is_open() {
        let _ = state.modal_dialog.handle_escape();
    } else if state.command_palette.open {
        state.command_palette.open = false;
        state.command_palette.selected_index = 0;
    } else if state.find_bar.open {
        state.close_find_bar();
    } else if state.glance.is_some() {
        state.close_glance();
    } else if state.omnibox.focused {
        state.omnibox.input.clear_preedit();
        state.omnibox.focused = false;
    } else {
        return false;
    }
    true
}

/// Handle a key event while a modal dialog is open, swallowing all keys so none leak.
pub(crate) fn apply_modal_dialog_key(
    state: &mut ShellState,
    modifiers: ModifiersState,
    event: &KeyEvent,
) -> bool {
    if !state.modal_dialog.is_open() {
        return false;
    }
    match &event.logical_key {
        Key::Named(NamedKey::Tab) => {
            if modifiers.shift_key() {
                state.modal_dialog.focus_prev();
            } else {
                state.modal_dialog.focus_next();
            }
            true
        }
        Key::Named(NamedKey::Escape) => {
            let _ = state.modal_dialog.handle_escape();
            true
        }
        Key::Named(NamedKey::Enter) => {
            let _ = state.modal_dialog.handle_enter();
            true
        }
        _ => false,
    }
}

/// Handle a key event while a popover menu stack is open.
pub(crate) fn apply_popover_key(state: &mut ShellState, event: &KeyEvent) -> bool {
    if !state.popovers.is_open() {
        return false;
    }
    match &event.logical_key {
        Key::Named(NamedKey::ArrowUp) => {
            state.popovers.move_selection(-1);
            true
        }
        Key::Named(NamedKey::ArrowDown) => {
            state.popovers.move_selection(1);
            true
        }
        Key::Named(NamedKey::ArrowLeft) => state.popovers.close_level(),
        Key::Named(NamedKey::Escape) => {
            state.popovers.dismiss_all();
            true
        }
        Key::Named(NamedKey::Enter) => {
            let target = state.popovers.selected_target();
            if let Some(target_id) = target {
                if crate::popovers::menu_spec(target_id).is_some() {
                    state.popovers.open_submenu(target_id);
                } else {
                    state.popovers.dismiss_all();
                }
            } else {
                state.popovers.dismiss_all();
            }
            true
        }
        _ => false,
    }
}

/// Handle a key event while the command palette overlay is open.
pub(crate) fn apply_command_palette_key(state: &mut ShellState, event: &KeyEvent) -> bool {
    match &event.logical_key {
        Key::Named(NamedKey::Escape) => {
            state.command_palette.open = false;
            state.command_palette.selected_index = 0;
            true
        }
        Key::Named(NamedKey::ArrowUp) => {
            state.command_palette.selected_index =
                state.command_palette.selected_index.saturating_sub(1);
            true
        }
        Key::Named(NamedKey::ArrowDown) => {
            let max_idx = state
                .command_palette
                .matching_entries(state)
                .len()
                .saturating_sub(1);
            state.command_palette.selected_index =
                (state.command_palette.selected_index + 1).min(max_idx);
            true
        }
        Key::Named(NamedKey::Enter) => {
            let _ = execute_selected_palette_entry(state);
            true
        }
        Key::Named(NamedKey::Backspace) => {
            state.command_palette.query.pop();
            state.command_palette.selected_index = 0;
            true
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
            state.command_palette.query.push_str(&printable);
            state.command_palette.selected_index = 0;
            true
        }
    }
}

/// Handle a key event while the right-click context menu is open (Escape closes it).
pub(crate) fn apply_context_menu_key(state: &mut ShellState, event: &KeyEvent) -> bool {
    if state.context_menu.open && matches!(event.logical_key, Key::Named(NamedKey::Escape)) {
        state.context_menu.close();
        return true;
    }
    false
}

/// Return `true` when `event` is the primary-modifier New Window shortcut (`Ctrl+N` / `Cmd+N`).
pub(crate) fn is_new_window_shortcut(modifiers: ModifiersState, event: &KeyEvent) -> bool {
    if event.state != ElementState::Pressed
        || event.repeat
        || modifiers.alt_key()
        || modifiers.shift_key()
    {
        return false;
    }
    let primary = is_primary_accel(modifiers);
    matches!(&event.logical_key, Key::Character(ch) if primary && ch.eq_ignore_ascii_case("n"))
}
