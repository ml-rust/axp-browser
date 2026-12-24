//! Keyboard shortcut, profile switcher, and internal-page input helpers for [`ShellApp`].

use axp_browser_present::ViewerInputEvent;
use winit::event::{ElementState, KeyEvent, MouseScrollDelta};
use winit::keyboard::{Key, ModifiersState, NamedKey};

use crate::app::ShellLaunchConfig;
use crate::chrome::{ChromeHitTarget, ChromeLayout};
use crate::context_menu::ContextMenuAction;
use crate::devtools::DevToolsTab;
use crate::file_dialog::{FileDialogFilter, FileDialogMode, FileDialogRequest};
use crate::internal_pages::{handle_internal_key, open_or_focus_settings, toggle_theme_mode};
use crate::model::{ShellState, SidebarMode, SplitAxis};
use crate::palette::execute_selected_palette_entry;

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

/// Apply a global shell keyboard shortcut (`Ctrl`/`Cmd`, `Alt+1..9`, `F12`), returning `true` when handled.
pub(crate) fn apply_primary_shortcut(
    state: &mut ShellState,
    modifiers: ModifiersState,
    event: &KeyEvent,
) -> bool {
    if event.state != ElementState::Pressed || event.repeat {
        return false;
    }
    if matches!(event.logical_key, Key::Named(NamedKey::F12)) {
        state.devtools.open = !state.devtools.open;
        if state.devtools.open {
            state.devtools.set_active_tab(DevToolsTab::Network);
        }
        state.custom_rule_editor_focused = false;
        return true;
    }
    let primary = modifiers.control_key() || modifiers.super_key();
    if modifiers.alt_key() && !primary && !modifiers.shift_key() {
        if let Key::Character(ch) = &event.logical_key {
            let bytes = ch.as_bytes();
            if bytes.len() == 1 && (b'1'..=b'9').contains(&bytes[0]) {
                let idx = usize::from(bytes[0] - b'1');
                if state.switch_profile_index(idx) {
                    state.custom_rule_editor_focused = false;
                    return true;
                }
            }
        }
        return false;
    }
    if !primary || modifiers.alt_key() {
        return false;
    }
    let Key::Character(ch) = &event.logical_key else {
        return false;
    };
    let handled = match ch.to_ascii_lowercase().as_str() {
        "a" if modifiers.shift_key() => {
            state.ai_drawer.toggle();
            true
        }
        "s" if modifiers.shift_key() => {
            state.sidebar_mode = match state.sidebar_mode {
                SidebarMode::VerticalExpanded => SidebarMode::VerticalCompact,
                SidebarMode::VerticalCompact => SidebarMode::VerticalExpanded,
                SidebarMode::TopTabStrip | SidebarMode::AutoHide => SidebarMode::VerticalExpanded,
            };
            true
        }
        "p" if modifiers.shift_key() => {
            state.toggle_profile_switcher();
            true
        }
        "c" if modifiers.shift_key() => {
            if let Some(tab) = state.active_tab() {
                state.last_copied_url = Some(crate::text_input::strip_url_credentials(&tab.url));
            }
            true
        }
        "d" => {
            state.toggle_pin_active_tab();
            true
        }
        "k" => {
            state.toggle_command_palette();
            true
        }
        "t" => {
            state.open_tab("New Tab", "about:blank");
            state.omnibox.focused = true;
            true
        }
        "w" => {
            if let Some(tid) = state.active_workspace().and_then(|w| w.active_tab_id) {
                state.close_tab(tid);
            }
            true
        }
        "f" => {
            if !state.find_bar.open {
                state.toggle_find_bar();
            }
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

/// Layered `Escape` dismissal: `context_menu` -> `profile_switcher` -> `command_palette` -> `find_bar` -> `glance` -> `omnibox.focused`.
pub(crate) fn apply_escape_dismiss(state: &mut ShellState) -> bool {
    if state.context_menu.open {
        state.context_menu.close();
        return true;
    }
    if state.profile_switcher.open {
        state.toggle_profile_switcher();
        return true;
    }
    if state.command_palette.open {
        state.command_palette.open = false;
        state.command_palette.selected_index = 0;
        return true;
    }
    if state.find_bar.open {
        state.close_find_bar();
        return true;
    }
    if state.glance.is_some() {
        state.close_glance();
        return true;
    }
    if state.omnibox.focused {
        state.omnibox.focused = false;
        return true;
    }
    false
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
    let primary = modifiers.control_key() || modifiers.super_key();
    matches!(&event.logical_key, Key::Character(ch) if primary && ch.eq_ignore_ascii_case("n"))
}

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
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ContextMenuPointerOutcome {
    Ignored,
    Redraw,
    SavePage,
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
            let is_save = matches!(action, ContextMenuAction::SavePage);
            let _ = crate::context_menu::ContextMenuState::apply_action(state, action);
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
    Takeover { tab_id: u64, agent_active: bool },
}

/// Dispatch a left-click on a chrome [`ChromeHitTarget`].
pub(crate) fn apply_chrome_left_click(
    state: &mut ShellState,
    hit: ChromeHitTarget,
) -> ChromeClickOutcome {
    match hit {
        ChromeHitTarget::Tab(tab_id) => {
            state.custom_rule_editor_focused = false;
            let profile_id = state.active_profile_id.clone();
            if let Some(ws_id) = state.active_workspace().map(|ws| ws.id.clone()) {
                let _ = state.switch_to(&profile_id, &ws_id, Some(tab_id));
            }
            ChromeClickOutcome::Redraw
        }
        ChromeHitTarget::Omnibox => {
            state.custom_rule_editor_focused = false;
            state.omnibox.focused = true;
            ChromeClickOutcome::Redraw
        }
        ChromeHitTarget::ThemeToggle => {
            toggle_theme_mode(state);
            ChromeClickOutcome::Redraw
        }
        ChromeHitTarget::SettingsButton => {
            open_or_focus_settings(state);
            ChromeClickOutcome::Redraw
        }
        ChromeHitTarget::Home => {
            state.open_home();
            ChromeClickOutcome::Redraw
        }
        ChromeHitTarget::NewTabButton => {
            state.open_tab("New Tab", "about:blank");
            ChromeClickOutcome::Redraw
        }
        ChromeHitTarget::LayoutToggle => {
            state.cycle_tab_layout();
            ChromeClickOutcome::Redraw
        }
        ChromeHitTarget::ProfileButton => {
            state.toggle_profile_switcher();
            ChromeClickOutcome::Redraw
        }
        ChromeHitTarget::ProfileSwitcherItem(profile_id) => {
            if state.select_profile(&profile_id) {
                state.custom_rule_editor_focused = false;
                ChromeClickOutcome::Redraw
            } else {
                ChromeClickOutcome::None
            }
        }
        ChromeHitTarget::TakeoverBanner => {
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
        ChromeHitTarget::DevToolsTab(tab) => {
            state.devtools.set_active_tab(tab);
            ChromeClickOutcome::Redraw
        }
        ChromeHitTarget::ContentPane { .. }
        | ChromeHitTarget::ChromeBackground
        | ChromeHitTarget::DevToolsBody => ChromeClickOutcome::None,
    }
}

/// Convert a scroll wheel delta into discrete row steps (`1` down, `-1` up, `0` none).
pub(crate) fn wheel_row_delta(delta: MouseScrollDelta) -> isize {
    match delta {
        MouseScrollDelta::LineDelta(_, ly) if ly < 0.0 => 1,
        MouseScrollDelta::LineDelta(_, ly) if ly > 0.0 => -1,
        MouseScrollDelta::PixelDelta(pos) if pos.y < 0.0 => 1,
        MouseScrollDelta::PixelDelta(pos) if pos.y > 0.0 => -1,
        _ => 0,
    }
}

/// Apply a wheel event to chrome popovers/docks if hit, returning `true` when consumed.
pub(crate) fn apply_chrome_wheel(
    state: &mut ShellState,
    layout: Option<&ChromeLayout>,
    cx: f32,
    cy: f32,
    delta: MouseScrollDelta,
) -> bool {
    if state.profile_switcher.open
        && let Some(popover) = layout.and_then(|l| l.profile_switcher_popover)
        && popover.contains(cx, cy)
    {
        let row_delta = wheel_row_delta(delta);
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
        let row_delta = wheel_row_delta(delta);
        if row_delta != 0 {
            let body_h = dock.height.saturating_sub(56);
            let visible = usize::try_from((body_h / 18).max(1)).unwrap_or(1);
            state.devtools.scroll_rows(row_delta, visible);
            return true;
        }
        return false;
    }
    false
}
