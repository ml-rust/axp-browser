//! OS-native keyboard shortcut and overlay key handlers for [`crate::ShellApp`].

use axp_browser_proto::{LastTabCloseBehavior, ShellControlCommand};
use winit::event::{ElementState, KeyEvent};
use winit::keyboard::{Key, ModifiersState, NamedKey};

use crate::devtools::DevToolsTab;
use crate::dialogs::DialogOutcome;
use crate::internal_pages::open_or_focus_settings;
use crate::model::{ShellState, SidebarMode};
use crate::palette::execute_selected_palette_entry;
use crate::shell::control_hit::{
    ChromeControlOutcome, PopoverAction, apply_modal_dialog_confirm,
    dispatch_dynamic_popover_target, dispatch_popover_action,
};
use crate::text_input::{ClipboardBackend, strip_url_credentials};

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
    PrivateWindow,
    CloseWindow { tab_id: Option<u64> },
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
        return PrimaryShortcutOutcome::Command(ShellControlCommand::SetDevToolsOpen {
            open: state.devtools.open,
        });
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
    if let Some(outcome) =
        apply_omnibox_clipboard_shortcut(state, modifiers, lower.as_str(), clipboard)
    {
        return outcome;
    }
    apply_primary_char_shortcut(state, modifiers, lower.as_str(), clipboard)
}

fn apply_omnibox_clipboard_shortcut(
    state: &mut ShellState,
    modifiers: ModifiersState,
    key: &str,
    clipboard: &mut dyn ClipboardBackend,
) -> Option<PrimaryShortcutOutcome> {
    if modifiers.shift_key() {
        return None;
    }
    if state.home_search.focused {
        return match key {
            "c" => {
                state.home_search.input.copy_to(clipboard);
                Some(PrimaryShortcutOutcome::Redraw)
            }
            "x" => {
                state.home_search.input.cut_to(clipboard);
                Some(PrimaryShortcutOutcome::Redraw)
            }
            "v" => {
                state.home_search.input.paste_from(clipboard);
                Some(PrimaryShortcutOutcome::Redraw)
            }
            _ => None,
        };
    }
    if !state.omnibox.focused {
        return None;
    }
    if state.omnibox.input.text() != state.omnibox.text {
        state.omnibox.input.set_text(state.omnibox.text.clone());
    }
    match key {
        "c" => {
            let raw = state
                .omnibox
                .input
                .selected_text()
                .filter(|s| !s.is_empty())
                .unwrap_or(&state.omnibox.text);
            if !raw.is_empty() {
                let clean = strip_url_credentials(raw);
                clipboard.set_text(&clean);
                state.last_copied_url = Some(clean);
            }
            Some(PrimaryShortcutOutcome::Redraw)
        }
        "x" => {
            state.omnibox.input.cut_to(clipboard);
            state.omnibox.text = state.omnibox.input.text().to_owned();
            Some(PrimaryShortcutOutcome::Redraw)
        }
        "v" => {
            state.omnibox.input.paste_from(clipboard);
            state.omnibox.text = state.omnibox.input.text().to_owned();
            Some(PrimaryShortcutOutcome::Redraw)
        }
        _ => None,
    }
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
        "s" if modifiers.shift_key() => toggle_sidebar_mode_shortcut(state),
        "p" if modifiers.shift_key() => {
            state.toggle_profile_switcher();
            PrimaryShortcutOutcome::Redraw
        }
        "i" if modifiers.shift_key() => {
            state.devtools.open = !state.devtools.open;
            if state.devtools.open {
                state.devtools.set_active_tab(DevToolsTab::Dom);
            }
            PrimaryShortcutOutcome::Command(ShellControlCommand::SetDevToolsOpen {
                open: state.devtools.open,
            })
        }
        "n" if modifiers.shift_key() => PrimaryShortcutOutcome::PrivateWindow,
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
            state.internal_page_scroll_y = 0;
            state.omnibox.text.clear();
            state.omnibox.input.set_text(String::new());
            state.omnibox.focused = true;
            PrimaryShortcutOutcome::Command(ShellControlCommand::CreateTab {
                url: Some("browsr://home".to_owned()),
            })
        }
        "w" => close_active_tab_shortcut(state),
        "f" => {
            if !state.find_bar.open {
                state.toggle_find_bar();
            }
            PrimaryShortcutOutcome::Redraw
        }
        "l" => {
            state.omnibox.focused = true;
            if state.omnibox.input.text() != state.omnibox.text {
                state.omnibox.input.set_text(state.omnibox.text.clone());
            }
            state.omnibox.input.select_all();
            PrimaryShortcutOutcome::Redraw
        }
        "\\" => {
            PrimaryShortcutOutcome::Command(ShellControlCommand::ToggleSplitPane { window_id: 1 })
        }
        "," => {
            open_or_focus_settings(state);
            PrimaryShortcutOutcome::Redraw
        }
        other => apply_nav_and_zoom_shortcut(state, modifiers, other),
    };
    if !matches!(outcome, PrimaryShortcutOutcome::None) {
        state.custom_rule_editor_focused = false;
        state.internal_page_filter_focused = false;
        state.home_search.focused = false;
        state.home_search.input.clear_preedit();
    }
    outcome
}

