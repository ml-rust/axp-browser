//! Unicode BiDi (UAX #9) reordering and complex-script shaping.
//!
//! Provides script itemization for Latin, Arabic/Jawi, Hebrew, CJK, Devanagari,
//! and Emoji, contextual Arabic/Jawi Presentation Forms-B joining, simplified
//! UAX #9 visual run reordering, and full-width advance metrics for layout.

/// Resolved horizontal writing direction for a paragraph or shaped run.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TextDirection {
    /// Left-to-right text direction.
    Ltr,
    /// Right-to-left text direction.
    Rtl,
}

/// Primary Unicode script assigned to an itemized text run.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ScriptKind {
    /// Latin letters and extended Latin blocks.
    Latin,
    /// Arabic and Jawi scripts including Presentation Forms.
    Arabic,
    /// Hebrew script including Presentation Forms.
    Hebrew,
    /// Han ideographs, Hiragana, Katakana, Hangul, and fullwidth forms.
    Cjk,
    /// Devanagari script.
    Devanagari,
    /// Emoji and symbol pictographs.
    Emoji,
    /// Neutral characters such as ASCII digits, spaces, and punctuation.
    Common,
}

/// Contiguous visual text run after BiDi reordering and contextual shaping.
#[derive(Debug, Clone, PartialEq)]
pub struct ShapedRun {
    /// Shaped UTF-8 text (with Arabic/Jawi Presentation Forms-B applied).
    pub text: String,
    /// Visual direction of this run.
    pub direction: TextDirection,
    /// Primary Unicode script of this run.
    pub script: ScriptKind,
    /// Estimated horizontal advance width in pixels at the requested font size.
    pub advance_px: f32,
}

