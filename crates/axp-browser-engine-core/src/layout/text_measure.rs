//! `skrifa`-backed text block measurement and greedy word-boundary line wrapping.

use skrifa::instance::{LocationRef, Size};
use skrifa::{FontRef, MetadataProvider};

use skrifa::raw::TableProvider;

use crate::css::WhiteSpace;
use crate::line_break::{WhiteSpaceMode, wrap_with_uax14};
use crate::opentype_shaper::shape_run_opentype;
use crate::shaping_metrics::{VariableAxisConfig, default_metrics_for, measure_shaped_width};
use crate::text_shaping::{
    ScriptKind, ShapedRun, TextDirection, detect_base_direction, needs_shaping, shape_paragraph,
};

/// Fallback horizontal advance multiplier when a glyph metric is unavailable.
const FALLBACK_ADVANCE_FACTOR: f32 = 0.5;
/// Fallback line height multiplier when font metrics are unavailable.
const FALLBACK_LINE_HEIGHT_FACTOR: f32 = 1.25;
/// Subpixel tolerance applied during line wrapping so shaped widths never false-overflow.
const WRAP_SUBPIXEL_EPSILON: f64 = 1.0;

/// Return `true` for ASCII control characters (`\x00..=\x1F`, `\x7F`) and zero-width
/// format characters (`\u{200B}`, `\u{FEFF}`) that must never render as `.notdef` boxes.
#[must_use]
pub(crate) fn is_ignorable_control_char(ch: char) -> bool {
    matches!(ch, '\x00'..='\x1F' | '\x7F' | '\u{200B}' | '\u{FEFF}')
}

/// Normalize whitespace and strip control/zero-width characters according to `white_space`.
///
/// Under `Normal` and `NoWrap`, runs of `' '`, `'\t'`, `'\r'`, and `'\n'` collapse into a
/// single `' '` (optionally trimming leading/trailing spaces when `trim_edges` is `true`).
#[must_use]
pub(crate) fn normalize_whitespace(
    text: &str,
    white_space: WhiteSpace,
    trim_edges: bool,
) -> String {
    match white_space {
        WhiteSpace::Normal | WhiteSpace::NoWrap => normalize_collapsed_ws(text, trim_edges),
        WhiteSpace::PreLine => normalize_pre_line_ws(text),
        WhiteSpace::Pre | WhiteSpace::PreWrap | WhiteSpace::BreakSpaces => {
            normalize_preserved_ws(text)
        }
    }
}

fn normalize_collapsed_ws(text: &str, trim_edges: bool) -> String {
    let mut out = String::with_capacity(text.len());
    let mut prev_space = false;
    for ch in text.chars() {
        if matches!(ch, ' ' | '\t' | '\n' | '\r') {
            if !prev_space {
                out.push(' ');
                prev_space = true;
            }
        } else if !is_ignorable_control_char(ch) {
            out.push(ch);
            prev_space = false;
        }
    }
    if trim_edges {
        let trimmed = out.trim_matches(' ');
        if trimmed.len() != out.len() {
            return trimmed.to_owned();
        }
    }
    out
}

fn normalize_pre_line_ws(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    let mut prev_space = false;
    while let Some(ch) = chars.next() {
        if ch == '\r' || ch == '\n' {
            if ch == '\r' && chars.peek() == Some(&'\n') {
                let _ = chars.next();
            }
            while out.ends_with(' ') {
                let _ = out.pop();
            }
            out.push('\n');
            prev_space = true;
        } else if ch == ' ' || ch == '\t' {
            if !prev_space {
                out.push(' ');
                prev_space = true;
            }
        } else if !is_ignorable_control_char(ch) {
            out.push(ch);
            prev_space = false;
        }
    }
    out
}

fn normalize_preserved_ws(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '\r' {
            if chars.peek() == Some(&'\n') {
                let _ = chars.next();
            }
            out.push('\n');
        } else if ch == '\n' {
            out.push('\n');
        } else if ch == '\t' {
            out.push_str("    ");
        } else if !is_ignorable_control_char(ch) {
            out.push(ch);
        }
    }
    out
}