fn close_active_tab_shortcut(state: &ShellState) -> PrimaryShortcutOutcome {
    if let Some(ws) = state.active_workspace()
        && let Some(tid) = ws.active_tab_id
    {
        if ws.tabs.len() <= 1
            && state.settings.last_tab_close_behavior == LastTabCloseBehavior::CloseWindow
        {
            PrimaryShortcutOutcome::CloseWindow { tab_id: Some(tid) }
        } else {
            PrimaryShortcutOutcome::Command(ShellControlCommand::CloseTab { tab_id: tid })
        }
    } else {
        PrimaryShortcutOutcome::Redraw
    }
}

fn apply_nav_and_zoom_shortcut(
    state: &mut ShellState,
    modifiers: ModifiersState,
    key: &str,
) -> PrimaryShortcutOutcome {
    let tab_id = state.active_workspace().and_then(|w| w.active_tab_id);
    match key {
        "+" | "=" => tab_id.map_or(PrimaryShortcutOutcome::Redraw, |tab_id| {
            PrimaryShortcutOutcome::Command(ShellControlCommand::SetZoom {
                tab_id,
                delta_milli: 100,
            })
        }),
        "-" if !modifiers.shift_key() => tab_id.map_or(PrimaryShortcutOutcome::Redraw, |tab_id| {
            PrimaryShortcutOutcome::Command(ShellControlCommand::SetZoom {
                tab_id,
                delta_milli: -100,
            })
        }),
        "0" if !modifiers.shift_key() => tab_id.map_or(PrimaryShortcutOutcome::Redraw, |tab_id| {
            state.tab_zoom_milli.insert(tab_id, 1000);
            PrimaryShortcutOutcome::Command(ShellControlCommand::ResetZoom { tab_id })
        }),
        "r" if !modifiers.shift_key() => tab_id.map_or(PrimaryShortcutOutcome::Redraw, |tab_id| {
            PrimaryShortcutOutcome::Command(ShellControlCommand::Reload { tab_id })
        }),
        "h" if !modifiers.shift_key() => {
            PrimaryShortcutOutcome::Command(ShellControlCommand::CreateTab {
                url: Some("browsr://history".to_owned()),
            })
        }
        "j" if !modifiers.shift_key() => {
            PrimaryShortcutOutcome::Command(ShellControlCommand::CreateTab {
                url: Some("browsr://downloads".to_owned()),
            })
        }
        _ => PrimaryShortcutOutcome::None,
    }
}

fn toggle_sidebar_mode_shortcut(state: &mut ShellState) -> PrimaryShortcutOutcome {
    let next_value = match state.sidebar_mode {
        SidebarMode::VerticalExpanded => {
            state.sidebar_mode = SidebarMode::VerticalCompact;
            "compact"
        }
        SidebarMode::VerticalCompact | SidebarMode::TopTabStrip | SidebarMode::AutoHide => {
            state.sidebar_mode = SidebarMode::VerticalExpanded;
            "expanded"
        }
    };
    PrimaryShortcutOutcome::Command(ShellControlCommand::SettingsUpdate {
        key: "sidebar_mode".to_owned(),
        value: next_value.to_owned(),
    })
}

