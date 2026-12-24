//! Focused omnibox keyboard editing and navigation command generation.

use winit::event::KeyEvent;
use winit::keyboard::{Key, NamedKey};

use crate::model::ShellState;

/// Result of routing a pressed key event to the focused omnibox.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum OmniboxKeyOutcome {
    /// Key was ignored by the omnibox.
    None,
    /// Omnibox text or focus changed; redraw chrome.
    Redraw,
    /// User submitted a URL; emit a control navigation command and redraw.
    Navigate { tab_id: u64, url: String },
}

/// Apply a pressed keyboard event to `state.omnibox` when focused.
pub(crate) fn handle_omnibox_key(state: &mut ShellState, event: &KeyEvent) -> OmniboxKeyOutcome {
    match &event.logical_key {
        Key::Named(NamedKey::Escape) => {
            state.omnibox.focused = false;
            OmniboxKeyOutcome::Redraw
        }
        Key::Named(NamedKey::Backspace) => {
            if state.omnibox.text.pop().is_some() {
                OmniboxKeyOutcome::Redraw
            } else {
                OmniboxKeyOutcome::None
            }
        }
        Key::Named(NamedKey::Enter) => submit_omnibox(state),
        _ => append_omnibox_text(state, event),
    }
}

/// Apply a named/character key action directly (used by unit tests and non-`winit` callers).
#[cfg(test)]
pub(crate) fn apply_omnibox_input(state: &mut ShellState, key: &str) -> OmniboxKeyOutcome {
    match key {
        "Escape" => {
            state.omnibox.focused = false;
            OmniboxKeyOutcome::Redraw
        }
        "Backspace" => {
            if state.omnibox.text.pop().is_some() {
                OmniboxKeyOutcome::Redraw
            } else {
                OmniboxKeyOutcome::None
            }
        }
        "Enter" => submit_omnibox(state),
        text => {
            let printable: String = text.chars().filter(|c| !c.is_control()).collect();
            if printable.is_empty() {
                OmniboxKeyOutcome::None
            } else {
                state.omnibox.text.push_str(&printable);
                OmniboxKeyOutcome::Redraw
            }
        }
    }
}

fn append_omnibox_text(state: &mut ShellState, event: &KeyEvent) -> OmniboxKeyOutcome {
    let text = event.text.as_deref().or(match &event.logical_key {
        Key::Character(s) => Some(s.as_str()),
        _ => None,
    });
    let Some(text) = text else {
        return OmniboxKeyOutcome::None;
    };
    let printable: String = text.chars().filter(|c| !c.is_control()).collect();
    if printable.is_empty() {
        return OmniboxKeyOutcome::None;
    }
    state.omnibox.text.push_str(&printable);
    OmniboxKeyOutcome::Redraw
}

fn submit_omnibox(state: &mut ShellState) -> OmniboxKeyOutcome {
    state.omnibox.focused = false;
    let raw = state.omnibox.text.trim();
    if raw.is_empty() {
        return OmniboxKeyOutcome::Redraw;
    }
    let normalized = normalize_omnibox_url(raw);
    state.omnibox.text = normalized.clone();
    let Some(ws) = state.active_workspace_mut() else {
        return OmniboxKeyOutcome::Redraw;
    };
    let Some(active_id) = ws.active_tab_id else {
        return OmniboxKeyOutcome::Redraw;
    };
    if let Some(tab) = ws.tabs.iter_mut().find(|t| t.tab_id == active_id) {
        tab.url = normalized.clone();
    }
    OmniboxKeyOutcome::Navigate {
        tab_id: active_id,
        url: normalized,
    }
}

fn normalize_omnibox_url(raw: &str) -> String {
    if raw.contains("://") || raw.starts_with("about:") {
        raw.to_owned()
    } else {
        format!("https://{raw}")
    }
}

/// Clear omnibox focus when the user clicks inside the web content pane.
pub(crate) fn blur_omnibox_for_content_click(state: &mut ShellState) -> bool {
    if state.omnibox.focused {
        state.omnibox.focused = false;
        true
    } else {
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn omnibox_enter_emits_navigate_and_updates_active_tab() {
        let mut state = ShellState::new("default", Some("https://start.test"));
        state.apply_host_tab_sync(
            &[(10, "Start".to_owned(), "https://start.test".to_owned())],
            Some(10),
        );
        state.omnibox.focused = true;
        state.omnibox.text = "https://example.test/docs".to_owned();

        let outcome = apply_omnibox_input(&mut state, "Enter");
        assert!(!state.omnibox.focused);
        let active_id = state.active_tab().expect("active tab").tab_id;
        assert_eq!(
            outcome,
            OmniboxKeyOutcome::Navigate {
                tab_id: active_id,
                url: "https://example.test/docs".to_owned(),
            }
        );
        assert_eq!(
            state.active_tab().expect("active tab").url,
            "https://example.test/docs"
        );
    }

    #[test]
    fn omnibox_typing_backspace_and_escape_work() {
        let mut state = ShellState::new("default", Some("about:blank"));
        state.omnibox.focused = true;
        state.omnibox.text.clear();

        assert_eq!(
            apply_omnibox_input(&mut state, "ab"),
            OmniboxKeyOutcome::Redraw
        );
        assert_eq!(
            apply_omnibox_input(&mut state, "Backspace"),
            OmniboxKeyOutcome::Redraw
        );
        assert_eq!(state.omnibox.text, "a");

        assert_eq!(
            apply_omnibox_input(&mut state, "Escape"),
            OmniboxKeyOutcome::Redraw
        );
        assert!(!state.omnibox.focused);
    }

    #[test]
    fn content_pane_click_clears_omnibox_focus() {
        let mut state = ShellState::new("default", Some("https://start.test"));
        state.omnibox.focused = true;
        assert!(blur_omnibox_for_content_click(&mut state));
        assert!(!state.omnibox.focused);
        assert!(!blur_omnibox_for_content_click(&mut state));
    }
}