/// Measure the advance width of a single character in CSS pixels.
#[must_use]
pub(crate) fn char_advance(
    font: Option<&FontRef<'_>>,
    ch: char,
    font_px: f32,
    axes: VariableAxisConfig,
) -> f32 {
    if !font_px.is_finite() || font_px <= 0.0 {
        return 0.0;
    }
    let fallback = font_px * FALLBACK_ADVANCE_FACTOR;
    if let Some(m) = default_metrics_for(font) {
        return m.char_advance_or(ch, font_px, fallback);
    }
    let Some(f) = font else {
        return fallback;
    };
    let size = Size::new(font_px);
    let loc = axes.skrifa_location(f);
    let location = LocationRef::from(&loc);
    let glyph_id = f.charmap().map(ch).unwrap_or_default();
    let adv = f.glyph_metrics(size, location).advance_width(glyph_id);
    match adv {
        Some(w) if w.is_finite() && w >= 0.0 => w,
        _ => fallback,
    }
}

/// Return the scaled line height in CSS pixels for `font_px` and variable font `axes`.
#[must_use]
pub(crate) fn line_height_px(
    font: Option<&FontRef<'_>>,
    font_px: f32,
    axes: VariableAxisConfig,
) -> f32 {
    if !font_px.is_finite() || font_px <= 0.0 {
        return 0.0;
    }
    let fallback = font_px * FALLBACK_LINE_HEIGHT_FACTOR;
    if let Some(m) = default_metrics_for(font) {
        return m.line_height_px_or(font_px, fallback);
    }
    let Some(f) = font else {
        return fallback;
    };
    let loc = axes.skrifa_location(f);
    let m = f.metrics(Size::new(font_px), LocationRef::from(&loc));
    let computed = m.ascent - m.descent + m.leading;
    if computed.is_finite() && computed > 0.0 {
        computed
    } else {
        fallback
    }
}

/// Measure a single line's horizontal advance width in CSS pixels.
///
/// Uses [`shape_paragraph`] for lines containing Arabic/Jawi, Hebrew, CJK,
/// Devanagari, or Emoji so shaped and full-width runs report accurate widths.
#[must_use]
pub(crate) fn measure_line_width(
    font: Option<&FontRef<'_>>,
    line: &str,
    font_px: f32,
    axes: VariableAxisConfig,
) -> f32 {
    measure_line_width_with_direction_and_axes(font, line, font_px, None, axes)
}

/// Measure a single line's horizontal advance width using an optional explicit base direction.
#[must_use]
#[allow(dead_code)]
pub(crate) fn measure_line_width_with_direction(
    font: Option<&FontRef<'_>>,
    line: &str,
    font_px: f32,
    explicit_dir: Option<TextDirection>,
) -> f32 {
    measure_line_width_with_direction_and_axes(
        font,
        line,
        font_px,
        explicit_dir,
        VariableAxisConfig::default(),
    )
}

fn measure_line_width_with_direction_and_axes(
    font: Option<&FontRef<'_>>,
    line: &str,
    font_px: f32,
    explicit_dir: Option<TextDirection>,
    axes: VariableAxisConfig,
) -> f32 {
    if !font_px.is_finite() || font_px <= 0.0 || line.is_empty() {
        return 0.0;
    }
    if needs_shaping(line) || explicit_dir == Some(TextDirection::Rtl) {
        let base_dir = explicit_dir.unwrap_or_else(|| detect_base_direction(line));
        let runs = shape_paragraph(line, base_dir, font_px);
        return runs
            .iter()
            .map(|run| shaped_run_width(font, run, font_px, axes))
            .sum();
    }
    measure_shaped_width(line, font, font_px, axes)
}

