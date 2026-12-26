//! Pure-Rust UTF-8 text input state, IME preedit, clipboard backends, and URL credential stripping.

use std::fmt;

/// Maximum number of snapshots retained in each undo/redo stack.
const MAX_UNDO_ENTRIES: usize = 64;

/// Platform-agnostic clipboard interface for text editing operations.
pub trait ClipboardBackend {
    /// Return the current UTF-8 text stored in the clipboard, if any.
    fn get_text(&mut self) -> Option<String>;
    /// Write UTF-8 `text` to the clipboard, returning `true` on success.
    fn set_text(&mut self, text: &str) -> bool;
}

/// Typed error returned by [`SystemClipboard`] when the OS clipboard is unavailable.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClipboardError(pub String);

impl fmt::Display for ClipboardError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "system clipboard error: {}", self.0)
    }
}

impl std::error::Error for ClipboardError {}

/// OS-native [`ClipboardBackend`] backed by `arboard` (Win32, `NSPasteboard`, Wayland/X11).
///
/// Degrades gracefully if the desktop clipboard seat is temporarily unavailable.
pub struct SystemClipboard {
    inner: Option<arboard::Clipboard>,
    last_error: Option<String>,
}

impl fmt::Debug for SystemClipboard {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SystemClipboard")
            .field("connected", &self.inner.is_some())
            .field("last_error", &self.last_error)
            .finish()
    }
}

impl Default for SystemClipboard {
    fn default() -> Self {
        Self::new_graceful()
    }
}

impl SystemClipboard {
    /// Open a connection to the native OS clipboard, returning a typed error if unavailable.
    pub fn new() -> Result<Self, ClipboardError> {
        let clipboard = arboard::Clipboard::new().map_err(|err| ClipboardError(err.to_string()))?;
        Ok(Self {
            inner: Some(clipboard),
            last_error: None,
        })
    }

    /// Open the native OS clipboard, degrading gracefully with [`Self::last_error`] if unavailable.
    #[must_use]
    pub fn new_graceful() -> Self {
        match arboard::Clipboard::new() {
            Ok(clipboard) => Self {
                inner: Some(clipboard),
                last_error: None,
            },
            Err(err) => Self {
                inner: None,
                last_error: Some(err.to_string()),
            },
        }
    }

    /// Return the most recent OS clipboard error message, if any.
    #[must_use]
    pub fn last_error(&self) -> Option<&str> {
        self.last_error.as_deref()
    }

    fn ensure_connected(&mut self) -> Result<&mut arboard::Clipboard, ClipboardError> {
        if self.inner.is_none() {
            match arboard::Clipboard::new() {
                Ok(clipboard) => {
                    self.inner = Some(clipboard);
                    self.last_error = None;
                }
                Err(err) => {
                    let msg = err.to_string();
                    self.last_error = Some(msg.clone());
                    return Err(ClipboardError(msg));
                }
            }
        }
        self.inner
            .as_mut()
            .ok_or_else(|| ClipboardError("clipboard handle unavailable".to_owned()))
    }

    /// Read UTF-8 text from the OS clipboard, returning `Ok(None)` when empty.
    pub fn read_text(&mut self) -> Result<Option<String>, ClipboardError> {
        let clipboard = self.ensure_connected()?;
        match clipboard.get_text() {
            Ok(text) => {
                self.last_error = None;
                Ok(Some(text))
            }
            Err(arboard::Error::ContentNotAvailable) => {
                self.last_error = None;
                Ok(None)
            }
            Err(err) => {
                let msg = err.to_string();
                self.last_error = Some(msg.clone());
                Err(ClipboardError(msg))
            }
        }
    }

    /// Write UTF-8 `text` to the OS clipboard.
    pub fn write_text(&mut self, text: &str) -> Result<(), ClipboardError> {
        let clipboard = self.ensure_connected()?;
        match clipboard.set_text(text) {
            Ok(()) => {
                self.last_error = None;
                Ok(())
            }
            Err(err) => {
                let msg = err.to_string();
                self.last_error = Some(msg.clone());
                Err(ClipboardError(msg))
            }
        }
    }
}

impl ClipboardBackend for SystemClipboard {
    fn get_text(&mut self) -> Option<String> {
        self.read_text().ok().flatten()
    }

