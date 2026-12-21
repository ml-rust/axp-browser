//! UAX #14 line breaking for CJK ideographs, Southeast Asian scripts, soft hyphens, and `white-space`.

/// Line break opportunity classification attached to a byte offset in UTF-8 text.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum BreakOpportunity {
    /// No line break allowed.
    None,
    /// Optional break opportunity (whitespace, CJK boundary, Thai syllable, ZWSP).
    Allowed,
    /// Soft hyphen (`\u{00AD}`): optional break that renders a visible hyphen when taken.
    SoftHyphen,
    /// Mandatory line break (`\n`, `\r\n`, `\u{2028}`, `\u{2029}`, etc.).
    Mandatory,
}

/// CSS `white-space` handling mode for line breaking.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum WhiteSpaceMode {
    /// Collapse/wrap normally at break opportunities.
    #[default]
    Normal,
    /// Preserve spaces and break only at mandatory newlines.
    Pre,
    /// Never wrap at soft opportunities; break only on mandatory newlines.
    NoWrap,
    /// Preserve spaces and wrap at both mandatory newlines and soft opportunities.
    PreWrap,
}

/// Return UAX #14 line break opportunities as `(byte_offset, BreakOpportunity)`.
///
/// Covers mandatory breaks (`\n`, `\r\n`, `\u{2028}`, `\u{2029}`), soft hyphens (`\u{00AD}`),
/// spaces, zero-width spaces, hard hyphens, CJK ideographs (with kinsoku line-start/line-end
/// prohibition sets), and dictionary-free Thai/Lao/Khmer/Myanmar word boundaries.
#[must_use]
pub fn find_line_breaks(text: &str) -> Vec<(usize, BreakOpportunity)> {
    let chars: Vec<(usize, char)> = text.char_indices().collect();
    let mut out = Vec::new();
    let mut i = 0usize;

    while i < chars.len() {
        let (byte_idx, ch) = chars[i];
        let next_ch = chars.get(i + 1).map(|&(_, c)| c);
        let prev_ch = i.checked_sub(1).and_then(|p| chars.get(p).map(|&(_, c)| c));
        let end_idx = byte_idx + ch.len_utf8();

        if ch == '\r' && next_ch == Some('\n') {
            out.push((end_idx + 1, BreakOpportunity::Mandatory));
            i += 2;
            continue;
        }
        if is_mandatory_break(ch) {
            out.push((end_idx, BreakOpportunity::Mandatory));
            i += 1;
            continue;
        }
        if ch == '\u{00AD}' {
            out.push((end_idx, BreakOpportunity::SoftHyphen));
            i += 1;
            continue;
        }
        if let Some(opp) = classify_soft_break(ch, prev_ch, next_ch) {
            out.push((end_idx, opp));
        }
        i += 1;
    }
    out
}

/// Wrap `text` into borrowed line slices using UAX #14 break opportunities and `white_space`.
#[must_use]
pub fn wrap_with_uax14(
    text: &str,
    max_width: f32,
    white_space: WhiteSpaceMode,
    measure: impl Fn(&str) -> f32,
) -> Vec<&str> {
    if text.is_empty() {
        return Vec::new();
    }
    let breaks = find_line_breaks(text);
    let allow_soft_wrap = matches!(
        white_space,
        WhiteSpaceMode::Normal | WhiteSpaceMode::PreWrap
    ) && max_width.is_finite()
        && max_width > 0.0;
    let trim_ends = white_space == WhiteSpaceMode::Normal;

    let mut lines = Vec::new();
    let mut line_start = 0usize;
    let mut last_soft: Option<usize> = None;

    for &(break_pos, opp) in &breaks {
        if opp == BreakOpportunity::Mandatory {
            let content_end = trim_trailing_newline(text, line_start, break_pos);
            let slice = maybe_trim(&text[line_start..content_end], trim_ends);
            lines.push(slice);
            line_start = break_pos;
            last_soft = None;
            continue;
        }
        if !allow_soft_wrap {
            continue;
        }
        let candidate = &text[line_start..break_pos];
        if measure(candidate) > max_width {
            if let Some(soft_pos) = last_soft {
                let slice = maybe_trim(&text[line_start..soft_pos], trim_ends);
                if !slice.is_empty() {
                    lines.push(slice);
                }
                line_start = soft_pos;
                last_soft = None;
                if measure(&text[line_start..break_pos]) <= max_width {
                    last_soft = Some(break_pos);
                }
            } else {
                let slice = maybe_trim(candidate, trim_ends);
                if !slice.is_empty() {
                    lines.push(slice);
                }
                line_start = break_pos;
                last_soft = None;
            }
        } else {
            last_soft = Some(break_pos);
        }
    }

    if line_start < text.len() {
        let tail = maybe_trim(&text[line_start..], trim_ends);
        if !tail.is_empty() {
            lines.push(tail);
        }
    }
    lines
}

