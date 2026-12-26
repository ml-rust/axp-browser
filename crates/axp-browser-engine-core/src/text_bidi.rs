//! Pure-Rust Unicode Bidirectional Algorithm (UAX #9) engine.
//!
//! Implements BiDi character classification, explicit embedding/override/isolate
//! resolution (X1–X8, max depth 125), weak type rules (W1–W7), paired bracket
//! resolution (N0) and neutral rules (N1–N2), implicit levels (I1–I2), and
//! visual reordering (L2) with trailing whitespace reset (L1).

use crate::text_shaping::{ScriptKind, TextDirection, mirror_paired_bracket};

/// Maximum explicit BiDi embedding/isolate nesting depth defined by UAX #9.
const MAX_DEPTH: u8 = 125;

/// Maximum paired bracket stack depth defined by UAX #9 BD16.
const MAX_BRACKET_STACK: usize = 63;

/// UAX #9 bidirectional character classes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum BidiClass {
    L,
    R,
    Al,
    En,
    Es,
    Et,
    An,
    Cs,
    Nsm,
    Bn,
    B,
    S,
    Ws,
    On,
    Lre,
    Rle,
    Lro,
    Rlo,
    Pdf,
    Lri,
    Rli,
    Fsi,
    Pdi,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum OverrideStatus {
    Neutral,
    Ltr,
    Rtl,
}

#[derive(Debug, Clone, Copy)]
struct StatusEntry {
    level: u8,
    override_status: OverrideStatus,
    is_isolate: bool,
    scope_id: usize,
}

/// Raw contiguous directional + script run before shaping.
#[derive(Debug, Clone)]
pub(crate) struct RawRun {
    pub(crate) chars: Vec<char>,
    pub(crate) level: u8,
    pub(crate) script: ScriptKind,
}

pub(crate) use crate::text_bidi_classify::{classify_bidi, is_bidi_control, is_isolate_initiator};

fn next_odd(level: u8) -> Option<u8> {
    let next = if level.is_multiple_of(2) {
        level.checked_add(1)?
    } else {
        level.checked_add(2)?
    };
    (next <= MAX_DEPTH).then_some(next)
}

fn next_even(level: u8) -> Option<u8> {
    let next = if level.is_multiple_of(2) {
        level.checked_add(2)?
    } else {
        level.checked_add(1)?
    };
    (next <= MAX_DEPTH).then_some(next)
}

fn detect_fsi_dir(classes: &[BidiClass], start: usize) -> TextDirection {
    let mut depth = 0usize;
    for &cls in &classes[start..] {
        match cls {
            BidiClass::Lri | BidiClass::Rli | BidiClass::Fsi => depth = depth.saturating_add(1),
            BidiClass::Pdi => {
                if depth == 0 {
                    break;
                }
                depth -= 1;
            }
            BidiClass::R | BidiClass::Al if depth == 0 => return TextDirection::Rtl,
            BidiClass::L if depth == 0 => return TextDirection::Ltr,
            _ => {}
        }
    }
    TextDirection::Ltr
}

/// Detect the paragraph base direction (UAX #9 P2/P3) skipping isolate interiors.
pub(crate) fn detect_paragraph_direction(
    text: &str,
    classify_script: fn(char) -> ScriptKind,
) -> TextDirection {
    let classes: Vec<BidiClass> = text
        .chars()
        .map(|ch| classify_bidi(ch, classify_script(ch)))
        .collect();
    detect_fsi_dir(&classes, 0)
}

struct ExplicitState {
    stack: Vec<StatusEntry>,
    overflow_isolate: usize,
    overflow_embedding: usize,
    valid_isolate: usize,
    next_scope_id: usize,
}

impl ExplicitState {
    fn new(base_level: u8) -> Self {
        Self {
            stack: vec![StatusEntry {
                level: base_level,
                override_status: OverrideStatus::Neutral,
                is_isolate: false,
                scope_id: 0,
            }],
            overflow_isolate: 0,
            overflow_embedding: 0,
            valid_isolate: 0,
            next_scope_id: 1,
        }
    }

    fn current(&self, base_level: u8) -> StatusEntry {
        self.stack.last().copied().unwrap_or(StatusEntry {
            level: base_level,
            override_status: OverrideStatus::Neutral,
            is_isolate: false,
            scope_id: 0,
        })
    }