/// Arabic/Jawi contextual joining entry: `(base, isolated, final, initial, medial)`.
///
/// Right-joining letters use `'\0'` for `initial` and `medial`.
const ARABIC_FORMS: &[(char, char, char, char, char)] = &[
    ('\u{0621}', '\u{FE80}', '\u{FE80}', '\0', '\0'), // hamza
    ('\u{0622}', '\u{FE81}', '\u{FE82}', '\0', '\0'), // alef madda
    ('\u{0623}', '\u{FE83}', '\u{FE84}', '\0', '\0'), // alef hamza above
    ('\u{0624}', '\u{FE85}', '\u{FE86}', '\0', '\0'), // waw hamza
    ('\u{0625}', '\u{FE87}', '\u{FE88}', '\0', '\0'), // alef hamza below
    ('\u{0626}', '\u{FE89}', '\u{FE8A}', '\u{FE8B}', '\u{FE8C}'), // yeh hamza
    ('\u{0627}', '\u{FE8D}', '\u{FE8E}', '\0', '\0'), // alef
    ('\u{0628}', '\u{FE8F}', '\u{FE90}', '\u{FE91}', '\u{FE92}'), // beh
    ('\u{0629}', '\u{FE93}', '\u{FE94}', '\0', '\0'), // teh marbuta
    ('\u{062A}', '\u{FE95}', '\u{FE96}', '\u{FE97}', '\u{FE98}'), // teh
    ('\u{062B}', '\u{FE99}', '\u{FE9A}', '\u{FE9B}', '\u{FE9C}'), // theh
    ('\u{062C}', '\u{FE9D}', '\u{FE9E}', '\u{FE9F}', '\u{FEA0}'), // jeem
    ('\u{062D}', '\u{FEA1}', '\u{FEA2}', '\u{FEA3}', '\u{FEA4}'), // hah
    ('\u{062E}', '\u{FEA5}', '\u{FEA6}', '\u{FEA7}', '\u{FEA8}'), // khah
    ('\u{062F}', '\u{FEA9}', '\u{FEAA}', '\0', '\0'), // dal
    ('\u{0630}', '\u{FEAB}', '\u{FEAC}', '\0', '\0'), // thal
    ('\u{0631}', '\u{FEAD}', '\u{FEAE}', '\0', '\0'), // reh
    ('\u{0632}', '\u{FEAF}', '\u{FEB0}', '\0', '\0'), // zain
    ('\u{0633}', '\u{FEB1}', '\u{FEB2}', '\u{FEB3}', '\u{FEB4}'), // seen
    ('\u{0634}', '\u{FEB5}', '\u{FEB6}', '\u{FEB7}', '\u{FEB8}'), // sheen
    ('\u{0635}', '\u{FEB9}', '\u{FEBA}', '\u{FEBB}', '\u{FEBC}'), // sad
    ('\u{0636}', '\u{FEBD}', '\u{FEBE}', '\u{FEBF}', '\u{FEC0}'), // dad
    ('\u{0637}', '\u{FEC1}', '\u{FEC2}', '\u{FEC3}', '\u{FEC4}'), // tah
    ('\u{0638}', '\u{FEC5}', '\u{FEC6}', '\u{FEC7}', '\u{FEC8}'), // zah
    ('\u{0639}', '\u{FEC9}', '\u{FECA}', '\u{FECB}', '\u{FECC}'), // ain
    ('\u{063A}', '\u{FECD}', '\u{FECE}', '\u{FECF}', '\u{FED0}'), // ghain
    ('\u{0641}', '\u{FED1}', '\u{FED2}', '\u{FED3}', '\u{FED4}'), // feh
    ('\u{0642}', '\u{FED5}', '\u{FED6}', '\u{FED7}', '\u{FED8}'), // qaf
    ('\u{0643}', '\u{FED9}', '\u{FEDA}', '\u{FEDB}', '\u{FEDC}'), // kaf
    ('\u{0644}', '\u{FEDD}', '\u{FEDE}', '\u{FEDF}', '\u{FEE0}'), // lam
    ('\u{0645}', '\u{FEE1}', '\u{FEE2}', '\u{FEE3}', '\u{FEE4}'), // meem
    ('\u{0646}', '\u{FEE5}', '\u{FEE6}', '\u{FEE7}', '\u{FEE8}'), // noon
    ('\u{0647}', '\u{FEE9}', '\u{FEEA}', '\u{FEEB}', '\u{FEEC}'), // heh
    ('\u{0648}', '\u{FEED}', '\u{FEEE}', '\0', '\0'), // waw
    ('\u{0649}', '\u{FEEF}', '\u{FEF0}', '\0', '\0'), // alef maksura
    ('\u{064A}', '\u{FEF1}', '\u{FEF2}', '\u{FEF3}', '\u{FEF4}'), // yeh
    // Common Jawi / Persian extensions
    ('\u{067E}', '\u{FB56}', '\u{FB57}', '\u{FB58}', '\u{FB59}'), // peh
    ('\u{0686}', '\u{FB7A}', '\u{FB7B}', '\u{FB7C}', '\u{FB7D}'), // tcheh (ca)
    ('\u{0698}', '\u{FB8A}', '\u{FB8B}', '\0', '\0'),             // jeh
    ('\u{06A4}', '\u{FB6A}', '\u{FB6B}', '\u{FB6C}', '\u{FB6D}'), // veh (va/pa)
    ('\u{06A9}', '\u{FB8E}', '\u{FB8F}', '\u{FB90}', '\u{FB91}'), // keheh
    ('\u{06AF}', '\u{FB92}', '\u{FB93}', '\u{FB94}', '\u{FB95}'), // gaf
    ('\u{06CC}', '\u{FBFC}', '\u{FBFD}', '\u{FBFE}', '\u{FBFF}'), // farsi yeh
    // Additional Jawi letters (no assigned Presentation Forms-B codepoints;
    // base codepoints keep joining rules accurate while remaining font-mappable).
    ('\u{06A0}', '\u{06A0}', '\u{06A0}', '\u{06A0}', '\u{06A0}'), // nga (dual-joining)
    ('\u{06BD}', '\u{06BD}', '\u{06BD}', '\u{06BD}', '\u{06BD}'), // nya (dual-joining)
    ('\u{06CF}', '\u{06CF}', '\u{06CF}', '\0', '\0'),             // va (right-joining)
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BidiClass {
    StrongL,
    StrongR,
    Numeric,
    Neutral,
    Lri,
    Rli,
    Fsi,
    Pdi,
}

#[derive(Debug, Clone, Copy)]
struct IsolateEntry {
    scope_id: usize,
    level: u8,
}

#[derive(Debug, Clone)]
struct RawRun {
    chars: Vec<char>,
    level: u8,
    script: ScriptKind,
}

/// Return `true` when `text` contains any complex, RTL, CJK, Devanagari, or Emoji script.
#[must_use]
pub fn needs_shaping(text: &str) -> bool {
    text.chars().any(|ch| {
        matches!(
            classify_char(ch),
            ScriptKind::Arabic
                | ScriptKind::Hebrew
                | ScriptKind::Cjk
                | ScriptKind::Devanagari
                | ScriptKind::Emoji
        )
    })
}

/// Detect the paragraph base direction from the first strong BiDi character.
#[must_use]
pub fn detect_base_direction(text: &str) -> TextDirection {
    for ch in text.chars() {
        match classify_bidi(ch, classify_char(ch)) {
            BidiClass::StrongR => return TextDirection::Rtl,
            BidiClass::StrongL => return TextDirection::Ltr,
            BidiClass::Numeric
            | BidiClass::Neutral
            | BidiClass::Lri
            | BidiClass::Rli
            | BidiClass::Fsi
            | BidiClass::Pdi => {}
        }
    }
    TextDirection::Ltr
}

/// Mirror a paired Unicode bracket character inside an RTL run (UAX #9 L4).
#[must_use]
pub fn mirror_paired_bracket(ch: char) -> char {
    match ch {
        '(' => ')',
        ')' => '(',
        '[' => ']',
        ']' => '[',
        '{' => '}',
        '}' => '{',
        '<' => '>',
        '>' => '<',
        '«' => '»',
        '»' => '«',
        '‹' => '›',
        '›' => '‹',
        '（' => '）',
        '）' => '（',
        '［' => '］',
        '］' => '［',
        '｛' => '｝',
        '｝' => '｛',
        '《' => '》',
        '》' => '《',
        '〈' => '〉',
        '〉' => '〈',
        '「' => '」',
        '」' => '「',
        '『' => '』',
        '』' => '『',
        '【' => '】',
        '】' => '【',
        _ => ch,
    }
}

/// Itemize, shape, and visually reorder a paragraph according to UAX #9 rules.
#[must_use]
pub fn shape_paragraph(text: &str, base_dir: TextDirection, font_size: f32) -> Vec<ShapedRun> {
    if text.is_empty() {
        return Vec::new();
    }
    let size = if font_size.is_finite() && font_size > 0.0 {
        font_size
    } else {
        0.0
    };
    let chars: Vec<char> = text.chars().collect();
    let scripts: Vec<ScriptKind> = chars.iter().copied().map(classify_char).collect();
    let classes: Vec<BidiClass> = chars
        .iter()
        .zip(scripts.iter())
        .map(|(&ch, &sc)| classify_bidi(ch, sc))
        .collect();
    let base_level = match base_dir {
        TextDirection::Ltr => 0u8,
        TextDirection::Rtl => 1u8,
    };
    let levels = resolve_levels(&chars, &classes, base_level);
    let mut runs = group_runs(&chars, &scripts, &levels, &classes);
    reorder_visual(&mut runs);

    runs.into_iter()
        .map(|run| {
            let direction = if run.level % 2 == 1 {
                TextDirection::Rtl
            } else {
                TextDirection::Ltr
            };
            let run_chars: Vec<char> = if direction == TextDirection::Rtl {
                run.chars
                    .iter()
                    .map(|&c| mirror_paired_bracket(c))
                    .collect()
            } else {
                run.chars
            };
            let shaped_text = if run.script == ScriptKind::Arabic {
                shape_arabic_chars(&run_chars)
            } else {
                run_chars.into_iter().collect()
            };
            let advance_px = estimate_run_advance(&shaped_text, run.script, size);
            ShapedRun {
                text: shaped_text,
                direction,
                script: run.script,
                advance_px,
            }
        })
        .collect()
}

fn classify_char(ch: char) -> ScriptKind {
    match ch {
        '\u{0600}'..='\u{06FF}'
        | '\u{0750}'..='\u{077F}'
        | '\u{08A0}'..='\u{08FF}'
        | '\u{FB50}'..='\u{FDFF}'
        | '\u{FE70}'..='\u{FEFF}' => ScriptKind::Arabic,
        '\u{0590}'..='\u{05FF}' | '\u{FB1D}'..='\u{FB4F}' => ScriptKind::Hebrew,
        '\u{0900}'..='\u{097F}' => ScriptKind::Devanagari,
        '\u{3000}'..='\u{303F}'
        | '\u{3040}'..='\u{309F}'
        | '\u{30A0}'..='\u{30FF}'
        | '\u{3400}'..='\u{4DBF}'
        | '\u{4E00}'..='\u{9FFF}'
        | '\u{AC00}'..='\u{D7AF}'
        | '\u{F900}'..='\u{FAFF}'
        | '\u{FF00}'..='\u{FFEF}' => ScriptKind::Cjk,
        '\u{1F300}'..='\u{1FAFF}' | '\u{2600}'..='\u{27BF}' => ScriptKind::Emoji,
        c if c.is_ascii_alphabetic()
            || matches!(c, '\u{00C0}'..='\u{024F}' | '\u{1E00}'..='\u{1EFF}') =>
        {
            ScriptKind::Latin
        }
        _ => ScriptKind::Common,
    }
}

fn classify_bidi(ch: char, script: ScriptKind) -> BidiClass {
    match ch {
        '\u{2066}' => return BidiClass::Lri,
        '\u{2067}' => return BidiClass::Rli,
        '\u{2068}' => return BidiClass::Fsi,
        '\u{2069}' => return BidiClass::Pdi,
        _ => {}
    }
    match script {
        ScriptKind::Arabic | ScriptKind::Hebrew => BidiClass::StrongR,
        ScriptKind::Latin | ScriptKind::Cjk | ScriptKind::Devanagari | ScriptKind::Emoji => {
            BidiClass::StrongL
        }
        ScriptKind::Common => {
            if ch.is_ascii_digit() {
                BidiClass::Numeric
            } else {
                BidiClass::Neutral
            }
        }
    }
}

fn is_isolate_control(cls: BidiClass) -> bool {
    matches!(
        cls,
        BidiClass::Lri | BidiClass::Rli | BidiClass::Fsi | BidiClass::Pdi
    )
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
            BidiClass::StrongR if depth == 0 => return TextDirection::Rtl,
            BidiClass::StrongL if depth == 0 => return TextDirection::Ltr,
            _ => {}
        }
    }
    TextDirection::Ltr
}