fn classify_soft_break(
    ch: char,
    prev_ch: Option<char>,
    next_ch: Option<char>,
) -> Option<BreakOpportunity> {
    let next = next_ch?;
    if is_mandatory_break(next) {
        return None;
    }
    if ch == '\u{200B}' || ch == ' ' || ch == '\t' {
        return Some(BreakOpportunity::Allowed);
    }
    if ch == '-' && !matches!(next, '-' | ' ' | '\t') {
        return Some(BreakOpportunity::Allowed);
    }
    if is_cjk_breakable(ch) && !is_no_break_before(next) && !is_no_break_after(ch) {
        return Some(BreakOpportunity::Allowed);
    }
    if is_cjk_breakable(next) && !is_no_break_after(ch) && !is_no_break_before(next) {
        return Some(BreakOpportunity::Allowed);
    }
    if is_sea_syllable_break(ch, prev_ch, next) {
        return Some(BreakOpportunity::Allowed);
    }
    None
}

fn is_mandatory_break(ch: char) -> bool {
    matches!(
        ch,
        '\n' | '\r' | '\u{000B}' | '\u{000C}' | '\u{0085}' | '\u{2028}' | '\u{2029}'
    )
}

fn is_cjk_breakable(ch: char) -> bool {
    matches!(
        ch,
        '\u{3040}'..='\u{309F}'
            | '\u{30A0}'..='\u{30FF}'
            | '\u{3400}'..='\u{4DBF}'
            | '\u{4E00}'..='\u{9FFF}'
            | '\u{AC00}'..='\u{D7AF}'
            | '\u{F900}'..='\u{FAFF}'
    )
}

/// Characters prohibited at the start of a wrapped line (UAX #14 CL/CP/EX/IN).
fn is_no_break_before(ch: char) -> bool {
    matches!(
        ch,
        '、' | '。'
            | '，'
            | '．'
            | '！'
            | '？'
            | '）'
            | '】'
            | '』'
            | '」'
            | '》'
            | '〉'
            | '；'
            | '：'
            | '.'
            | ','
            | '!'
            | '?'
            | ';'
            | ':'
            | ')'
            | ']'
            | '}'
    )
}

/// Characters prohibited at the end of a wrapped line (UAX #14 OP).
fn is_no_break_after(ch: char) -> bool {
    matches!(
        ch,
        '（' | '【' | '『' | '「' | '《' | '〈' | '(' | '[' | '{'
    )
}

/// Dictionary-free Thai/Lao/Khmer/Myanmar syllable boundary heuristic.
fn is_sea_syllable_break(ch: char, _prev_ch: Option<char>, next: char) -> bool {
    // Allow breaks before a new base consonant when the previous char is a vowel/tone/final.
    if is_thai_char(ch) && is_thai_char(next) {
        let prev_ends_syllable = is_thai_trailing_vowel_or_mark(ch);
        let next_starts_syllable = is_thai_consonant(next) || is_thai_leading_vowel(next);
        return prev_ends_syllable && next_starts_syllable;
    }
    if is_sea_other(ch) && is_sea_other(next) {
        return ch.is_alphanumeric() && is_sea_consonant_other(next);
    }
    false
}