    fn push_embedding(&mut self, base_level: u8, rtl: bool, override_status: OverrideStatus) {
        let cur = self.current(base_level);
        let next = if rtl {
            next_odd(cur.level)
        } else {
            next_even(cur.level)
        };
        if let Some(level) = next
            && self.overflow_isolate == 0
            && self.overflow_embedding == 0
        {
            self.stack.push(StatusEntry {
                level,
                override_status,
                is_isolate: false,
                scope_id: cur.scope_id,
            });
        } else if self.overflow_isolate == 0 {
            self.overflow_embedding = self.overflow_embedding.saturating_add(1);
        }
    }

    fn push_isolate(&mut self, base_level: u8, rtl: bool) {
        let cur = self.current(base_level);
        let next = if rtl {
            next_odd(cur.level)
        } else {
            next_even(cur.level)
        };
        if let Some(level) = next
            && self.overflow_isolate == 0
            && self.overflow_embedding == 0
        {
            self.valid_isolate = self.valid_isolate.saturating_add(1);
            let scope_id = self.next_scope_id;
            self.next_scope_id = self.next_scope_id.saturating_add(1);
            self.stack.push(StatusEntry {
                level,
                override_status: OverrideStatus::Neutral,
                is_isolate: true,
                scope_id,
            });
        } else {
            self.overflow_isolate = self.overflow_isolate.saturating_add(1);
        }
    }

    fn pop_pdi(&mut self) {
        if self.overflow_isolate > 0 {
            self.overflow_isolate -= 1;
            return;
        }
        if self.valid_isolate == 0 {
            return;
        }
        self.overflow_embedding = 0;
        while let Some(top) = self.stack.pop() {
            if top.is_isolate {
                self.valid_isolate -= 1;
                break;
            }
        }
    }

    fn pop_pdf(&mut self) {
        if self.overflow_isolate > 0 {
            return;
        }
        if self.overflow_embedding > 0 {
            self.overflow_embedding -= 1;
            return;
        }
        if self.stack.len() >= 2 && self.stack.last().is_some_and(|e| !e.is_isolate) {
            self.stack.pop();
        }
    }
}

/// Resolve UAX #9 embedding levels for all characters in a paragraph.
pub(crate) fn resolve_levels(
    chars: &[char],
    orig_classes: &[BidiClass],
    base_level: u8,
) -> Vec<u8> {
    let n = orig_classes.len();
    if n == 0 {
        return Vec::new();
    }
    let mut levels = vec![base_level; n];
    let mut classes = orig_classes.to_vec();
    let mut scopes = vec![0usize; n];
    let mut state = ExplicitState::new(base_level);

    for (i, &cls) in orig_classes.iter().enumerate() {
        let cur = state.current(base_level);
        match cls {
            BidiClass::Rle | BidiClass::Lre | BidiClass::Rlo | BidiClass::Lro => {
                levels[i] = cur.level;
                scopes[i] = cur.scope_id;
                let rtl = matches!(cls, BidiClass::Rle | BidiClass::Rlo);
                let ov = match cls {
                    BidiClass::Lro => OverrideStatus::Ltr,
                    BidiClass::Rlo => OverrideStatus::Rtl,
                    _ => OverrideStatus::Neutral,
                };
                state.push_embedding(base_level, rtl, ov);
            }
            BidiClass::Rli | BidiClass::Lri | BidiClass::Fsi => {
                levels[i] = cur.level;
                scopes[i] = cur.scope_id;
                let rtl = match cls {
                    BidiClass::Rli => true,
                    BidiClass::Lri => false,
                    _ => detect_fsi_dir(orig_classes, i + 1) == TextDirection::Rtl,
                };
                state.push_isolate(base_level, rtl);
            }
            BidiClass::Pdi => {
                state.pop_pdi();
                let parent = state.current(base_level);
                levels[i] = parent.level;
                scopes[i] = parent.scope_id;
            }
            BidiClass::Pdf => {
                levels[i] = cur.level;
                scopes[i] = cur.scope_id;
                state.pop_pdf();
            }
            BidiClass::B => {
                levels[i] = base_level;
                scopes[i] = 0;
            }
            _ => {
                levels[i] = cur.level;
                scopes[i] = cur.scope_id;
                match cur.override_status {
                    OverrideStatus::Ltr => classes[i] = BidiClass::L,
                    OverrideStatus::Rtl => classes[i] = BidiClass::R,
                    OverrideStatus::Neutral => {}
                }
            }
        }
    }

    resolve_isolate_sequences(chars, &mut classes, &mut levels, &scopes, base_level);
    apply_implicit_levels(&classes, &mut levels);
    apply_l1_whitespace_reset(orig_classes, &mut levels, base_level);
    levels
}