fn next_isolate_level(current_level: u8, dir: TextDirection) -> u8 {
    let candidate = match dir {
        TextDirection::Ltr => {
            if current_level.is_multiple_of(2) {
                current_level.saturating_add(2)
            } else {
                current_level.saturating_add(1)
            }
        }
        TextDirection::Rtl => {
            if !current_level.is_multiple_of(2) {
                current_level.saturating_add(2)
            } else {
                current_level.saturating_add(1)
            }
        }
    };
    candidate.min(125)
}

fn resolve_levels(_chars: &[char], classes: &[BidiClass], base_level: u8) -> Vec<u8> {
    let n = classes.len();
    let mut levels = vec![base_level; n];
    let mut scope_ids = vec![0usize; n];
    let mut scope_levels = vec![base_level; n];
    let mut next_scope_id = 1usize;
    let base_entry = IsolateEntry {
        scope_id: 0,
        level: base_level,
    };
    let mut stack: Vec<IsolateEntry> = vec![base_entry];

    for (i, &cls) in classes.iter().enumerate() {
        let cur = stack.last().copied().unwrap_or(base_entry);
        scope_ids[i] = cur.scope_id;
        scope_levels[i] = cur.level;
        match cls {
            BidiClass::Lri | BidiClass::Rli | BidiClass::Fsi => {
                levels[i] = cur.level;
                if stack.len() < 125 {
                    let dir = match cls {
                        BidiClass::Lri => TextDirection::Ltr,
                        BidiClass::Rli => TextDirection::Rtl,
                        _ => detect_fsi_dir(classes, i + 1),
                    };
                    stack.push(IsolateEntry {
                        scope_id: next_scope_id,
                        level: next_isolate_level(cur.level, dir),
                    });
                    next_scope_id = next_scope_id.saturating_add(1);
                }
            }
            BidiClass::Pdi => {
                if stack.len() > 1 {
                    stack.pop();
                }
                let parent = stack.last().copied().unwrap_or(base_entry);
                scope_ids[i] = parent.scope_id;
                scope_levels[i] = parent.level;
                levels[i] = parent.level;
            }
            BidiClass::StrongR => {
                levels[i] = if cur.level % 2 == 1 {
                    cur.level
                } else {
                    cur.level.saturating_add(1).min(125)
                };
            }
            BidiClass::StrongL | BidiClass::Numeric => {
                levels[i] = if cur.level % 2 == 0 {
                    cur.level
                } else {
                    cur.level.saturating_add(1).min(126)
                };
            }
            BidiClass::Neutral => {
                levels[i] = cur.level;
            }
        }
    }
    resolve_neutral_levels(
        classes,
        &mut levels,
        &scope_ids,
        &scope_levels,
        next_scope_id,
    );
    levels
}