    fn set_text(&mut self, text: &str) -> bool {
        self.write_text(text).is_ok()
    }
}

/// Deterministic in-memory [`ClipboardBackend`] for tests and headless runs.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MemoryClipboard {
    text: String,
}

impl MemoryClipboard {
    /// Create an empty in-memory clipboard.
    pub fn new() -> Self {
        Self::default()
    }

    /// Create an in-memory clipboard pre-populated with `text`.
    pub fn with_text(text: impl Into<String>) -> Self {
        Self { text: text.into() }
    }

    /// Borrow the current clipboard text.
    pub fn as_str(&self) -> &str {
        &self.text
    }
}

impl ClipboardBackend for MemoryClipboard {
    fn get_text(&mut self) -> Option<String> {
        Some(self.text.clone())
    }

    fn set_text(&mut self, text: &str) -> bool {
        self.text.clear();
        self.text.push_str(text);
        true
    }
}

/// Strip `user:pass@` credentials from `http://` and `https://` URLs.
///
/// Preserves the scheme, host, port, path, query, and fragment.
pub fn strip_url_credentials(url: &str) -> String {
    let scheme_len = if url.len() >= 8 && url[..8].eq_ignore_ascii_case("https://") {
        8
    } else if url.len() >= 7 && url[..7].eq_ignore_ascii_case("http://") {
        7
    } else {
        return url.to_owned();
    };
    let scheme = &url[..scheme_len];
    let rest = &url[scheme_len..];
    let authority_end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let authority = &rest[..authority_end];
    let tail = &rest[authority_end..];
    let Some(at_pos) = authority.rfind('@') else {
        return url.to_owned();
    };
    let host_and_port = &authority[at_pos + 1..];
    format!("{scheme}{host_and_port}{tail}")
}

/// UTF-8 char-boundary-safe text buffer with selection, IME preedit, and undo/redo.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TextInputState {
    text: String,
    caret: usize,
    anchor: Option<usize>,
    preedit: Option<String>,
    undo_stack: Vec<(String, usize)>,
    redo_stack: Vec<(String, usize)>,
}

impl TextInputState {
    /// Create an empty text input state.
    pub fn new() -> Self {
        Self::default()
    }

    /// Create a text input state initialized with `text` and caret at the end.
    pub fn with_text(text: impl Into<String>) -> Self {
        let text = text.into();
        let caret = text.len();
        Self {
            text,
            caret,
            ..Self::default()
        }
    }

    /// Return the committed text without active IME preedit.
    pub fn text(&self) -> &str {
        &self.text
    }

    /// Return the display text with any active IME preedit spliced at the caret.
    pub fn display_text(&self) -> String {
        let Some(preedit) = self.preedit.as_deref() else {
            return self.text.clone();
        };
        let mut out = String::with_capacity(self.text.len() + preedit.len());
        let caret = clamp_char_boundary(&self.text, self.caret);
        out.push_str(&self.text[..caret]);
        out.push_str(preedit);
        out.push_str(&self.text[caret..]);
        out
    }

    /// Return the current caret byte offset (always on a UTF-8 char boundary).
    pub fn caret(&self) -> usize {
        self.caret
    }

    /// Return the active selection byte range `(start, end)` with `start < end`.
    pub fn selection_range(&self) -> Option<(usize, usize)> {
        let anchor = clamp_char_boundary(&self.text, self.anchor?);
        let caret = clamp_char_boundary(&self.text, self.caret);
        if anchor == caret {
            None
        } else {
            Some((anchor.min(caret), anchor.max(caret)))
        }
    }

    /// Return the currently selected slice, if any.
    pub fn selected_text(&self) -> Option<&str> {
        let (start, end) = self.selection_range()?;
        self.text.get(start..end)
    }

    /// Return `true` when an active IME composition string is present.
    pub fn has_preedit(&self) -> bool {
        self.preedit.as_deref().is_some_and(|s| !s.is_empty())
    }

    /// Replace the entire text, record an undo entry if changed, and move caret to the end.
    pub fn set_text(&mut self, text: impl Into<String>) {
        let next = text.into();
        if next != self.text {
            self.push_undo();
            self.redo_stack.clear();
            self.text = next;
        }
        self.caret = self.text.len();
        self.anchor = None;
        self.preedit = None;
    }