fn shaped_run_width(
    font: Option<&FontRef<'_>>,
    run: &ShapedRun,
    font_px: f32,
    axes: VariableAxisConfig,
) -> f32 {
    let Some(f) = font else {
        return run.advance_px;
    };
    let is_complex = matches!(
        run.script,
        ScriptKind::Arabic
            | ScriptKind::Hebrew
            | ScriptKind::Cjk
            | ScriptKind::Devanagari
            | ScriptKind::Emoji
    );
    let fallback = font_px * FALLBACK_ADVANCE_FACTOR;
    if let Some(m) = default_metrics_for(font) {
        if is_complex {
            let all_mapped = run
                .text
                .chars()
                .filter(|ch| !ch.is_control())
                .all(|ch| m.is_mapped_nonzero(ch));
            if !all_mapped {
                return run.advance_px;
            }
        }
        return run
            .text
            .chars()
            .map(|ch| m.char_advance_or(ch, font_px, fallback))
            .sum();
    }
    let charmap = f.charmap();
    if is_complex {
        let all_mapped = run
            .text
            .chars()
            .filter(|ch| !ch.is_control())
            .all(|ch| charmap.map(ch).is_some_and(|gid| gid.to_u32() != 0));
        if !all_mapped {
            return run.advance_px;
        }
    }
    if f.gsub().is_ok() || f.gpos().is_ok() {
        return shape_run_opentype(f, &run.text, run.script, run.direction, font_px, axes)
            .iter()
            .map(|g| g.x_advance)
            .sum();
    }
    run.text
        .chars()
        .map(|ch| char_advance(font, ch, font_px, axes))
        .sum()
}

/// Wrap `text` into borrowed line slices fitting within `max_width` CSS pixels.
///
/// Prefers breaking on ASCII whitespace boundaries and falls back to hard char-boundary
/// splits for tokens wider than `max_width`.
#[must_use]
pub fn wrap_text_lines<'a>(
    font: Option<&FontRef<'_>>,
    text: &'a str,
    font_px: f32,
    max_width: f64,
) -> Vec<&'a str> {
    wrap_text_lines_with_axes(
        font,
        text,
        font_px,
        max_width,
        VariableAxisConfig::default(),
        WhiteSpace::Normal,
    )
}

/// Wrap `text` into borrowed line slices using explicit variable font `axes` and `white_space`.
#[must_use]
#[allow(dead_code)]
pub(crate) fn wrap_text_lines_with_axes<'a>(
    font: Option<&FontRef<'_>>,
    text: &'a str,
    font_px: f32,
    max_width: f64,
    axes: VariableAxisConfig,
    white_space: WhiteSpace,
) -> Vec<&'a str> {
    wrap_text_lines_with_widths(font, text, font_px, max_width, false, axes, white_space)
        .into_iter()
        .map(|(line, _)| line)
        .collect()
}

/// Normalize whitespace/control characters and wrap `text` into owned line strings.
#[must_use]
pub(crate) fn wrap_normalized_lines_with_axes(
    font: Option<&FontRef<'_>>,
    text: &str,
    font_px: f32,
    max_width: f64,
    axes: VariableAxisConfig,
    white_space: WhiteSpace,
) -> Vec<String> {
    let normalized = normalize_whitespace(text, white_space, true);
    if normalized.is_empty() {
        return Vec::new();
    }
    wrap_text_lines_with_widths(
        font,
        &normalized,
        font_px,
        max_width,
        false,
        axes,
        white_space,
    )
    .into_iter()
    .map(|(line, _)| line.to_owned())
    .collect()
}

fn wrap_text_lines_with_widths<'a>(
    font: Option<&FontRef<'_>>,
    text: &'a str,
    font_px: f32,
    max_width: f64,
    measure_unbounded: bool,
    axes: VariableAxisConfig,
    white_space: WhiteSpace,
) -> Vec<(&'a str, f32)> {
    if text.is_empty() {
        return Vec::new();
    }
    if white_space == WhiteSpace::NoWrap {
        let trimmed = text.trim_end_matches(['\r', '\n']);
        let w = if measure_unbounded {
            measure_line_width(font, trimmed, font_px, axes)
        } else {
            0.0
        };
        return vec![(trimmed, w)];
    }
    let no_soft_wrap = white_space == WhiteSpace::Pre;
    let unbounded = no_soft_wrap
        || !max_width.is_finite()
        || max_width <= 0.0
        || !font_px.is_finite()
        || font_px <= 0.0;
    let mut lines = Vec::new();
    for para in text.split('\n') {
        let trimmed_para = para.trim_end_matches('\r');
        if trimmed_para.is_empty() {
            lines.push((trimmed_para, 0.0));
            continue;
        }
        if unbounded {
            let w = if measure_unbounded {
                measure_line_width(font, trimmed_para, font_px, axes)
            } else {
                0.0
            };
            lines.push((trimmed_para, w));
            continue;
        }
        wrap_paragraph(font, trimmed_para, font_px, max_width, axes, &mut lines);
    }
    lines
}

