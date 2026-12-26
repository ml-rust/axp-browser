//! Pointer click, context menu, secondary text-field key, and smooth wheel helpers for [`crate::ShellApp`].

use std::time::Instant;

use axp_browser_present::ViewerInputEvent;
use axp_browser_proto::ShellControlCommand;
use winit::event::{ElementState, KeyEvent, MouseScrollDelta};
use winit::keyboard::{Key, ModifiersState, NamedKey};

use crate::app_windows::WindowCtx;
use crate::context_menu::ContextMenuAction;
use crate::file_dialog::{FileDialogFilter, FileDialogMode, FileDialogRequest};
use crate::interaction::{FrameHitTarget, SmoothScrollState};
use crate::internal_pages::{
    handle_internal_key, is_internal_url, open_or_focus_settings, toggle_theme_mode,
};
use crate::model::ShellState;
use crate::omnibox::{DEFAULT_SEARCH_ENGINES, classify_omnibox_input};
use crate::shell::font_vector::{UiFont, measure_text_styled};
use crate::shell::layout::{
    ChromeControlOutcome, PixelRect, ShellHitTarget, ShellLayout, apply_chrome_control_click,
    apply_modal_dialog_left_click, apply_popover_left_click, hit_test_shell,
    hit_test_shell_control,
};
use crate::text_input::{ClipboardBackend, TextInputState, strip_url_credentials};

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

const OMNIBOX_NAV_GROUP_W: u32 = 108;
const OMNIBOX_TEXT_PAD_X: u32 = 32;
const OMNIBOX_FONT_PX: f32 = 13.0;

/// Compute the logical CSS X origin of the omnibox text run inside `layout`.
#[must_use]
pub(crate) fn omnibox_text_origin_x(layout: &ShellLayout) -> f32 {
    let bar = layout.omnibox;
    let pad_x = 12u32.min(bar.width / 4);
    let nav_offset = if bar.width >= 420 {
        OMNIBOX_NAV_GROUP_W
    } else {
        0
    };
    let box_x = bar.x.saturating_add(pad_x).saturating_add(nav_offset);
    box_x.saturating_add(OMNIBOX_TEXT_PAD_X) as f32
}

/// Compute the exact UTF-8 byte boundary in `input` for pointer `cx` in CSS pixels.
#[must_use]
pub(crate) fn omnibox_byte_index_at_x(
    input: &TextInputState,
    cx: f32,
    layout: &ShellLayout,
) -> usize {
    let local_x = cx - omnibox_text_origin_x(layout);
    input.byte_index_from_x(local_x, |prefix| {
        measure_text_styled(OMNIBOX_FONT_PX, UiFont::Regular, prefix) as f32
    })
}

/// Handle a left-click inside the omnibox: select-all on first focus, click-to-caret,
/// double-click word select, triple-click select-all. Returns `true` when drag selection starts.
pub(crate) fn apply_omnibox_pointer_click(
    state: &mut ShellState,
    layout: &ShellLayout,
    cx: f32,
    click_count: u8,
    shift: bool,
) -> bool {
    if state.omnibox.input.text() != state.omnibox.text {
        state.omnibox.input.set_text(state.omnibox.text.clone());
    }
    let was_focused = state.omnibox.focused;
    state.custom_rule_editor_focused = false;
    state.omnibox.focused = true;
    let byte_idx = omnibox_byte_index_at_x(&state.omnibox.input, cx, layout);
    if !was_focused && !state.omnibox.text.trim().is_empty() {
        state.omnibox.input.select_all();
        return false;
    }
    match click_count {
        2 => {
            state.omnibox.input.select_word_at(byte_idx);
            false
        }
        3.. => {
            state.omnibox.input.select_all();
            false
        }
        _ => {
            state.omnibox.input.set_caret(byte_idx, shift);
            true
        }
    }
}