fn resolve_neutral_levels(
    classes: &[BidiClass],
    levels: &mut [u8],
    scope_ids: &[usize],
    scope_levels: &[u8],
    scope_count: usize,
) {
    let n = classes.len();
    let mut prev_strong = vec![None; n];
    let mut last_in_scope: Vec<Option<u8>> = vec![None; scope_count];
    for (i, &cls) in classes.iter().enumerate() {
        let sid = scope_ids[i];
        prev_strong[i] = last_in_scope[sid];
        if !is_isolate_control(cls)
            && matches!(
                cls,
                BidiClass::StrongL | BidiClass::StrongR | BidiClass::Numeric
            )
        {
            last_in_scope[sid] = Some(levels[i]);
        }
    }
    let mut next_strong = vec![None; n];
    let mut next_in_scope: Vec<Option<u8>> = vec![None; scope_count];
    for (i, &cls) in classes.iter().enumerate().rev() {
        let sid = scope_ids[i];
        next_strong[i] = next_in_scope[sid];
        if !is_isolate_control(cls)
            && matches!(
                cls,
                BidiClass::StrongL | BidiClass::StrongR | BidiClass::Numeric
            )
        {
            next_in_scope[sid] = Some(levels[i]);
        }
    }
    for i in 0..n {
        if classes[i] != BidiClass::Neutral || is_isolate_control(classes[i]) {
            continue;
        }
        levels[i] = match (prev_strong[i], next_strong[i]) {
            (Some(p), Some(nx)) if p == nx => p,
            _ => scope_levels[i],
        };
    }
}