#[allow(clippy::too_many_arguments)]
fn start_line_with_word<'a>(
    font: Option<&FontRef<'_>>,
    para: &'a str,
    start: usize,
    word_start: usize,
    word_end: usize,
    word_w: Option<f32>,
    font_px: f32,
    effective_max: f64,
    axes: VariableAxisConfig,
    out: &mut Vec<(&'a str, f32)>,
) -> (usize, usize, f32) {
    let w =
        word_w.unwrap_or_else(|| measure_line_width(font, &para[start..word_end], font_px, axes));
    if f64::from(w) <= effective_max {
        (start, word_end, w)
    } else {
        split_long_word(
            font,
            para,
            word_start,
            word_end,
            font_px,
            effective_max,
            axes,
            out,
        )
    }
}

fn wrap_paragraph<'a>(
    font: Option<&FontRef<'_>>,
    para: &'a str,
    font_px: f32,
    max_width: f64,
    axes: VariableAxisConfig,
    out: &mut Vec<(&'a str, f32)>,
) {
    let trimmed_full = para.trim_end();
    if trimmed_full.is_empty() {
        return;
    }
    let effective_max = max_width + WRAP_SUBPIXEL_EPSILON;
    let full_w = measure_line_width(font, trimmed_full, font_px, axes);
    if f64::from(full_w) <= effective_max {
        out.push((trimmed_full, full_w));
        return;
    }

    let single_space_w = measure_line_width(font, " ", font_px, axes);
    let mut line_start = 0usize;
    let mut line_end = 0usize;
    let mut line_w = 0.0f32;
    let mut idx = 0usize;
    let bytes = trimmed_full.as_bytes();

    while idx < trimmed_full.len() {
        while idx < trimmed_full.len() && bytes[idx].is_ascii_whitespace() {
            idx += 1;
        }
        if idx >= trimmed_full.len() {
            break;
        }
        let word_start = idx;
        while idx < trimmed_full.len() && !bytes[idx].is_ascii_whitespace() {
            idx += 1;
        }
        let word_end = idx;

        if line_end == line_start {
            let start = if line_start == 0 { 0 } else { word_start };
            (line_start, line_end, line_w) = start_line_with_word(
                font,
                trimmed_full,
                start,
                word_start,
                word_end,
                None,
                font_px,
                effective_max,
                axes,
                out,
            );
            continue;
        }

        let gap = &trimmed_full[line_end..word_start];
        let gap_w = if gap == " " {
            single_space_w
        } else {
            measure_line_width(font, gap, font_px, axes)
        };
        let word_w = measure_line_width(font, &trimmed_full[word_start..word_end], font_px, axes);
        let est_w = line_w + gap_w + word_w;
        if f64::from(est_w) <= effective_max {
            line_end = word_end;
            line_w = est_w;
            continue;
        }

        // Verify exact shaped width once at a potential break in case kerning/ligatures fit.
        let exact_cand_w =
            measure_line_width(font, &trimmed_full[line_start..word_end], font_px, axes);
        if f64::from(exact_cand_w) <= effective_max {
            line_end = word_end;
            line_w = exact_cand_w;
            continue;
        }

        let exact_line_w =
            measure_line_width(font, &trimmed_full[line_start..line_end], font_px, axes);
        out.push((&trimmed_full[line_start..line_end], exact_line_w));
        (line_start, line_end, line_w) = start_line_with_word(
            font,
            trimmed_full,
            word_start,
            word_start,
            word_end,
            Some(word_w),
            font_px,
            effective_max,
            axes,
            out,
        );
    }

    if line_end > line_start {
        let exact_line_w =
            measure_line_width(font, &trimmed_full[line_start..line_end], font_px, axes);
        out.push((&trimmed_full[line_start..line_end], exact_line_w));
    }
}