    /// Select the entire text buffer.
    pub fn select_all(&mut self) {
        self.anchor = Some(0);
        self.caret = self.text.len();
    }

    /// Clear the active selection without moving the caret.
    pub fn clear_selection(&mut self) {
        self.anchor = None;
    }

    /// Move the caret to `byte_idx` (clamped to a UTF-8 char boundary), optionally extending selection.
    pub fn set_caret(&mut self, byte_idx: usize, extend: bool) {
        self.preedit = None;
        self.move_caret_to(byte_idx, extend);
    }

    /// Select the word, whitespace run, or punctuation token containing `byte_idx`.
    pub fn select_word_at(&mut self, byte_idx: usize) {
        self.preedit = None;
        if self.text.is_empty() {
            self.caret = 0;
            self.anchor = None;
            return;
        }
        let mut pos = clamp_char_boundary(&self.text, byte_idx);
        if pos >= self.text.len() {
            pos = prev_char_boundary(&self.text, self.text.len());
        }
        let Some(target_ch) = self.text[pos..].chars().next() else {
            return;
        };
        let kind = char_class(target_ch);
        let mut start = pos;
        for (idx, ch) in self.text[..pos].char_indices().rev() {
            if char_class(ch) != kind {
                break;
            }
            start = idx;
        }
        let mut end = pos + target_ch.len_utf8();
        for (rel_idx, ch) in self.text[end..].char_indices() {
            if char_class(ch) != kind {
                return self.set_selection(start, end + rel_idx);
            }
        }
        end = self.text.len();
        self.set_selection(start, end);
    }

    /// Delete the active selection (recording an undo snapshot), returning `true` if text was removed.
    pub fn delete_selection(&mut self) -> bool {
        self.preedit = None;
        self.delete_selection_with_undo()
    }

    /// Compute the closest UTF-8 byte boundary for pointer coordinate `local_x` relative to text origin.
    #[must_use]
    pub fn byte_index_from_x(&self, local_x: f32, measure: impl Fn(&str) -> f32) -> usize {
        if !local_x.is_finite() || local_x <= 0.0 || self.text.is_empty() {
            return 0;
        }
        let mut prev_byte = 0usize;
        let mut prev_w = 0.0_f32;
        for (byte_idx, ch) in self.text.char_indices() {
            let next_byte = byte_idx + ch.len_utf8();
            let next_w = measure(&self.text[..next_byte]);
            if local_x < (prev_w + next_w) * 0.5 {
                return prev_byte;
            }
            prev_byte = next_byte;
            prev_w = next_w;
        }
        self.text.len()
    }

    fn set_selection(&mut self, start: usize, end: usize) {
        let s = clamp_char_boundary(&self.text, start);
        let e = clamp_char_boundary(&self.text, end);
        if s == e {
            self.anchor = None;
            self.caret = s;
        } else {
            self.anchor = Some(s);
            self.caret = e;
        }
    }

    /// Insert `s` at the caret, replacing any active selection.
    pub fn insert_text(&mut self, s: &str) {
        self.preedit = None;
        if s.is_empty() && self.selection_range().is_none() {
            return;
        }
        self.push_undo();
        self.redo_stack.clear();
        self.delete_selection_inner();
        let caret = clamp_char_boundary(&self.text, self.caret);
        self.text.insert_str(caret, s);
        self.caret = caret + s.len();
    }

    /// Delete the active selection or the single UTF-8 scalar before the caret.
    pub fn delete_backward(&mut self) {
        self.preedit = None;
        if self.delete_selection_with_undo() || self.caret == 0 {
            return;
        }
        self.push_undo();
        self.redo_stack.clear();
        let prev = prev_char_boundary(&self.text, self.caret);
        let caret = clamp_char_boundary(&self.text, self.caret);
        self.text.drain(prev..caret);
        self.caret = prev;
    }