/// Layered `Escape` dismissal: `context_menu` -> `popovers` -> `profile_switcher` -> `modal_dialog` -> `command_palette` -> `find_bar` -> `glance` -> internal inputs -> `omnibox.focused`.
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
    } else if state.internal_page_filter_focused {
        state.internal_page_filter_focused = false;
    } else if state.home_search.focused {
        state.home_search.input.clear_preedit();
        state.home_search.focused = false;
    } else if state.omnibox.focused {
        crate::omnibox::restore_omnibox_url_from_active_tab(state);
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
    clipboard: &mut dyn ClipboardBackend,
) -> Option<ChromeControlOutcome> {
    if !state.modal_dialog.is_open() {
        return None;
    }
    match &event.logical_key {
        Key::Named(NamedKey::Tab) => {
            if modifiers.shift_key() {
                state.modal_dialog.focus_prev();
            } else {
                state.modal_dialog.focus_next();
            }
            Some(ChromeControlOutcome::Redraw)
        }
        Key::Named(NamedKey::Escape) => {
            let _ = state.modal_dialog.handle_escape();
            Some(ChromeControlOutcome::Redraw)
        }
        Key::Named(NamedKey::Backspace) => {
            let _ = state.modal_dialog.backspace();
            Some(ChromeControlOutcome::Redraw)
        }
        Key::Named(NamedKey::Enter) => {
            let outcome = state.modal_dialog.handle_enter();
            if matches!(outcome, Some(DialogOutcome::Confirmed { .. })) {
                let prev_copied = state.last_copied_url.take();
                let ctrl = apply_modal_dialog_confirm(state);
                if let Some(ref url) = state.last_copied_url {
                    clipboard.set_text(url);
                } else {
                    state.last_copied_url = prev_copied;
                }
                return Some(ctrl);
            }
            Some(ChromeControlOutcome::Redraw)
        }
        _ => {
            if modifiers.control_key() || modifiers.super_key() || modifiers.alt_key() {
                return Some(ChromeControlOutcome::None);
            }
            let text = event.text.as_deref().or(match &event.logical_key {
                Key::Character(s) => Some(s.as_str()),
                _ => None,
            });
            if let Some(raw) = text {
                let printable: String = raw.chars().filter(|c| !c.is_control()).collect();
                if !printable.is_empty() {
                    if !state.modal_dialog.insert_text(&printable) && printable == " " {
                        let mut dlg = std::mem::take(&mut state.modal_dialog);
                        let _ = dlg.toggle_or_cycle_focused_field(Some(state));
                        state.modal_dialog = dlg;
                    }
                    return Some(ChromeControlOutcome::Redraw);
                }
            }
            Some(ChromeControlOutcome::None)
        }
    }
}