fn dir_from_level(level: u8) -> BidiClass {
    if level.is_multiple_of(2) {
        BidiClass::L
    } else {
        BidiClass::R
    }
}

fn resolve_isolate_sequences(
    chars: &[char],
    classes: &mut [BidiClass],
    levels: &mut [u8],
    scopes: &[usize],
    base_level: u8,
) {
    let n = classes.len();
    let max_scope = scopes.iter().copied().max().unwrap_or(0);
    for scope_id in 0..=max_scope {
        let indices: Vec<usize> = (0..n)
            .filter(|&i| scopes[i] == scope_id && !is_bidi_control(classes[i]))
            .collect();
        if indices.is_empty() {
            continue;
        }
        let first_idx = indices[0];
        let last_idx = indices[indices.len() - 1];
        let prev_level = if first_idx > 0 {
            levels[first_idx - 1]
        } else {
            base_level
        };
        let next_level = if last_idx + 1 < n {
            levels[last_idx + 1]
        } else {
            base_level
        };
        let seq_level = levels[first_idx];
        let sos = dir_from_level(prev_level.max(seq_level));
        let eos = dir_from_level(next_level.max(seq_level));

        resolve_weak_types(&indices, classes, sos);
        resolve_paired_brackets(&indices, chars, classes, dir_from_level(seq_level), sos);
        resolve_neutrals(&indices, classes, dir_from_level(seq_level), sos, eos);
    }
}

/// Apply UAX #9 weak type rules W1–W7 on an isolating run sequence.
fn resolve_weak_types(indices: &[usize], classes: &mut [BidiClass], sos: BidiClass) {
    resolve_w1_w2_w3(indices, classes, sos);
    resolve_w4_w5_w6(indices, classes);
    // W7: EN after L becomes L.
    let mut last_strong_lr = sos;
    for &idx in indices {
        match classes[idx] {
            BidiClass::L | BidiClass::R => last_strong_lr = classes[idx],
            BidiClass::En if last_strong_lr == BidiClass::L => classes[idx] = BidiClass::L,
            _ => {}
        }
    }
}

fn resolve_w1_w2_w3(indices: &[usize], classes: &mut [BidiClass], sos: BidiClass) {
    // W1: NSM takes previous non-BN type (or sos).
    let mut prev = sos;
    for &idx in indices {
        let c = classes[idx];
        if c == BidiClass::Bn {
            continue;
        }
        if c == BidiClass::Nsm {
            classes[idx] = if is_isolate_initiator(prev) || prev == BidiClass::Pdi {
                BidiClass::On
            } else {
                prev
            };
        } else {
            prev = c;
        }
    }

    // W2: EN after AL becomes AN.
    let mut last_strong = sos;
    for &idx in indices {
        let c = classes[idx];
        match c {
            BidiClass::L | BidiClass::R | BidiClass::Al => last_strong = c,
            BidiClass::En if last_strong == BidiClass::Al => classes[idx] = BidiClass::An,
            _ => {}
        }
    }

    // W3: AL becomes R.
    for &idx in indices {
        if classes[idx] == BidiClass::Al {
            classes[idx] = BidiClass::R;
        }
    }
}