    /// Delete the active selection or the single UTF-8 scalar after the caret.
    pub fn delete_forward(&mut self) {
        self.preedit = None;
        if self.delete_selection_with_undo() || self.caret >= self.text.len() {
            return;
        }
        self.push_undo();
        self.redo_stack.clear();
        let caret = clamp_char_boundary(&self.text, self.caret);
        let next = next_char_boundary(&self.text, caret);
        self.text.drain(caret..next);
    }

    /// Move the caret left by one scalar or word, optionally extending the selection.
    pub fn move_left(&mut self, extend: bool, word: bool) {
        if !extend
            && !word
            && let Some((start, _)) = self.selection_range()
        {
            self.caret = start;
            self.anchor = None;
            return;
        }
        let target = if word {
            prev_word_boundary(&self.text, self.caret)
        } else {
            prev_char_boundary(&self.text, self.caret)
        };
        self.move_caret_to(target, extend);
    }

    /// Move the caret right by one scalar or word, optionally extending the selection.
    pub fn move_right(&mut self, extend: bool, word: bool) {
        if !extend
            && !word
            && let Some((_, end)) = self.selection_range()
        {
            self.caret = end;
            self.anchor = None;
            return;
        }
        let target = if word {
            next_word_boundary(&self.text, self.caret)
        } else {
            next_char_boundary(&self.text, self.caret)
        };
        self.move_caret_to(target, extend);
    }

    /// Move the caret to the start of the buffer, optionally extending the selection.
    pub fn move_home(&mut self, extend: bool) {
        self.move_caret_to(0, extend);
    }

    /// Move the caret to the end of the buffer, optionally extending the selection.
    pub fn move_end(&mut self, extend: bool) {
        self.move_caret_to(self.text.len(), extend);
    }

    /// Update the active IME composition text.
    pub fn set_preedit(&mut self, preedit: Option<String>) {
        self.preedit = preedit.filter(|s| !s.is_empty());
    }

    /// Commit any active IME composition string into the buffer.
    pub fn commit_preedit(&mut self) {
        if let Some(preedit) = self.preedit.take()
            && !preedit.is_empty()
        {
            self.insert_text(&preedit);
        }
    }

    /// Discard any active IME composition string without inserting it.
    pub fn clear_preedit(&mut self) {
        self.preedit = None;
    }

    /// Revert to the most recent undo snapshot, returning `true` if state changed.
    pub fn undo(&mut self) -> bool {
        let Some((prev_text, prev_caret)) = self.undo_stack.pop() else {
            return false;
        };
        push_bounded(&mut self.redo_stack, (self.text.clone(), self.caret));
        self.text = prev_text;
        self.caret = clamp_char_boundary(&self.text, prev_caret);
        self.anchor = None;
        self.preedit = None;
        true
    }

    /// Reapply the most recently undone snapshot, returning `true` if state changed.
    pub fn redo(&mut self) -> bool {
        let Some((next_text, next_caret)) = self.redo_stack.pop() else {
            return false;
        };
        push_bounded(&mut self.undo_stack, (self.text.clone(), self.caret));
        self.text = next_text;
        self.caret = clamp_char_boundary(&self.text, next_caret);
        self.anchor = None;
        self.preedit = None;
        true
    }

    /// Copy the active selection to `clip`, returning `true` if text was written.
    pub fn copy_to(&self, clip: &mut dyn ClipboardBackend) -> bool {
        let Some(selected) = self.selected_text() else {
            return false;
        };
        clip.set_text(selected)
    }

    /// Cut the active selection to `clip`, returning `true` if text was cut.
    pub fn cut_to(&mut self, clip: &mut dyn ClipboardBackend) -> bool {
        let Some(selected) = self.selected_text() else {
            return false;
        };
        if !clip.set_text(selected) {
            return false;
        }
        self.preedit = None;
        self.push_undo();
        self.redo_stack.clear();
        self.delete_selection_inner();
        true
    }

    /// Paste text from `clip` at the caret, replacing any active selection.
    pub fn paste_from(&mut self, clip: &mut dyn ClipboardBackend) -> bool {
        let Some(text) = clip.get_text() else {
            return false;
        };
        if text.is_empty() {
            return false;
        }
        self.insert_text(&text);
        true
    }

