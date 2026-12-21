//! UTF-8 / UTF-16 offset conversion helpers for DOM text ranges and offsets.

/// Convert a UTF-16 code-unit offset inside `text` into its exact UTF-8 byte offset.
///
/// Returns `None` if `utf16_offset` splits a surrogate pair or exceeds the string length.
#[must_use]
pub fn utf16_to_utf8_offset(text: &str, utf16_offset: usize) -> Option<usize> {
    let mut units = 0usize;
    for (byte_idx, ch) in text.char_indices() {
        if units == utf16_offset {
            return Some(byte_idx);
        }
        units = units.saturating_add(ch.len_utf16());
        if units > utf16_offset {
            return None;
        }
    }
    (units == utf16_offset).then_some(text.len())
}

/// Convert a UTF-8 byte offset inside `text` into its exact UTF-16 code-unit offset.
///
/// Returns `None` if `utf8_offset` is out of bounds or not on a UTF-8 char boundary.
#[must_use]
pub fn utf8_to_utf16_offset(text: &str, utf8_offset: usize) -> Option<usize> {
    let prefix = text.get(..utf8_offset)?;
    Some(prefix.encode_utf16().count())
}
