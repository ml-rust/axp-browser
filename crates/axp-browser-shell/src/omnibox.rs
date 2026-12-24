//! Focused omnibox keyboard editing and navigation command generation.

use winit::event::KeyEvent;
use winit::keyboard::{Key, NamedKey};

use crate::model::ShellState;

/// Active interaction mode for the omnibox surface.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum OmniMode {
    /// Focused address bar showing the current URL.
    #[default]
    Focus,
    /// Showing live typed URL, tab, bookmark, history, and engine suggestions.
    Suggest,
    /// Editing the raw URL string.
    EditUrl,
    /// Searching local browser commands (`Ctrl+K`).
    Commands,
    /// Selecting the active search engine.
    Engine,
    /// Searching open tabs across spaces.
    TabSearch,
}

/// Configured search engine template for non-URL omnibox queries.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SearchEngine {
    /// Stable identifier (for example `"duckduckgo"`).
    pub id: &'static str,
    /// Human-readable engine name.
    pub name: &'static str,
    /// URL template containing `%s` where the percent-encoded query is inserted.
    pub query_url: &'static str,
}

/// Built-in search engines available in the omnibox.
pub const DEFAULT_SEARCH_ENGINES: &[SearchEngine] = &[
    SearchEngine {
        id: "duckduckgo",
        name: "DuckDuckGo",
        query_url: "https://duckduckgo.com/?q=%s",
    },
    SearchEngine {
        id: "google",
        name: "Google",
        query_url: "https://www.google.com/search?q=%s",
    },
    SearchEngine {
        id: "brave",
        name: "Brave Search",
        query_url: "https://search.brave.com/search?q=%s",
    },
];

/// Category of an omnibox suggestion row.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OmniSuggestionKind {
    /// Direct URL typed by the user.
    TypedUrl,
    /// Matching already-open tab.
    OpenTab,
    /// Matching local bookmark.
    Bookmark,
    /// Matching local history entry.
    History,
    /// Search engine query using the configured engine.
    SearchEngine,
    /// Local browser command.
    Command,
}

/// Single ranked suggestion displayed below the omnibox.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OmniSuggestion {
    /// Source category for ranking and icon display.
    pub kind: OmniSuggestionKind,
    /// Primary label shown to the user.
    pub label: String,
    /// Target URL, tab reference, or command identifier.
    pub target: String,
}

/// Classify raw omnibox input as a direct URL or a search query URL.
pub fn classify_omnibox_input(raw: &str, engine: &SearchEngine) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    if has_explicit_url_scheme(trimmed) {
        return trimmed.to_owned();
    }
    if looks_like_host(trimmed) {
        return format!("https://{trimmed}");
    }
    build_search_url(trimmed, engine)
}

/// Build ranked omnibox suggestions: typed URL, open tabs, bookmarks, history, then search engine.
pub fn build_omni_suggestions(
    query: &str,
    open_tabs: &[(u64, String, String)],
    bookmarks: &[(String, String)],
    history: &[(String, String)],
    engine: &SearchEngine,
) -> Vec<OmniSuggestion> {
    let trimmed = query.trim();
    let needle = trimmed.to_ascii_lowercase();
    let mut out = Vec::new();

    if !trimmed.is_empty() && is_direct_url(trimmed) {
        let target = classify_omnibox_input(trimmed, engine);
        out.push(OmniSuggestion {
            kind: OmniSuggestionKind::TypedUrl,
            label: target.clone(),
            target,
        });
    }

    for (_, title, url) in open_tabs {
        if matches_query(title, url, &needle) {
            out.push(OmniSuggestion {
                kind: OmniSuggestionKind::OpenTab,
                label: if title.is_empty() {
                    url.clone()
                } else {
                    title.clone()
                },
                target: url.clone(),
            });
        }
    }

    for (title, url) in bookmarks {
        if matches_query(title, url, &needle) {
            out.push(OmniSuggestion {
                kind: OmniSuggestionKind::Bookmark,
                label: if title.is_empty() {
                    url.clone()
                } else {
                    title.clone()
                },
                target: url.clone(),
            });
        }
    }

    for (title, url) in history {
        if matches_query(title, url, &needle) {
            out.push(OmniSuggestion {
                kind: OmniSuggestionKind::History,
                label: if title.is_empty() {
                    url.clone()
                } else {
                    title.clone()
                },
                target: url.clone(),
            });
        }
    }

    if !trimmed.is_empty() {
        out.push(OmniSuggestion {
            kind: OmniSuggestionKind::SearchEngine,
            label: format!("Search {} for {trimmed}", engine.name),
            target: build_search_url(trimmed, engine),
        });
    }

    out
}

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
    let normalized = classify_omnibox_input(raw, &DEFAULT_SEARCH_ENGINES[0]);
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

fn is_direct_url(trimmed: &str) -> bool {
    has_explicit_url_scheme(trimmed) || looks_like_host(trimmed)
}