    fn move_caret_to(&mut self, target: usize, extend: bool) {
        if extend {
            if self.anchor.is_none() {
                self.anchor = Some(self.caret);
            }
            self.caret = clamp_char_boundary(&self.text, target);
            if self.anchor == Some(self.caret) {
                self.anchor = None;
            }
        } else {
            self.anchor = None;
            self.caret = clamp_char_boundary(&self.text, target);
        }
    }

    fn delete_selection_with_undo(&mut self) -> bool {
        if self.selection_range().is_none() {
            return false;
        }
        self.push_undo();
        self.redo_stack.clear();
        self.delete_selection_inner();
        true
    }

    fn delete_selection_inner(&mut self) {
        if let Some((start, end)) = self.selection_range() {
            self.text.drain(start..end);
            self.caret = start;
            self.anchor = None;
        }
    }

    fn push_undo(&mut self) {
        push_bounded(&mut self.undo_stack, (self.text.clone(), self.caret));
    }
}

fn push_bounded(stack: &mut Vec<(String, usize)>, entry: (String, usize)) {
    if stack.len() >= MAX_UNDO_ENTRIES {
        stack.remove(0);
    }
    stack.push(entry);
}

fn clamp_char_boundary(s: &str, idx: usize) -> usize {
    let mut pos = idx.min(s.len());
    while pos > 0 && !s.is_char_boundary(pos) {
        pos -= 1;
    }
    pos
}

fn prev_char_boundary(s: &str, idx: usize) -> usize {
    let clamped = clamp_char_boundary(s, idx);
    s[..clamped]
        .char_indices()
        .next_back()
        .map_or(0, |(pos, _)| pos)
}

fn next_char_boundary(s: &str, idx: usize) -> usize {
    let clamped = clamp_char_boundary(s, idx);
    s[clamped..]
        .chars()
        .next()
        .map_or(s.len(), |ch| clamped + ch.len_utf8())
}