fn resolve_w4_w5_w6(indices: &[usize], classes: &mut [BidiClass]) {
    // W4: single ES between EN/EN -> EN; single CS between EN/EN or AN/AN -> same.
    for pos in 1..indices.len().saturating_sub(1) {
        let idx = indices[pos];
        let prev_c = classes[indices[pos - 1]];
        let next_c = classes[indices[pos + 1]];
        match classes[idx] {
            BidiClass::Es | BidiClass::Cs if prev_c == BidiClass::En && next_c == BidiClass::En => {
                classes[idx] = BidiClass::En;
            }
            BidiClass::Cs if prev_c == BidiClass::An && next_c == BidiClass::An => {
                classes[idx] = BidiClass::An;
            }
            _ => {}
        }
    }

    // W5: ET sequences adjacent to EN become EN.
    let len = indices.len();
    let mut pos = 0;
    while pos < len {
        if classes[indices[pos]] != BidiClass::Et {
            pos += 1;
            continue;
        }
        let start = pos;
        while pos < len && classes[indices[pos]] == BidiClass::Et {
            pos += 1;
        }
        let adj_left = start > 0 && classes[indices[start - 1]] == BidiClass::En;
        let adj_right = pos < len && classes[indices[pos]] == BidiClass::En;
        if adj_left || adj_right {
            for &idx in &indices[start..pos] {
                classes[idx] = BidiClass::En;
            }
        }
    }

    // W6: remaining ES, ET, CS become ON.
    for &idx in indices {
        if matches!(classes[idx], BidiClass::Es | BidiClass::Et | BidiClass::Cs) {
            classes[idx] = BidiClass::On;
        }
    }
}

fn is_opening_bracket(ch: char) -> bool {
    matches!(
        ch,
        '(' | '[' | '{' | '<' | '«' | '‹' | '（' | '［' | '｛' | '《' | '〈' | '「' | '『' | '【'
    )
}

fn is_closing_bracket(ch: char) -> bool {
    matches!(
        ch,
        ')' | ']' | '}' | '>' | '»' | '›' | '）' | '］' | '｝' | '》' | '〉' | '」' | '』' | '】'
    )
}

fn strong_for_neutral(cls: BidiClass) -> Option<BidiClass> {
    match cls {
        BidiClass::L => Some(BidiClass::L),
        BidiClass::R | BidiClass::En | BidiClass::An => Some(BidiClass::R),
        _ => None,
    }
}

/// Apply UAX #9 N0 paired bracket resolution.
fn resolve_paired_brackets(
    indices: &[usize],
    chars: &[char],
    classes: &mut [BidiClass],
    embed_dir: BidiClass,
    sos: BidiClass,
) {
    let mut stack: Vec<(usize, char)> = Vec::new();
    let mut pairs: Vec<(usize, usize)> = Vec::new();

    for (pos, &idx) in indices.iter().enumerate() {
        if classes[idx] != BidiClass::On {
            continue;
        }
        let ch = chars[idx];
        if is_opening_bracket(ch) {
            if stack.len() >= MAX_BRACKET_STACK {
                break;
            }
            stack.push((pos, mirror_paired_bracket(ch)));
        } else if is_closing_bracket(ch)
            && let Some(match_idx) = stack.iter().rposition(|&(_, expected)| expected == ch)
        {
            let (open_pos, _) = stack[match_idx];
            pairs.push((open_pos, pos));
            stack.truncate(match_idx);
        }
    }

    pairs.sort_unstable_by_key(|&(open_pos, _)| open_pos);
    let opp_dir = if embed_dir == BidiClass::L {
        BidiClass::R
    } else {
        BidiClass::L
    };

    for (open_pos, close_pos) in pairs {
        let mut has_embed = false;
        let mut has_opp = false;
        for &idx in &indices[open_pos + 1..close_pos] {
            match strong_for_neutral(classes[idx]) {
                Some(d) if d == embed_dir => {
                    has_embed = true;
                    break;
                }
                Some(_) => has_opp = true,
                None => {}
            }
        }
        let resolved = if has_embed {
            Some(embed_dir)
        } else if has_opp {
            let mut context = sos;
            for &idx in indices[..open_pos].iter().rev() {
                if let Some(d) = strong_for_neutral(classes[idx]) {
                    context = d;
                    break;
                }
            }
            if context == opp_dir {
                Some(opp_dir)
            } else {
                Some(embed_dir)
            }
        } else {
            None
        };
        if let Some(dir) = resolved {
            classes[indices[open_pos]] = dir;
            classes[indices[close_pos]] = dir;
        }
    }
}

fn is_neutral(cls: BidiClass) -> bool {
    matches!(
        cls,
        BidiClass::B | BidiClass::S | BidiClass::Ws | BidiClass::On | BidiClass::Bn
    )
}