/// Handle a pointer button press for the right-click context menu.
///
/// Right-click opens the omnibox editing menu when over the omnibox, or the page context menu
/// otherwise. Left-click dispatches the hit action (or closes the menu when clicking outside).
pub(crate) fn apply_context_menu_pointer(
    state: &mut ShellState,
    layout: Option<&ShellLayout>,
    clipboard: &mut dyn ClipboardBackend,
    x: f32,
    y: f32,
    is_right_press: bool,
    is_left_press: bool,
) -> ContextMenuPointerOutcome {
    if is_right_press {
        let on_omnibox =
            layout.is_some_and(|l| matches!(hit_test_shell(l, x, y), ShellHitTarget::Omnibox));
        if on_omnibox {
            if state.omnibox.input.text() != state.omnibox.text {
                state.omnibox.input.set_text(state.omnibox.text.clone());
            }
            state.omnibox.focused = true;
            state.context_menu.open_omnibox_at(x, y);
        } else {
            state.context_menu.open_at(x, y, None);
        }
        return ContextMenuPointerOutcome::Redraw;
    }
    if is_left_press && state.context_menu.open {
        if let Some(action) = state.context_menu.hit_test(x, y) {
            if let Some(outcome) = apply_omnibox_context_action(state, clipboard, &action) {
                state.context_menu.close();
                return outcome;
            }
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
                let clean = strip_url_credentials(&copied);
                clipboard.set_text(&clean);
                state.last_copied_url = Some(clean);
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

fn apply_omnibox_context_action(
    state: &mut ShellState,
    clipboard: &mut dyn ClipboardBackend,
    action: &ContextMenuAction,
) -> Option<ContextMenuPointerOutcome> {
    if state.omnibox.input.text() != state.omnibox.text {
        state.omnibox.input.set_text(state.omnibox.text.clone());
    }
    match action {
        ContextMenuAction::OmniboxUndo => {
            state.omnibox.input.undo();
            state.omnibox.text = state.omnibox.input.text().to_owned();
            Some(ContextMenuPointerOutcome::Redraw)
        }
        ContextMenuAction::OmniboxCut => {
            state.omnibox.input.cut_to(clipboard);
            state.omnibox.text = state.omnibox.input.text().to_owned();
            Some(ContextMenuPointerOutcome::Redraw)
        }
        ContextMenuAction::OmniboxCopy => {
            if state.omnibox.input.selection_range().is_some() {
                state.omnibox.input.copy_to(clipboard);
            } else if !state.omnibox.text.is_empty() {
                let clean = strip_url_credentials(&state.omnibox.text);
                clipboard.set_text(&clean);
                state.last_copied_url = Some(clean);
            }
            Some(ContextMenuPointerOutcome::Redraw)
        }
        ContextMenuAction::OmniboxPaste => {
            state.omnibox.focused = true;
            state.omnibox.input.paste_from(clipboard);
            state.omnibox.text = state.omnibox.input.text().to_owned();
            Some(ContextMenuPointerOutcome::Redraw)
        }
        ContextMenuAction::OmniboxPasteAndGo => {
            state.omnibox.input.paste_from(clipboard);
            state.omnibox.text = state.omnibox.input.text().to_owned();
            let raw = state.omnibox.text.trim();
            if raw.is_empty() {
                return Some(ContextMenuPointerOutcome::Redraw);
            }
            let target = state
                .settings
                .search_engine
                .search_url(raw)
                .filter(|_| !raw.contains("://") && !raw.contains('.'))
                .unwrap_or_else(|| classify_omnibox_input(raw, &DEFAULT_SEARCH_ENGINES[0]));
            state.omnibox.focused = false;
            state.omnibox.input.set_text(target.clone());
            state.omnibox.text = target.clone();
            state.internal_page_scroll_y = 0;
            if let Some(tab_id) = state.active_workspace().and_then(|w| w.active_tab_id) {
                if let Some(ws) = state.active_workspace_mut()
                    && let Some(tab) = ws.tabs.iter_mut().find(|t| t.tab_id == tab_id)
                {
                    tab.url = target.clone();
                }
                Some(ContextMenuPointerOutcome::Command(
                    ShellControlCommand::Navigate {
                        tab_id,
                        url: target,
                    },
                ))
            } else {
                Some(ContextMenuPointerOutcome::Command(
                    ShellControlCommand::CreateTab { url: Some(target) },
                ))
            }
        }
        ContextMenuAction::OmniboxDelete => {
            state.omnibox.input.delete_selection();
            state.omnibox.text = state.omnibox.input.text().to_owned();
            Some(ContextMenuPointerOutcome::Redraw)
        }
        ContextMenuAction::OmniboxSelectAll => {
            state.omnibox.focused = true;
            state.omnibox.input.select_all();
            Some(ContextMenuPointerOutcome::Redraw)
        }
        _ => None,
    }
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
            state.open_new_home_tab();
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

const DOUBLE_CLICK_MS: u128 = 400;

/// Track multi-click count (`1`, `2`, `3`) inside the omnibox within the double-click window.
pub(crate) fn next_omnibox_click_count(
    last_click: &mut Option<(Instant, (f32, f32), u8)>,
    cx: f32,
    cy: f32,
) -> u8 {
    let now = Instant::now();
    let count = match *last_click {
        Some((prev_t, (px, py), prev_count))
            if now.duration_since(prev_t).as_millis() <= DOUBLE_CLICK_MS
                && (cx - px).abs() <= 6.0
                && (cy - py).abs() <= 6.0 =>
        {
            if prev_count >= 3 {
                1
            } else {
                prev_count + 1
            }
        }
        _ => 1,
    };
    *last_click = Some((now, (cx, cy), count));
    count
}

/// Handle client-side window decoration drag/resize/maximize on left-press.
pub(crate) fn try_handle_csd_press(ctx: &mut WindowCtx, cx: f32, cy: f32) -> bool {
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shell::layout::compute_shell_layout;
    use crate::text_input::MemoryClipboard;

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

    #[test]
    fn omnibox_first_click_selects_all_then_click_places_caret_and_double_click_selects_word() {
        let mut state = ShellState::new("default", Some("https://www.google.com/search"));
        state.apply_host_tab_sync(
            &[(
                1,
                "Google".to_owned(),
                "https://www.google.com/search".to_owned(),
            )],
            Some(1),
        );
        let layout = compute_shell_layout(&state, 1280, 800);
        let origin_x = omnibox_text_origin_x(&layout);

        // First click on unfocused omnibox selects all.
        let drag1 = apply_omnibox_pointer_click(&mut state, &layout, origin_x + 40.0, 1, false);
        assert!(!drag1);
        assert!(state.omnibox.focused);
        assert_eq!(
            state.omnibox.input.selected_text(),
            Some("https://www.google.com/search")
        );

        // Second click while focused places caret at clicked char and starts drag.
        let prefix_w = measure_text_styled(OMNIBOX_FONT_PX, UiFont::Regular, "https://") as f32;
        let drag2 = apply_omnibox_pointer_click(&mut state, &layout, origin_x + prefix_w, 1, false);
        assert!(drag2);
        assert_eq!(state.omnibox.input.selection_range(), None);
        assert_eq!(state.omnibox.input.caret(), "https://".len());

        // Double-click inside "google" selects the word.
        let google_mid =
            measure_text_styled(OMNIBOX_FONT_PX, UiFont::Regular, "https://www.goo") as f32;
        let drag3 =
            apply_omnibox_pointer_click(&mut state, &layout, origin_x + google_mid, 2, false);
        assert!(!drag3);
        assert_eq!(state.omnibox.input.selected_text(), Some("google"));

        // Triple-click selects all.
        let drag4 =
            apply_omnibox_pointer_click(&mut state, &layout, origin_x + google_mid, 3, false);
        assert!(!drag4);
        assert_eq!(
            state.omnibox.input.selected_text(),
            Some("https://www.google.com/search")
        );
    }

    #[test]
    fn omnibox_right_click_opens_edit_menu_and_wires_clipboard() {
        let mut state = ShellState::new("default", Some("https://example.com"));
        state.apply_host_tab_sync(
            &[(1, "Example".to_owned(), "https://example.com".to_owned())],
            Some(1),
        );
        let layout = compute_shell_layout(&state, 1280, 800);
        let mut clip = MemoryClipboard::with_text("https://rust-lang.org");
        let ox = (layout.omnibox.x + layout.omnibox.width / 2) as f32;
        let oy = (layout.omnibox.y + layout.omnibox.height / 2) as f32;

        // Right-click opens omnibox menu with 7 actions.
        let open =
            apply_context_menu_pointer(&mut state, Some(&layout), &mut clip, ox, oy, true, false);
        assert_eq!(open, ContextMenuPointerOutcome::Redraw);
        assert!(state.context_menu.open);
        assert_eq!(state.context_menu.items.len(), 7);
        assert_eq!(
            state.context_menu.items[4],
            ContextMenuAction::OmniboxPasteAndGo
        );

        // Select all, then click Paste and go -> navigates to clipboard URL.
        state.omnibox.input.select_all();
        let item_rect = state.context_menu.item_rect(4).expect("Paste and go rect");
        let ix = (item_rect.x + item_rect.width / 2) as f32;
        let iy = (item_rect.y + item_rect.height / 2) as f32;
        let outcome =
            apply_context_menu_pointer(&mut state, Some(&layout), &mut clip, ix, iy, false, true);
        assert_eq!(
            outcome,
            ContextMenuPointerOutcome::Command(ShellControlCommand::Navigate {
                tab_id: 1,
                url: "https://rust-lang.org".to_owned(),
            })
        );
    }

    #[test]
    fn context_menu_copy_link_writes_to_clipboard() {
        let mut state = ShellState::new("default", Some("https://example.com"));
        let mut clip = MemoryClipboard::new();
        state.context_menu.open_at(
            10.0,
            10.0,
            Some("https://user:secret@example.com/page".to_owned()),
        );
        let copy_idx = state
            .context_menu
            .items
            .iter()
            .position(|a| matches!(a, ContextMenuAction::CopyLink(_)))
            .expect("CopyLink item");
        let rect = state.context_menu.item_rect(copy_idx).expect("item rect");
        let outcome = apply_context_menu_pointer(
            &mut state,
            None,
            &mut clip,
            (rect.x + rect.width / 2) as f32,
            (rect.y + rect.height / 2) as f32,
            false,
            true,
        );
        assert_eq!(outcome, ContextMenuPointerOutcome::Redraw);
        assert_eq!(clip.as_str(), "https://example.com/page");
        assert_eq!(
            state.last_copied_url.as_deref(),
            Some("https://example.com/page")
        );
    }
}