fn is_word_char(ch: char) -> bool {
    ch.is_alphanumeric() || ch == '_'
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CharClass {
    Word,
    Whitespace,
    Punct,
}

fn char_class(ch: char) -> CharClass {
    if is_word_char(ch) {
        CharClass::Word
    } else if ch.is_whitespace() {
        CharClass::Whitespace
    } else {
        CharClass::Punct
    }
}

fn prev_word_boundary(s: &str, idx: usize) -> usize {
    let clamped = clamp_char_boundary(s, idx);
    let mut iter = s[..clamped].char_indices().rev().peekable();
    while let Some(&(_, ch)) = iter.peek() {
        if is_word_char(ch) {
            break;
        }
        iter.next();
    }
    let mut pos = 0;
    for (byte_idx, ch) in iter {
        if !is_word_char(ch) {
            break;
        }
        pos = byte_idx;
    }
    pos
}

fn next_word_boundary(s: &str, idx: usize) -> usize {
    let clamped = clamp_char_boundary(s, idx);
    let mut iter = s[clamped..].char_indices().peekable();
    while let Some(&(_, ch)) = iter.peek() {
        if is_word_char(ch) {
            break;
        }
        iter.next();
    }
    for (rel_idx, ch) in iter {
        if !is_word_char(ch) {
            return clamped + rel_idx;
        }
    }
    s.len()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strip_credentials_preserves_rest_of_url() {
        assert_eq!(
            strip_url_credentials("https://user:pass@example.com:8443/path?q=1#frag"),
            "https://example.com:8443/path?q=1#frag"
        );
        assert_eq!(
            strip_url_credentials("http://alice@example.org/"),
            "http://example.org/"
        );
        assert_eq!(
            strip_url_credentials("https://user:p@ss@example.com/a"),
            "https://example.com/a"
        );
        assert_eq!(
            strip_url_credentials("https://example.com/user@domain"),
            "https://example.com/user@domain"
        );
        assert_eq!(
            strip_url_credentials("browsr://settings"),
            "browsr://settings"
        );
    }

    #[test]
    fn caret_movement_word_jump_and_shift_selection() {
        let mut input = TextInputState::with_text("hello world rust");
        input.move_left(false, true);
        assert_eq!(&input.text()[input.caret()..], "rust");
        input.move_left(true, true);
        assert_eq!(input.selected_text(), Some("world "));
        input.move_home(false);
        assert_eq!(input.caret(), 0);
        input.move_right(true, true);
        assert_eq!(input.selected_text(), Some("hello"));
        input.move_end(true);
        assert_eq!(input.selected_text(), Some("hello world rust"));
        input.clear_selection();
        assert_eq!(input.selection_range(), None);
        input.move_left(false, false);
        assert_eq!(input.caret(), input.text().len() - 1);
    }

    #[test]
    fn utf8_multibyte_safety() {
        let mut input = TextInputState::with_text("aé🦀b");
        input.move_left(false, false);
        input.move_left(false, false);
        assert_eq!(&input.text()[..input.caret()], "aé");
        input.delete_backward();
        assert_eq!(input.text(), "a🦀b");
        input.delete_forward();
        assert_eq!(input.text(), "ab");
        input.insert_text("日本語");
        assert_eq!(input.text(), "a日本語b");
        assert!(input.text().is_char_boundary(input.caret()));
    }

    #[test]
    fn undo_redo_and_stack_cap() {
        let mut input = TextInputState::new();
        for i in 0..(MAX_UNDO_ENTRIES + 10) {
            input.insert_text(&format!("{i} "));
        }
        assert!(input.undo_stack.len() <= MAX_UNDO_ENTRIES);
        let latest = input.text().to_owned();
        assert!(input.undo());
        assert_ne!(input.text(), latest);
        assert!(input.redo());
        assert_eq!(input.text(), latest);
    }

    #[test]
    fn ime_preedit_and_commit() {
        let mut input = TextInputState::with_text("ab");
        input.move_left(false, false);
        input.set_preedit(Some("かん".to_owned()));
        assert!(input.has_preedit());
        assert_eq!(input.text(), "ab");
        assert_eq!(input.display_text(), "aかんb");
        input.commit_preedit();
        assert!(!input.has_preedit());
        assert_eq!(input.text(), "aかんb");
        input.set_preedit(Some("x".to_owned()));
        input.clear_preedit();
        assert_eq!(input.display_text(), "aかんb");
    }

    #[test]
    fn clipboard_copy_cut_paste() {
        let mut clip = MemoryClipboard::new();
        let mut input = TextInputState::with_text("alpha beta");
        input.select_all();
        assert!(input.copy_to(&mut clip));
        assert_eq!(clip.as_str(), "alpha beta");
        input.move_home(false);
        input.move_right(true, true);
        assert!(input.cut_to(&mut clip));
        assert_eq!(clip.as_str(), "alpha");
        assert_eq!(input.text(), " beta");
        input.move_end(false);
        assert!(input.paste_from(&mut clip));
        assert_eq!(input.text(), " betaalpha");
    }

    #[test]
    fn system_clipboard_graceful_init_never_panics() {
        let clip = SystemClipboard::new_graceful();
        let dbg = format!("{clip:?}");
        assert!(dbg.contains("SystemClipboard"));
        if clip.inner.is_none() {
            assert!(clip.last_error().is_some());
        }
    }

    #[test]
    fn byte_index_from_x_and_drag_selection_handles_utf8() {
        let mut input = TextInputState::with_text("https://ex🦀.com");
        // Monospace 10px per char measurement.
        let measure = |s: &str| s.chars().count() as f32 * 10.0;
        assert_eq!(input.byte_index_from_x(-5.0, measure), 0);
        assert_eq!(input.byte_index_from_x(24.0, measure), 2);
        assert_eq!(input.byte_index_from_x(26.0, measure), 3);
        let after_crab = input.byte_index_from_x(112.0, measure);
        assert_eq!(&input.text()[..after_crab], "https://ex🦀");
        input.set_caret(8, false);
        input.set_caret(after_crab, true);
        assert_eq!(input.selected_text(), Some("ex🦀"));
        assert!(input.delete_selection());
        assert_eq!(input.text(), "https://.com");
    }

    #[test]
    fn select_word_at_selects_url_segment() {
        let mut input = TextInputState::with_text("https://www.google.com/search");
        // Click inside "google" (starts at byte 12).
        input.select_word_at(14);
        assert_eq!(input.selected_text(), Some("google"));
        // Click at end of string selects "search".
        input.select_word_at(input.text().len());
        assert_eq!(input.selected_text(), Some("search"));
    }
}