/// Handle a key event while a popover menu stack is open.
pub(crate) fn apply_popover_key(
    state: &mut ShellState,
    event: &KeyEvent,
    clipboard: &mut dyn ClipboardBackend,
) -> Option<ChromeControlOutcome> {
    if !state.popovers.is_open() {
        return None;
    }
    match &event.logical_key {
        Key::Named(NamedKey::ArrowUp) => {
            let mut stack = std::mem::take(&mut state.popovers);
            stack.move_selection_for_state(state, -1);
            state.popovers = stack;
            Some(ChromeControlOutcome::Redraw)
        }
        Key::Named(NamedKey::ArrowDown) => {
            let mut stack = std::mem::take(&mut state.popovers);
            stack.move_selection_for_state(state, 1);
            state.popovers = stack;
            Some(ChromeControlOutcome::Redraw)
        }
        Key::Named(NamedKey::ArrowRight) => {
            if let Some(target_id) = state.popovers.selected_target_for_state(state)
                && let Some(static_id) = crate::popovers::menu_spec(&target_id).map(|s| s.id)
            {
                state.popovers.open_submenu(static_id);
                return Some(ChromeControlOutcome::Redraw);
            }
            None
        }
        Key::Named(NamedKey::ArrowLeft) => {
            if state.popovers.close_level() {
                Some(ChromeControlOutcome::Redraw)
            } else {
                None
            }
        }
        Key::Named(NamedKey::Escape) => {
            state.popovers.dismiss_all();
            Some(ChromeControlOutcome::Redraw)
        }
        Key::Named(NamedKey::Enter) => {
            let Some(target_id) = state.popovers.selected_target_for_state(state) else {
                state.popovers.dismiss_all();
                return Some(ChromeControlOutcome::Redraw);
            };
            if let Some(static_id) = crate::popovers::menu_spec(&target_id).map(|s| s.id) {
                state.popovers.open_submenu(static_id);
                return Some(ChromeControlOutcome::Redraw);
            }
            state.popovers.dismiss_all();
            if let Some(outcome) = dispatch_dynamic_popover_target(state, &target_id) {
                return Some(outcome);
            }
            if let Some(spec) = crate::dialogs::dialog_spec_for_state(&target_id, state) {
                state.modal_dialog.open_from_spec(spec);
                return Some(ChromeControlOutcome::Redraw);
            }
            if let Some(action) = PopoverAction::parse(&target_id) {
                let prev_copied = state.last_copied_url.take();
                let ctrl = dispatch_popover_action(state, action);
                if let Some(ref url) = state.last_copied_url {
                    clipboard.set_text(url);
                } else {
                    state.last_copied_url = prev_copied;
                }
                return Some(ctrl);
            }
            Some(ChromeControlOutcome::Redraw)
        }
        _ => None,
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::text_input::MemoryClipboard;

    #[test]
    fn ctrl_w_and_ctrl_backslash_do_not_double_emit_commands() {
        let mut state = ShellState::new_host_backed();
        state.reconcile_host_tabs(
            &[
                (1, "One".to_owned(), "https://one.example".to_owned()),
                (2, "Two".to_owned(), "https://two.example".to_owned()),
            ],
            Some(2),
        );
        let _ = state.drain_control_commands();
        let mut clip = MemoryClipboard::new();

        // Ctrl+W emits exactly one CloseTab via return outcome and zero queued duplicates.
        let w_outcome =
            apply_primary_char_shortcut(&mut state, ModifiersState::CONTROL, "w", &mut clip);
        assert_eq!(
            w_outcome,
            PrimaryShortcutOutcome::Command(ShellControlCommand::CloseTab { tab_id: 2 })
        );
        assert!(state.drain_control_commands().is_empty());

        // Ctrl+\ emits only ToggleSplitPane and zero stray CreateTab("about:blank").
        let split_outcome =
            apply_primary_char_shortcut(&mut state, ModifiersState::CONTROL, "\\", &mut clip);
        assert_eq!(
            split_outcome,
            PrimaryShortcutOutcome::Command(ShellControlCommand::ToggleSplitPane { window_id: 1 })
        );
        assert!(state.drain_control_commands().is_empty());

        // Ctrl+T opens browsr://home with empty auto-focused omnibox and zero queued duplicates.
        let t_outcome =
            apply_primary_char_shortcut(&mut state, ModifiersState::CONTROL, "t", &mut clip);
        assert_eq!(
            t_outcome,
            PrimaryShortcutOutcome::Command(ShellControlCommand::CreateTab {
                url: Some("browsr://home".to_owned()),
            })
        );
        assert!(state.omnibox.focused);
        assert!(state.omnibox.text.is_empty());
        assert!(state.drain_control_commands().is_empty());
    }

    #[test]
    fn ctrl_w_on_last_tab_respects_close_window_setting() {
        let mut state = ShellState::new_host_backed();
        state.settings.last_tab_close_behavior = LastTabCloseBehavior::CloseWindow;
        state.reconcile_host_tabs(
            &[(1, "Only".to_owned(), "https://only.example".to_owned())],
            Some(1),
        );
        let mut clip = MemoryClipboard::new();
        let outcome =
            apply_primary_char_shortcut(&mut state, ModifiersState::CONTROL, "w", &mut clip);
        assert_eq!(
            outcome,
            PrimaryShortcutOutcome::CloseWindow { tab_id: Some(1) }
        );
    }

    #[test]
    fn filter_input_escape_dismiss_clears_focus() {
        let mut state = ShellState::new_host_backed();
        state.internal_page_filter_focused = true;
        assert!(crate::internal_pages::handle_internal_key(
            &mut state,
            Some("abc"),
            false,
            false,
            false
        ));
        assert_eq!(state.internal_page_filter, "abc");
        assert!(apply_escape_dismiss(&mut state));
        assert!(!state.internal_page_filter_focused);
        assert!(!apply_escape_dismiss(&mut state));
    }

    #[test]
    fn omnibox_ctrl_c_strips_credentials_with_selection() {
        let mut state = ShellState::new_host_backed();
        state.omnibox.focused = true;
        state.omnibox.text = "https://alice:secret@example.com/dashboard".to_owned();
        state.omnibox.input.set_text(state.omnibox.text.clone());
        state.omnibox.input.select_all();
        let mut clip = MemoryClipboard::new();
        let outcome =
            apply_omnibox_clipboard_shortcut(&mut state, ModifiersState::CONTROL, "c", &mut clip);
        assert_eq!(outcome, Some(PrimaryShortcutOutcome::Redraw));
        assert_eq!(clip.as_str(), "https://example.com/dashboard");
        assert_eq!(
            state.last_copied_url.as_deref(),
            Some("https://example.com/dashboard")
        );
    }

    #[test]
    fn menu_advertised_shortcuts_zoom_reload_history_downloads_devtools_private_sidebar() {
        let mut state = ShellState::new_host_backed();
        state.reconcile_host_tabs(
            &[(9, "Example".to_owned(), "https://example.com".to_owned())],
            Some(9),
        );
        let mut clip = MemoryClipboard::new();

        assert_eq!(
            apply_primary_char_shortcut(&mut state, ModifiersState::CONTROL, "=", &mut clip),
            PrimaryShortcutOutcome::Command(ShellControlCommand::SetZoom {
                tab_id: 9,
                delta_milli: 100,
            })
        );
        assert_eq!(
            apply_primary_char_shortcut(&mut state, ModifiersState::CONTROL, "-", &mut clip),
            PrimaryShortcutOutcome::Command(ShellControlCommand::SetZoom {
                tab_id: 9,
                delta_milli: -100,
            })
        );
        assert_eq!(
            apply_primary_char_shortcut(&mut state, ModifiersState::CONTROL, "0", &mut clip),
            PrimaryShortcutOutcome::Command(ShellControlCommand::ResetZoom { tab_id: 9 })
        );
        assert_eq!(
            apply_primary_char_shortcut(&mut state, ModifiersState::CONTROL, "r", &mut clip),
            PrimaryShortcutOutcome::Command(ShellControlCommand::Reload { tab_id: 9 })
        );
        assert_eq!(
            apply_primary_char_shortcut(&mut state, ModifiersState::CONTROL, "h", &mut clip),
            PrimaryShortcutOutcome::Command(ShellControlCommand::CreateTab {
                url: Some("browsr://history".to_owned()),
            })
        );
        assert_eq!(
            apply_primary_char_shortcut(&mut state, ModifiersState::CONTROL, "j", &mut clip),
            PrimaryShortcutOutcome::Command(ShellControlCommand::CreateTab {
                url: Some("browsr://downloads".to_owned()),
            })
        );
        let ctrl_shift = ModifiersState::CONTROL | ModifiersState::SHIFT;
        assert_eq!(
            apply_primary_char_shortcut(&mut state, ctrl_shift, "i", &mut clip),
            PrimaryShortcutOutcome::Command(ShellControlCommand::SetDevToolsOpen { open: true })
        );
        assert_eq!(
            apply_primary_char_shortcut(&mut state, ctrl_shift, "n", &mut clip),
            PrimaryShortcutOutcome::PrivateWindow
        );
        assert_eq!(
            apply_primary_char_shortcut(&mut state, ctrl_shift, "s", &mut clip),
            PrimaryShortcutOutcome::Command(ShellControlCommand::SettingsUpdate {
                key: "sidebar_mode".to_owned(),
                value: "compact".to_owned(),
            })
        );
    }
}