fn is_thai_char(ch: char) -> bool {
    matches!(ch, '\u{0E00}'..='\u{0E7F}')
}

fn is_thai_consonant(ch: char) -> bool {
    matches!(ch, '\u{0E01}'..='\u{0E2E}')
}

fn is_thai_leading_vowel(ch: char) -> bool {
    matches!(ch, '\u{0E40}'..='\u{0E44}')
}

fn is_thai_trailing_vowel_or_mark(ch: char) -> bool {
    matches!(
        ch,
        '\u{0E30}'..='\u{0E3A}' | '\u{0E45}'..='\u{0E4E}'
    )
}

fn is_sea_other(ch: char) -> bool {
    matches!(
        ch,
        '\u{0E80}'..='\u{0EFF}' | '\u{1000}'..='\u{109F}' | '\u{1780}'..='\u{17FF}'
    )
}

fn is_sea_consonant_other(ch: char) -> bool {
    matches!(
        ch,
        '\u{0E81}'..='\u{0EAE}' | '\u{1000}'..='\u{102A}' | '\u{1780}'..='\u{17A2}'
    )
}

fn trim_trailing_newline(text: &str, start: usize, end: usize) -> usize {
    let slice = &text[start..end];
    if let Some(stripped) = slice.strip_suffix("\r\n") {
        start + stripped.len()
    } else if let Some(stripped) = slice
        .strip_suffix('\n')
        .or_else(|| slice.strip_suffix('\r'))
        .or_else(|| slice.strip_suffix('\u{2028}'))
        .or_else(|| slice.strip_suffix('\u{2029}'))
        .or_else(|| slice.strip_suffix('\u{0085}'))
        .or_else(|| slice.strip_suffix('\u{000B}'))
        .or_else(|| slice.strip_suffix('\u{000C}'))
    {
        start + stripped.len()
    } else {
        end
    }
}

fn maybe_trim(s: &str, trim: bool) -> &str {
    if trim { s.trim_end() } else { s }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_cjk_soft_hyphen_and_mandatory_breaks() {
        let cjk = "日本語のテキスト。";
        let breaks = find_line_breaks(cjk);
        assert!(
            breaks
                .iter()
                .any(|&(_, opp)| opp == BreakOpportunity::Allowed)
        );
        // Must not break before Japanese full stop '。'.
        let period_pos = cjk.find('。').expect("period");
        assert!(!breaks.iter().any(|&(pos, _)| pos == period_pos));

        let shy = "super\u{00AD}cali";
        let shy_breaks = find_line_breaks(shy);
        assert!(
            shy_breaks
                .iter()
                .any(|&(_, opp)| opp == BreakOpportunity::SoftHyphen)
        );

        let lines = "a\nb\r\nc";
        let line_breaks: Vec<_> = find_line_breaks(lines)
            .into_iter()
            .filter(|&(_, opp)| opp == BreakOpportunity::Mandatory)
            .collect();
        assert_eq!(line_breaks.len(), 2);
    }

    #[test]
    fn finds_thai_syllable_break_opportunities() {
        // "สวัสดีครับ" -> contains Thai trailing vowel/mark before consonant.
        let thai = "ภาษาไทย";
        let breaks = find_line_breaks(thai);
        assert!(
            breaks
                .iter()
                .any(|&(_, opp)| opp == BreakOpportunity::Allowed)
        );
    }

    #[test]
    fn respects_white_space_modes() {
        let text = "one two three\nfour";
        let measure = |s: &str| s.chars().count() as f32 * 10.0;

        let nowrap = wrap_with_uax14(text, 50.0, WhiteSpaceMode::NoWrap, measure);
        assert_eq!(nowrap, vec!["one two three", "four"]);

        let pre = wrap_with_uax14("  a b  \nc", 30.0, WhiteSpaceMode::Pre, measure);
        assert_eq!(pre, vec!["  a b  ", "c"]);

        let wrapped = wrap_with_uax14("one two three", 75.0, WhiteSpaceMode::Normal, measure);
        assert_eq!(wrapped.len(), 2);
        assert_eq!(wrapped[0], "one");
    }
}