/// Apply UAX #9 N1 and N2 neutral resolution rules.
fn resolve_neutrals(
    indices: &[usize],
    classes: &mut [BidiClass],
    embed_dir: BidiClass,
    sos: BidiClass,
    eos: BidiClass,
) {
    let len = indices.len();
    let mut pos = 0;
    while pos < len {
        if !is_neutral(classes[indices[pos]]) {
            pos += 1;
            continue;
        }
        let start = pos;
        while pos < len && is_neutral(classes[indices[pos]]) {
            pos += 1;
        }
        let prev = if start > 0 {
            strong_for_neutral(classes[indices[start - 1]]).unwrap_or(sos)
        } else {
            sos
        };
        let next = if pos < len {
            strong_for_neutral(classes[indices[pos]]).unwrap_or(eos)
        } else {
            eos
        };
        let resolved = if prev == next { prev } else { embed_dir };
        for &idx in &indices[start..pos] {
            classes[idx] = resolved;
        }
    }
}

/// Apply UAX #9 implicit level rules I1 and I2.
fn apply_implicit_levels(classes: &[BidiClass], levels: &mut [u8]) {
    for (level, &cls) in levels.iter_mut().zip(classes.iter()) {
        if is_bidi_control(cls) {
            continue;
        }
        if level.is_multiple_of(2) {
            match cls {
                BidiClass::R | BidiClass::Al => *level = level.saturating_add(1),
                BidiClass::An | BidiClass::En => *level = level.saturating_add(2),
                _ => {}
            }
        } else if matches!(cls, BidiClass::L | BidiClass::En | BidiClass::An) {
            *level = level.saturating_add(1);
        }
    }
}

/// Apply UAX #9 L1: reset trailing whitespace and separators to paragraph base level.
fn reset_ws_before(orig_classes: &[BidiClass], levels: &mut [u8], end: usize, base_level: u8) {
    let mut back = end;
    while back > 0 {
        back -= 1;
        if orig_classes[back] == BidiClass::Ws || is_bidi_control(orig_classes[back]) {
            levels[back] = base_level;
        } else {
            break;
        }
    }
}

fn apply_l1_whitespace_reset(orig_classes: &[BidiClass], levels: &mut [u8], base_level: u8) {
    for (idx, &cls) in orig_classes.iter().enumerate() {
        if matches!(cls, BidiClass::B | BidiClass::S) {
            levels[idx] = base_level;
            reset_ws_before(orig_classes, levels, idx, base_level);
        }
    }
    reset_ws_before(orig_classes, levels, orig_classes.len(), base_level);
}

/// Group resolved characters into contiguous directional and script runs.
pub(crate) fn group_runs(
    chars: &[char],
    scripts: &[ScriptKind],
    levels: &[u8],
    classes: &[BidiClass],
) -> Vec<RawRun> {
    let mut runs: Vec<RawRun> = Vec::new();
    for (((&ch, &script), &level), &cls) in chars
        .iter()
        .zip(scripts.iter())
        .zip(levels.iter())
        .zip(classes.iter())
    {
        if is_bidi_control(cls) {
            continue;
        }
        let is_joiner = matches!(ch, '\u{200C}' | '\u{200D}' | '\u{FE0E}' | '\u{FE0F}');
        let effective_script = if script == ScriptKind::Common {
            if let Some(last) = runs.last() {
                if last.level == level || is_joiner {
                    last.script
                } else {
                    ScriptKind::Common
                }
            } else {
                ScriptKind::Common
            }
        } else {
            script
        };

        let merge = runs.last().is_some_and(|last| {
            last.level == level
                && (last.script == effective_script
                    || (last.script == ScriptKind::Common
                        && effective_script != ScriptKind::Common)
                    || is_joiner)
        });

        if merge && let Some(last) = runs.last_mut() {
            if last.script == ScriptKind::Common && effective_script != ScriptKind::Common {
                last.script = effective_script;
            }
            last.chars.push(ch);
            continue;
        }

        runs.push(RawRun {
            chars: vec![ch],
            level,
            script: effective_script,
        });
    }
    runs
}