fn group_runs(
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
        if is_isolate_control(cls) {
            continue;
        }
        let is_joiner = matches!(ch, '\u{200D}' | '\u{FE0E}' | '\u{FE0F}');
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
fn reorder_visual(runs: &mut [RawRun]) {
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

fn find_arabic_form(ch: char) -> Option<(char, char, char, char)> {
    ARABIC_FORMS
        .iter()
        .find(|&&(base, ..)| base == ch)
        .map(|&(_, iso, fin, ini, med)| (iso, fin, ini, med))
}

fn can_join_after(ch: char) -> bool {
    matches!(find_arabic_form(ch), Some((_, _, ini, _)) if ini != '\0')
}

fn can_join_before(ch: char) -> bool {
    find_arabic_form(ch).is_some()
}

fn is_arabic_mark(ch: char) -> bool {
    matches!(ch, '\u{064B}'..='\u{065F}' | '\u{0670}' | '\u{06D6}'..='\u{06ED}')
}

/// Return `true` when `ch` is a combining mark or variation/joiner codepoint.
#[must_use]
pub(crate) fn is_combining_mark(ch: char) -> bool {
    is_arabic_mark(ch)
        || matches!(
            ch,
            '\u{0300}'..='\u{036F}'
                | '\u{0591}'..='\u{05BD}'
                | '\u{05BF}'
                | '\u{05C1}'..='\u{05C2}'
                | '\u{05C4}'..='\u{05C5}'
                | '\u{05C7}'
                | '\u{0900}'..='\u{0903}'
                | '\u{093A}'..='\u{094F}'
                | '\u{0951}'..='\u{0957}'
                | '\u{0962}'..='\u{0963}'
                | '\u{1AB0}'..='\u{1AFF}'
                | '\u{1DC0}'..='\u{1DFF}'
                | '\u{200D}'
                | '\u{20D0}'..='\u{20FF}'
                | '\u{FE0E}'..='\u{FE0F}'
                | '\u{FE20}'..='\u{FE2F}'
        )
}

/// Convert Arabic Presentation Forms-B characters back to their base codepoints.
#[must_use]
pub(crate) fn unshape_arabic_to_base(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        let base = ARABIC_FORMS
            .iter()
            .find(|&&(_, iso, fin, ini, med)| ch == iso || ch == fin || ch == ini || ch == med)
            .map_or(ch, |&(base, ..)| base);
        out.push(base);
    }
    out
}

fn shape_arabic_chars(chars: &[char]) -> String {
    let n = chars.len();
    let mut prev_non_mark = vec![None; n];
    let mut last = None;
    for (i, &ch) in chars.iter().enumerate() {
        prev_non_mark[i] = last;
        if !is_arabic_mark(ch) {
            last = Some(ch);
        }
    }
    let mut next_non_mark = vec![None; n];
    let mut next = None;
    for (i, &ch) in chars.iter().enumerate().rev() {
        next_non_mark[i] = next;
        if !is_arabic_mark(ch) {
            next = Some(ch);
        }
    }

    let mut out = String::with_capacity(n * 3);
    for (idx, &ch) in chars.iter().enumerate() {
        let Some((iso, fin, ini, med)) = find_arabic_form(ch) else {
            out.push(ch);
            continue;
        };
        let join_prev = prev_non_mark[idx].is_some_and(can_join_after);
        let join_next = next_non_mark[idx].is_some_and(can_join_before) && ini != '\0';

        let shaped = match (join_prev, join_next) {
            (true, true) => {
                if med != '\0' {
                    med
                } else {
                    fin
                }
            }
            (true, false) => fin,
            (false, true) => ini,
            (false, false) => iso,
        };
        out.push(shaped);
    }
    out
}

/// Estimate the horizontal advance of a single character without allocating.
#[must_use]
pub(crate) fn estimate_char_advance(ch: char, font_size: f32) -> f32 {
    if !font_size.is_finite() || font_size <= 0.0 {
        return 0.0;
    }
    if matches!(
        ch,
        '\u{200D}'
            | '\u{FE0E}'
            | '\u{FE0F}'
            | '\u{064B}'..='\u{065F}'
            | '\u{0670}'
            | '\u{093E}'..='\u{094F}'
    ) {
        return 0.0;
    }
    let ratio = match classify_char(ch) {
        ScriptKind::Cjk => 1.0,
        ScriptKind::Emoji => 1.1,
        ScriptKind::Arabic | ScriptKind::Hebrew | ScriptKind::Devanagari => 0.58,
        ScriptKind::Latin => 0.56,
        ScriptKind::Common => {
            if ch.is_whitespace() {
                0.28
            } else if ch.is_ascii_digit() {
                0.56
            } else {
                0.35
            }
        }
    };
    font_size * ratio
}

fn estimate_run_advance(text: &str, script: ScriptKind, font_size: f32) -> f32 {
    if font_size <= 0.0 {
        return 0.0;
    }
    let mut advance = 0.0f32;
    for ch in text.chars() {
        if script == ScriptKind::Emoji && classify_char(ch) == ScriptKind::Latin {
            advance += font_size * 1.1;
        } else {
            advance += estimate_char_advance(ch, font_size);
        }
    }
    advance
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mirrors_paired_brackets_in_rtl_runs() {
        assert_eq!(mirror_paired_bracket('('), ')');
        assert_eq!(mirror_paired_bracket(')'), '(');
        assert_eq!(mirror_paired_bracket('['), ']');
        assert_eq!(mirror_paired_bracket(']'), '[');
        assert_eq!(mirror_paired_bracket('{'), '}');
        assert_eq!(mirror_paired_bracket('}'), '{');
        assert_eq!(mirror_paired_bracket('<'), '>');
        assert_eq!(mirror_paired_bracket('>'), '<');
        assert_eq!(mirror_paired_bracket('«'), '»');
        assert_eq!(mirror_paired_bracket('「'), '」');
        assert_eq!(mirror_paired_bracket('a'), 'a');

        let runs = shape_paragraph("(שלום)", TextDirection::Rtl, 16.0);
        assert!(!runs.is_empty());
        assert_eq!(runs[0].direction, TextDirection::Rtl);
        assert!(runs[0].text.starts_with(')'));
        assert!(runs[0].text.ends_with('('));
    }

    #[test]
    fn handles_explicit_bidi_isolates_and_strips_controls() {
        // LTR sentence embedding an RLI Hebrew isolate and an FSI Arabic isolate.
        let text = "Hello \u{2067}שלום\u{2069} and \u{2068}مرحبا\u{2069}!";
        let runs = shape_paragraph(text, TextDirection::Ltr, 16.0);
        assert!(runs.iter().any(|r| r.direction == TextDirection::Rtl));
        assert!(runs.iter().any(|r| r.direction == TextDirection::Ltr));
        // Isolate control characters must not leak into shaped output.
        for run in &runs {
            assert!(!run.text.contains('\u{2066}'));
            assert!(!run.text.contains('\u{2067}'));
            assert!(!run.text.contains('\u{2068}'));
            assert!(!run.text.contains('\u{2069}'));
        }
    }

    #[test]
    fn lri_keeps_embedded_latin_ltr_inside_rtl_paragraph() {
        let text = "مرحبا \u{2066}ABC\u{2069} عالم";
        let runs = shape_paragraph(text, TextDirection::Rtl, 16.0);
        let abc = runs
            .iter()
            .find(|r| r.text.contains("ABC"))
            .expect("ABC run");
        assert_eq!(abc.direction, TextDirection::Ltr);
    }

    #[test]
    fn neutral_exclamation_inside_rli_isolate_stays_rtl() {
        let text = "Hello \u{2067}שלום!\u{2069} world";
        let chars: Vec<char> = text.chars().collect();
        let classes: Vec<BidiClass> = chars
            .iter()
            .map(|&ch| classify_bidi(ch, classify_char(ch)))
            .collect();
        let levels = resolve_levels(&chars, &classes, 0);
        let bang_idx = chars.iter().position(|&c| c == '!').expect("bang");
        assert_eq!(levels[bang_idx], 1);
    }
}