#[allow(clippy::too_many_arguments)]
fn split_long_word<'a>(
    font: Option<&FontRef<'_>>,
    para: &'a str,
    word_start: usize,
    word_end: usize,
    font_px: f32,
    effective_max: f64,
    axes: VariableAxisConfig,
    out: &mut Vec<(&'a str, f32)>,
) -> (usize, usize, f32) {
    let mut bounds: Vec<usize> = Vec::with_capacity(word_end.saturating_sub(word_start) + 1);
    bounds.push(word_start);
    for (rel_idx, ch) in para[word_start..word_end].char_indices() {
        bounds.push(word_start + rel_idx + ch.len_utf8());
    }
    let char_count = bounds.len().saturating_sub(1);
    if char_count == 0 {
        return (word_start, word_start, 0.0);
    }

    let mut lo_idx = 0usize;
    while lo_idx < char_count {
        let seg_start = bounds[lo_idx];
        let rem_w = measure_line_width(font, &para[seg_start..word_end], font_px, axes);
        if f64::from(rem_w) <= effective_max || lo_idx + 1 >= char_count {
            return (seg_start, word_end, rem_w);
        }

        let mut low = lo_idx + 1;
        let mut high = char_count;
        let mut best_idx = low;
        let mut best_w = measure_line_width(font, &para[seg_start..bounds[low]], font_px, axes);
        while low <= high {
            let mid = low + (high - low) / 2;
            let w = measure_line_width(font, &para[seg_start..bounds[mid]], font_px, axes);
            if f64::from(w) <= effective_max {
                best_idx = mid;
                best_w = w;
                low = mid + 1;
            } else if mid == 0 {
                break;
            } else {
                high = mid - 1;
            }
        }
        out.push((&para[seg_start..bounds[best_idx]], best_w));
        lo_idx = best_idx;
    }
    (word_end, word_end, 0.0)
}

/// Render a wrapped line by stripping soft hyphens (`\u{00AD}`) and appending `'-'`
/// when the line broke at a soft hyphen.
#[must_use]
pub fn render_wrapped_line(line: &str, ended_with_soft_hyphen: bool) -> String {
    let mut rendered: String = line.chars().filter(|&ch| ch != '\u{00AD}').collect();
    if ended_with_soft_hyphen {
        rendered.push('-');
    }
    rendered
}

/// Wrap `text` into borrowed line slices using UAX #14 break opportunities and `white_space`.
#[must_use]
pub fn wrap_text_lines_with_mode<'a>(
    font: Option<&FontRef<'_>>,
    text: &'a str,
    font_px: f32,
    max_width: f64,
    white_space: WhiteSpaceMode,
) -> Vec<&'a str> {
    if text.is_empty() {
        return Vec::new();
    }
    let effective_max = if max_width.is_finite() && max_width > 0.0 {
        max_width as f32
    } else {
        f32::INFINITY
    };
    wrap_with_uax14(text, effective_max, white_space, |slice| {
        measure_line_width(font, slice, font_px, VariableAxisConfig::default())
    })
}

/// Compute the `min-content` width in CSS pixels: the maximum shaped width of any
/// unbreakable whitespace-delimited word in `text`.
#[must_use]
#[allow(dead_code)]
pub(crate) fn measure_min_content_width(
    font: Option<&FontRef<'_>>,
    text: &str,
    font_px: f32,
) -> f32 {
    measure_min_content_width_with_axes(
        font,
        text,
        font_px,
        VariableAxisConfig::default(),
        WhiteSpace::Normal,
    )
}

/// Compute `min-content` width using explicit variable font `axes` and `white_space`.
#[must_use]
pub(crate) fn measure_min_content_width_with_axes(
    font: Option<&FontRef<'_>>,
    text: &str,
    font_px: f32,
    axes: VariableAxisConfig,
    white_space: WhiteSpace,
) -> f32 {
    if text.is_empty() || !font_px.is_finite() || font_px <= 0.0 {
        return 0.0;
    }
    let normalized = normalize_whitespace(text, white_space, true);
    if normalized.is_empty() {
        return 0.0;
    }
    let raw = match white_space {
        WhiteSpace::NoWrap => measure_line_width(font, &normalized, font_px, axes),
        WhiteSpace::Pre => normalized
            .split('\n')
            .map(|line| measure_line_width(font, line, font_px, axes))
            .fold(0.0f32, f32::max),
        WhiteSpace::Normal
        | WhiteSpace::PreWrap
        | WhiteSpace::PreLine
        | WhiteSpace::BreakSpaces => normalized
            .split_whitespace()
            .map(|word| measure_line_width(font, word, font_px, axes))
            .fold(0.0f32, f32::max),
    };
    if raw > 0.0 { (raw + 0.5).ceil() } else { 0.0 }
}