fn has_explicit_url_scheme(s: &str) -> bool {
    let lower = s.to_ascii_lowercase();
    lower.starts_with("http://")
        || lower.starts_with("https://")
        || lower.starts_with("browsr://")
        || lower.starts_with("about:")
}

fn looks_like_host(s: &str) -> bool {
    if s.chars().any(char::is_whitespace) {
        return false;
    }
    let authority_end = s.find(['/', '?', '#']).unwrap_or(s.len());
    let authority = &s[..authority_end];
    if authority.is_empty() {
        return false;
    }
    let host = match authority.rsplit_once(':') {
        Some((h, port)) if !port.is_empty() && port.bytes().all(|b| b.is_ascii_digit()) => h,
        Some(_) => return false,
        None => authority,
    };
    if host.eq_ignore_ascii_case("localhost") {
        return true;
    }
    if host.starts_with('.') || host.ends_with('.') || !host.contains('.') {
        return false;
    }
    let labels: Vec<&str> = host.split('.').collect();
    let valid_labels = labels
        .iter()
        .all(|lbl| !lbl.is_empty() && lbl.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-'));
    if !valid_labels {
        return false;
    }
    let Some(tld) = labels.last() else {
        return false;
    };
    (tld.len() >= 2 && tld.bytes().all(|b| b.is_ascii_alphabetic()))
        || (tld.len() >= 4 && tld.to_ascii_lowercase().starts_with("xn--"))
}

fn build_search_url(query: &str, engine: &SearchEngine) -> String {
    let encoded = percent_encode_query(query);
    engine.query_url.replace("%s", &encoded)
}

fn percent_encode_query(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for byte in input.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~') {
            out.push(byte as char);
        } else {
            out.push('%');
            out.push(hex_upper(byte >> 4));
            out.push(hex_upper(byte & 0x0f));
        }
    }
    out
}

fn hex_upper(nibble: u8) -> char {
    match nibble {
        0..=9 => (b'0' + nibble) as char,
        _ => (b'A' + (nibble - 10)) as char,
    }
}

fn matches_query(title: &str, url: &str, needle: &str) -> bool {
    if needle.is_empty() {
        return true;
    }
    title.to_ascii_lowercase().contains(needle) || url.to_ascii_lowercase().contains(needle)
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

    #[test]
    fn classify_url_vs_search_queries() {
        let ddg = &DEFAULT_SEARCH_ENGINES[0];
        let brave = &DEFAULT_SEARCH_ENGINES[2];
        assert_eq!(
            classify_omnibox_input("https://example.com/a", ddg),
            "https://example.com/a"
        );
        assert_eq!(
            classify_omnibox_input("browsr://settings", ddg),
            "browsr://settings"
        );
        assert_eq!(classify_omnibox_input("about:blank", ddg), "about:blank");
        assert_eq!(
            classify_omnibox_input("localhost:8080/app", ddg),
            "https://localhost:8080/app"
        );
        assert_eq!(
            classify_omnibox_input("example.org/docs", ddg),
            "https://example.org/docs"
        );
        assert_eq!(
            classify_omnibox_input("rust lang", ddg),
            "https://duckduckgo.com/?q=rust%20lang"
        );
        assert_eq!(
            classify_omnibox_input("weather", brave),
            "https://search.brave.com/search?q=weather"
        );
    }

    #[test]
    fn suggestions_follow_interaction_contract_order() {
        let engine = &DEFAULT_SEARCH_ENGINES[0];
        let tabs = [(
            1,
            "Rust Docs".to_owned(),
            "https://rust-lang.org".to_owned(),
        )];
        let bookmarks = [(
            "Rust Book".to_owned(),
            "https://doc.rust-lang.org/book".to_owned(),
        )];
        let history = [(
            "Rust Forum".to_owned(),
            "https://users.rust-lang.org".to_owned(),
        )];

        let url_suggestions =
            build_omni_suggestions("rust-lang.org", &tabs, &bookmarks, &history, engine);
        let kinds: Vec<OmniSuggestionKind> = url_suggestions.iter().map(|s| s.kind).collect();
        assert_eq!(
            kinds,
            vec![
                OmniSuggestionKind::TypedUrl,
                OmniSuggestionKind::OpenTab,
                OmniSuggestionKind::Bookmark,
                OmniSuggestionKind::History,
                OmniSuggestionKind::SearchEngine,
            ]
        );

        let search_suggestions =
            build_omni_suggestions("rust", &tabs, &bookmarks, &history, engine);
        let search_kinds: Vec<OmniSuggestionKind> =
            search_suggestions.iter().map(|s| s.kind).collect();
        assert_eq!(
            search_kinds,
            vec![
                OmniSuggestionKind::OpenTab,
                OmniSuggestionKind::Bookmark,
                OmniSuggestionKind::History,
                OmniSuggestionKind::SearchEngine,
            ]
        );
    }
}
