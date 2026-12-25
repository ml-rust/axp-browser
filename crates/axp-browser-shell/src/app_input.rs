//! Keyboard shortcut, profile switcher, and internal-page input helpers for [`ShellApp`].

use axp_browser_present::ViewerInputEvent;
use axp_browser_proto::{LayoutPreference, ShellControlCommand, save_settings};
use winit::event::{ElementState, KeyEvent, MouseScrollDelta};
use winit::keyboard::{Key, ModifiersState, NamedKey};

use crate::app::ShellLaunchConfig;
use crate::context_menu::ContextMenuAction;
use crate::devtools::DevToolsTab;
use crate::file_dialog::{FileDialogFilter, FileDialogMode, FileDialogRequest};
use crate::internal_pages::{
    handle_internal_key, is_internal_url, open_or_focus_settings, toggle_theme_mode,
};
use crate::model::{ShellState, SidebarMode, SplitAxis};
use crate::palette::execute_selected_palette_entry;
use crate::shell::layout::{
    ChromeControlOutcome, PixelRect, ShellHitTarget, ShellLayout, apply_chrome_control_click,
    apply_modal_dialog_left_click, apply_popover_left_click, hit_test_shell_control,
};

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
            .field("data_dir", &self.data_dir)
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
            data_dir: None,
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
            toggle_sidebar_mode(state);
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
    if let Some(dir) = state.data_dir.as_deref()
        && let Err(err) = save_settings(dir, &state.settings)
    {
        eprintln!(
            "axp-browser-shell: failed to save settings to {}: {err}",
            dir.display()
        );
    }
}

/// Layered `Escape` dismissal: `context_menu` -> `popovers` -> `profile_switcher` -> `modal_dialog` -> `command_palette` -> `find_bar` -> `glance` -> `omnibox.focused`.
pub(crate) fn apply_escape_dismiss(state: &mut ShellState) -> bool {
    if state.context_menu.open {
        state.context_menu.close();
        return true;
    }
    if state.popovers.is_open() {
        state.popovers.dismiss_all();
        return true;
    }
    if state.profile_switcher.open {
        state.toggle_profile_switcher();
        return true;
    }
    if state.modal_dialog.is_open() {
        let _ = state.modal_dialog.handle_escape();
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
        state.omnibox.input.clear_preedit();
        state.omnibox.focused = false;
        return true;
    }
    false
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
            ChromeClickOutcome::Redraw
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

const WHEEL_PX_PER_ROW: f64 = 24.0;
const MAX_INTERNAL_SCROLL_Y: u32 = 10_000;

/// Convert a scroll wheel delta into discrete row steps (`1` down, `-1` up, `0` none),
/// accumulating fractional trackpad pixel deltas.
pub(crate) fn wheel_row_delta_accum(delta: MouseScrollDelta, accum: &mut f64) -> isize {
    match delta {
        MouseScrollDelta::LineDelta(_, ly) => {
            *accum = 0.0;
            if ly < 0.0 {
                1
            } else if ly > 0.0 {
                -1
            } else {
                0
            }
        }
        MouseScrollDelta::PixelDelta(pos) => {
            if pos.y.is_finite() {
                *accum += pos.y;
            }
            let mut steps = 0_isize;
            while *accum <= -WHEEL_PX_PER_ROW {
                steps += 1;
                *accum += WHEEL_PX_PER_ROW;
            }
            while *accum >= WHEEL_PX_PER_ROW {
                steps -= 1;
                *accum -= WHEEL_PX_PER_ROW;
            }
            steps
        }
    }
}

/// Apply a wheel event to chrome popovers, docks, or internal pages if hit.
pub(crate) fn apply_chrome_wheel(
    state: &mut ShellState,
    layout: Option<&ShellLayout>,
    cx: f32,
    cy: f32,
    delta: MouseScrollDelta,
) -> bool {
    if state.profile_switcher.open
        && let Some(popover) = layout.and_then(|l| l.profile_switcher_popover)
        && popover.contains(cx, cy)
    {
        let row_delta = wheel_row_delta_accum(delta, &mut state.wheel_pixel_accum);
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
        let row_delta = wheel_row_delta_accum(delta, &mut state.wheel_pixel_accum);
        if row_delta != 0 {
            let body_h = dock.height.saturating_sub(56);
            let visible = usize::try_from((body_h / 18).max(1)).unwrap_or(1);
            state.devtools.scroll_rows(row_delta, visible);
            return true;
        }
        return false;
    }
    if state.active_tab().is_some_and(|t| is_internal_url(&t.url))
        && layout.is_none_or(|l| l.content.contains(cx, cy))
    {
        let dy_px = match delta {
            MouseScrollDelta::LineDelta(_, ly) => (-ly * 48.0).round() as i64,
            MouseScrollDelta::PixelDelta(pos) => {
                if pos.y.is_finite() {
                    (-pos.y).round() as i64
                } else {
                    0
                }
            }
        };
        if dy_px != 0 {
            let next = (i64::from(state.internal_page_scroll_y) + dy_px)
                .clamp(0, i64::from(MAX_INTERNAL_SCROLL_Y)) as u32;
            state.internal_page_scroll_y = next;
        }
        return true;
    }
    false
}