/// Measure `(width, height)` in CSS pixels for a text block under optional `max_width`.
#[must_use]
pub fn measure_text_block(
    font: Option<&FontRef<'_>>,
    text: &str,
    font_px: f32,
    max_width: Option<f32>,
) -> (f32, f32) {
    measure_text_block_with_axes(
        font,
        text,
        font_px,
        max_width,
        VariableAxisConfig::default(),
        WhiteSpace::Normal,
    )
}

/// Measure `(width, height)` in CSS pixels for a text block using explicit `axes` and `white_space`.
#[must_use]
pub(crate) fn measure_text_block_with_axes(
    font: Option<&FontRef<'_>>,
    text: &str,
    font_px: f32,
    max_width: Option<f32>,
    axes: VariableAxisConfig,
    white_space: WhiteSpace,
) -> (f32, f32) {
    if text.is_empty() || !font_px.is_finite() || font_px <= 0.0 {
        return (0.0, 0.0);
    }
    let normalized = normalize_whitespace(text, white_space, true);
    if normalized.is_empty() {
        return (0.0, 0.0);
    }
    let lh = line_height_px(font, font_px, axes);
    let max_w = match max_width {
        Some(w) if w.is_finite() && w > 0.0 => f64::from(w),
        _ => f64::INFINITY,
    };
    let lines =
        wrap_text_lines_with_widths(font, &normalized, font_px, max_w, true, axes, white_space);
    if lines.is_empty() {
        return (0.0, lh);
    }
    let raw_w = lines.iter().map(|(_, w)| *w).fold(0.0f32, f32::max);
    let width = if raw_w > 0.0 {
        (raw_w + 0.5).ceil()
    } else {
        0.0
    };
    let height = (lines.len() as f32) * lh;
    (width, height)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fonts::resolve_bundled_orlo_font;

    fn uncached_char_advance(font: &FontRef<'_>, ch: char, font_px: f32) -> f32 {
        let fallback = font_px * FALLBACK_ADVANCE_FACTOR;
        let gid = font.charmap().map(ch).unwrap_or_default();
        match font
            .glyph_metrics(Size::new(font_px), LocationRef::default())
            .advance_width(gid)
        {
            Some(w) if w.is_finite() && w >= 0.0 => w,
            _ => fallback,
        }
    }

    fn uncached_line_height(font: &FontRef<'_>, font_px: f32) -> f32 {
        let m = font.metrics(Size::new(font_px), LocationRef::default());
        let computed = m.ascent - m.descent + m.leading;
        if computed.is_finite() && computed > 0.0 {
            computed
        } else {
            font_px * FALLBACK_LINE_HEIGHT_FACTOR
        }
    }

    #[test]
    fn wrap_text_lines_does_not_split_images_word_at_measured_width() {
        let font = FontRef::new(resolve_bundled_orlo_font(None, 400, false)).ok();
        for font_px in [13.0f32, 14.0, 16.0] {
            let (measured_w, _) = measure_text_block(font.as_ref(), "Images", font_px, None);
            let lines = wrap_text_lines(font.as_ref(), "Images", font_px, f64::from(measured_w));
            assert_eq!(
                lines,
                vec!["Images"],
                "font_px={font_px}, measured_w={measured_w}"
            );
            let min_w = measure_min_content_width(font.as_ref(), "Images", font_px);
            assert!(
                min_w >= measured_w - 1.0,
                "min_content ({min_w}) must preserve full word width ({measured_w})"
            );
        }
    }

    #[test]
    fn cached_default_font_metrics_match_uncached_font_ref() {
        let bytes = resolve_bundled_orlo_font(None, 400, false);
        let font = FontRef::new(bytes).expect("default bundled font");
        let metrics = default_metrics_for(Some(&font)).expect("cached default font metrics");
        let axes = VariableAxisConfig::default();

        for &font_px in &[12.0f32, 16.0, 24.5] {
            let lh_cached = line_height_px(Some(&font), font_px, axes);
            let lh_raw = uncached_line_height(&font, font_px);
            assert!(
                (lh_cached - lh_raw).abs() <= 1e-4,
                "line_height mismatch at {font_px}: cached={lh_cached} raw={lh_raw}"
            );

            for b in 0x20u8..=0x7Eu8 {
                let ch = b as char;
                let cached = char_advance(Some(&font), ch, font_px, axes);
                let raw = uncached_char_advance(&font, ch, font_px);
                assert!(
                    (cached - raw).abs() <= 1e-3,
                    "ASCII {ch:?} mismatch at {font_px}: cached={cached} raw={raw}"
                );
            }

            for ch in ['é', 'ñ', 'α', '—', '€', '你', 'م'] {
                // First call populates the non-ASCII cache; second call hits the cache.
                let first = char_advance(Some(&font), ch, font_px, axes);
                let second = char_advance(Some(&font), ch, font_px, axes);
                let raw = uncached_char_advance(&font, ch, font_px);
                assert!(
                    (first - raw).abs() <= 1e-4,
                    "non-ASCII {ch:?} first mismatch at {font_px}: cached={first} raw={raw}"
                );
                assert!(
                    (second - raw).abs() <= 1e-4,
                    "non-ASCII {ch:?} second mismatch at {font_px}: cached={second} raw={raw}"
                );
            }
        }

        // Also check the cached measure_char_px path matches direct uncached FontRef widths.
        for ch in ['A', 'g', ' ', 'é', '—'] {
            if metrics.is_mapped_nonzero(ch) {
                let expected = uncached_char_advance(&font, ch, 16.0);
                let actual = metrics.measure_char_px(ch, 16.0);
                assert!(
                    (actual - expected).abs() <= 1e-4,
                    "measure_char_px mismatch for {ch:?}: actual={actual} expected={expected}"
                );
            }
        }
    }

    #[test]
    fn white_space_nowrap_and_pre_suppress_soft_wrapping() {
        let font = FontRef::new(resolve_bundled_orlo_font(None, 400, false)).ok();
        let axes = VariableAxisConfig::default();
        let text = "one two three four five";
        let normal_lines =
            wrap_text_lines_with_axes(font.as_ref(), text, 16.0, 60.0, axes, WhiteSpace::Normal);
        assert!(normal_lines.len() > 1, "normal mode should wrap");

        let nowrap_lines =
            wrap_text_lines_with_axes(font.as_ref(), text, 16.0, 60.0, axes, WhiteSpace::NoWrap);
        assert_eq!(nowrap_lines, vec![text]);

        let pre_text = "first line here\nsecond line here";
        let pre_lines =
            wrap_text_lines_with_axes(font.as_ref(), pre_text, 16.0, 40.0, axes, WhiteSpace::Pre);
        assert_eq!(pre_lines, vec!["first line here", "second line here"]);
    }

    #[test]
    fn split_long_word_binary_search_splits_cleanly() {
        let font = FontRef::new(resolve_bundled_orlo_font(None, 400, false)).ok();
        let word = "abcdefghijklmnopqrstuvwxyz0123456789";
        let lines = wrap_text_lines(font.as_ref(), word, 16.0, 64.0);
        assert!(lines.len() >= 3);
        let joined: String = lines.concat();
        assert_eq!(joined, word);
    }

    #[test]
    fn normalize_whitespace_strips_controls_and_collapses_newlines_tabs() {
        let raw = "\n\t  www.speedtest.net\r\n\u{200B}\u{FEFF}\x07\x7F  ";
        assert_eq!(
            normalize_whitespace(raw, WhiteSpace::Normal, true),
            "www.speedtest.net"
        );
        assert_eq!(
            normalize_whitespace(raw, WhiteSpace::NoWrap, true),
            "www.speedtest.net"
        );
        assert_eq!(
            normalize_whitespace("  foo\n\tbar  ", WhiteSpace::Normal, false),
            " foo bar "
        );
        assert_eq!(
            normalize_whitespace("a\tb\r\nc\x00\u{200B}", WhiteSpace::Pre, true),
            "a    b\nc"
        );
        let font = FontRef::new(resolve_bundled_orlo_font(None, 400, false)).ok();
        let clean_dims = measure_text_block(font.as_ref(), "www.speedtest.net", 14.0, None);
        let dirty_dims = measure_text_block(font.as_ref(), raw, 14.0, None);
        assert_eq!(dirty_dims, clean_dims);
    }
}