/// Apply UAX #9 L2 visual reordering across contiguous level slices.
pub(crate) fn reorder_visual(runs: &mut [RawRun]) {
    let max_level = runs.iter().map(|r| r.level).max().unwrap_or(0);
    let min_odd = runs
        .iter()
        .map(|r| r.level)
        .filter(|&l| l % 2 == 1)
        .min()
        .unwrap_or(max_level.saturating_add(1));

    let mut level = max_level;
    while level >= min_odd {
        let mut i = 0;
        while i < runs.len() {
            if runs[i].level < level {
                i += 1;
                continue;
            }
            let start = i;
            while i < runs.len() && runs[i].level >= level {
                i += 1;
            }
            runs[start..i].reverse();
        }
        if level == 0 {
            break;
        }
        level -= 1;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::text_shaping::shape_paragraph;

    fn script_of(ch: char) -> ScriptKind {
        match ch {
            '\u{0600}'..='\u{06FF}' | '\u{FE70}'..='\u{FEFF}' => ScriptKind::Arabic,
            '\u{0590}'..='\u{05FF}' => ScriptKind::Hebrew,
            '\u{0900}'..='\u{097F}' => ScriptKind::Devanagari,
            c if c.is_ascii_alphabetic() => ScriptKind::Latin,
            _ => ScriptKind::Common,
        }
    }

    #[test]
    fn mixed_arabic_english_digits_and_brackets_bidi_order() {
        let text = "مرحبا (Hello 123) عالم";
        let runs = shape_paragraph(text, TextDirection::Rtl, 16.0);
        // Digits inside RTL paragraph must resolve to LTR level so they stay "123".
        let num_or_en = runs.iter().find(|r| r.text.contains("123"));
        assert!(num_or_en.is_some(), "expected run containing 123: {runs:?}");
        if let Some(r) = num_or_en {
            assert_eq!(r.direction, TextDirection::Ltr);
        }
        let latin = runs.iter().find(|r| r.text.contains("Hello"));
        assert!(latin.is_some(), "expected run containing Hello: {runs:?}");
        if let Some(r) = latin {
            assert_eq!(r.direction, TextDirection::Ltr);
        }
        // First visual run in an RTL paragraph is the rightmost logical Arabic word "عالم".
        assert_eq!(runs[0].direction, TextDirection::Rtl);
        // Last visual run in an RTL paragraph is the leftmost logical Arabic word "مرحبا".
        assert_eq!(runs[runs.len() - 1].direction, TextDirection::Rtl);
    }

    #[test]
    fn arabic_digits_stay_ltr_inside_rtl_paragraph() {
        let text = "السعر 12,345.67 ريال";
        let chars: Vec<char> = text.chars().collect();
        let classes: Vec<BidiClass> = chars
            .iter()
            .map(|&c| classify_bidi(c, script_of(c)))
            .collect();
        let levels = resolve_levels(&chars, &classes, 1);
        for (idx, &ch) in chars.iter().enumerate() {
            if ch.is_ascii_digit() || matches!(ch, ',' | '.') {
                assert_eq!(
                    levels[idx] % 2,
                    0,
                    "expected LTR level for '{ch}' at {idx}, got {}",
                    levels[idx]
                );
            }
        }
    }

    #[test]
    fn explicit_lro_rlo_overrides_apply_and_strip_controls() {
        let text = "\u{202E}ABC\u{202C}";
        let runs = shape_paragraph(text, TextDirection::Ltr, 16.0);
        assert_eq!(runs.len(), 1);
        assert_eq!(runs[0].direction, TextDirection::Rtl);
        assert_eq!(runs[0].text, "ABC");
    }

    #[test]
    fn n0_paired_brackets_follow_embedding_direction() {
        // RTL paragraph wrapping pure Latin in parentheses: parens adopt RTL (mirrored).
        let text = "مرحبا (OK) عالم";
        let runs = shape_paragraph(text, TextDirection::Rtl, 16.0);
        let ok = runs.iter().find(|r| r.text.contains("OK")).expect("OK run");
        assert_eq!(ok.direction, TextDirection::Ltr);
        let joined: String = runs.iter().map(|r| r.text.as_str()).collect();
        assert!(joined.contains('(') && joined.contains(')'));
    }

    #[test]
    fn explicit_nesting_beyond_125_does_not_panic() {
        let mut s = String::new();
        for _ in 0..140 {
            s.push('\u{2066}');
        }
        s.push_str("deep");
        for _ in 0..140 {
            s.push('\u{2069}');
        }
        let runs = shape_paragraph(&s, TextDirection::Rtl, 16.0);
        assert!(runs.iter().any(|r| r.text.contains("deep")));
    }
}
