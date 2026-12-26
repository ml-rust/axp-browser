//! `skrifa`-backed text block measurement and greedy word-boundary line wrapping.

use skrifa::instance::{LocationRef, Size};
use skrifa::{FontRef, MetadataProvider};

use skrifa::raw::TableProvider;

use crate::line_break::{WhiteSpaceMode, wrap_with_uax14};
use crate::opentype_shaper::shape_run_opentype;
use crate::shaping_metrics::{VariableAxisConfig, measure_shaped_width};
use crate::text_shaping::{
    ScriptKind, ShapedRun, TextDirection, detect_base_direction, needs_shaping, shape_paragraph,
};

/// Fallback horizontal advance multiplier when a glyph metric is unavailable.
const FALLBACK_ADVANCE_FACTOR: f32 = 0.5;
/// Fallback line height multiplier when font metrics are unavailable.
const FALLBACK_LINE_HEIGHT_FACTOR: f32 = 1.25;
/// Subpixel tolerance applied during line wrapping so shaped widths never false-overflow.
const WRAP_SUBPIXEL_EPSILON: f64 = 1.0;

/// Measure the advance width of a single character in CSS pixels.
#[must_use]
pub(crate) fn char_advance(font: Option<&FontRef<'_>>, ch: char, font_px: f32) -> f32 {
    if !font_px.is_finite() || font_px <= 0.0 {
        return 0.0;
    }
    let fallback = font_px * FALLBACK_ADVANCE_FACTOR;
    let Some(f) = font else {
        return fallback;
    };
    let size = Size::new(font_px);
    let location = LocationRef::default();
    let glyph_id = f.charmap().map(ch).unwrap_or_default();
    let adv = f.glyph_metrics(size, location).advance_width(glyph_id);
    match adv {
        Some(w) if w.is_finite() && w >= 0.0 => w,
        _ => fallback,
    }
}

/// Return the scaled line height in CSS pixels for `font_px`.
#[must_use]
pub(crate) fn line_height_px(font: Option<&FontRef<'_>>, font_px: f32) -> f32 {
    if !font_px.is_finite() || font_px <= 0.0 {
        return 0.0;
    }
    let fallback = font_px * FALLBACK_LINE_HEIGHT_FACTOR;
    let Some(f) = font else {
        return fallback;
    };
    let m = f.metrics(Size::new(font_px), LocationRef::default());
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
fn measure_line_width(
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
    let charmap = f.charmap();
    let is_complex = matches!(
        run.script,
        ScriptKind::Arabic
            | ScriptKind::Hebrew
            | ScriptKind::Cjk
            | ScriptKind::Devanagari
            | ScriptKind::Emoji
    );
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
        .map(|ch| char_advance(font, ch, font_px))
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
    )
}

/// Wrap `text` into borrowed line slices using explicit variable font `axes`.
#[must_use]
pub(crate) fn wrap_text_lines_with_axes<'a>(
    font: Option<&FontRef<'_>>,
    text: &'a str,
    font_px: f32,
    max_width: f64,
    axes: VariableAxisConfig,
) -> Vec<&'a str> {
    wrap_text_lines_with_widths(font, text, font_px, max_width, false, axes)
        .into_iter()
        .map(|(line, _)| line)
        .collect()
}

fn wrap_text_lines_with_widths<'a>(
    font: Option<&FontRef<'_>>,
    text: &'a str,
    font_px: f32,
    max_width: f64,
    measure_unbounded: bool,
    axes: VariableAxisConfig,
) -> Vec<(&'a str, f32)> {
    if text.is_empty() {
        return Vec::new();
    }
    let unbounded =
        !max_width.is_finite() || max_width <= 0.0 || !font_px.is_finite() || font_px <= 0.0;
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
            let w = measure_line_width(font, &trimmed_full[start..word_end], font_px, axes);
            if f64::from(w) <= effective_max {
                line_start = start;
                line_end = word_end;
                line_w = w;
            } else {
                let (s, e, tail_w) = split_long_word(
                    font,
                    trimmed_full,
                    word_start,
                    word_end,
                    font_px,
                    effective_max,
                    axes,
                    out,
                );
                line_start = s;
                line_end = e;
                line_w = tail_w;
            }
            continue;
        }

        let cand_w = measure_line_width(font, &trimmed_full[line_start..word_end], font_px, axes);
        if f64::from(cand_w) <= effective_max {
            line_end = word_end;
            line_w = cand_w;
            continue;
        }

        out.push((&trimmed_full[line_start..line_end], line_w));
        let word_w = measure_line_width(font, &trimmed_full[word_start..word_end], font_px, axes);
        if f64::from(word_w) <= effective_max {
            line_start = word_start;
            line_end = word_end;
            line_w = word_w;
        } else {
            let (s, e, tail_w) = split_long_word(
                font,
                trimmed_full,
                word_start,
                word_end,
                font_px,
                effective_max,
                axes,
                out,
            );
            line_start = s;
            line_end = e;
            line_w = tail_w;
        }
    }

    if line_end > line_start {
        out.push((&trimmed_full[line_start..line_end], line_w));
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
    let mut seg_start = word_start;
    let mut prev_end = word_start;
    let mut prev_w = 0.0f32;
    for (rel_idx, ch) in para[word_start..word_end].char_indices() {
        let abs_idx = word_start + rel_idx;
        let next_end = abs_idx + ch.len_utf8();
        let w = measure_line_width(font, &para[seg_start..next_end], font_px, axes);
        if f64::from(w) > effective_max && prev_end > seg_start {
            out.push((&para[seg_start..prev_end], prev_w));
            seg_start = abs_idx;
            prev_end = next_end;
            prev_w = measure_line_width(font, &para[seg_start..next_end], font_px, axes);
        } else {
            prev_end = next_end;
            prev_w = w;
        }
    }
    (seg_start, prev_end, prev_w)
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
    measure_min_content_width_with_axes(font, text, font_px, VariableAxisConfig::default())
}

/// Compute `min-content` width using explicit variable font `axes`.
#[must_use]
pub(crate) fn measure_min_content_width_with_axes(
    font: Option<&FontRef<'_>>,
    text: &str,
    font_px: f32,
    axes: VariableAxisConfig,
) -> f32 {
    if text.is_empty() || !font_px.is_finite() || font_px <= 0.0 {
        return 0.0;
    }
    let raw = text
        .split_whitespace()
        .map(|word| measure_line_width(font, word, font_px, axes))
        .fold(0.0f32, f32::max);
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
    )
}

/// Measure `(width, height)` in CSS pixels for a text block using explicit variable font `axes`.
#[must_use]
pub(crate) fn measure_text_block_with_axes(
    font: Option<&FontRef<'_>>,
    text: &str,
    font_px: f32,
    max_width: Option<f32>,
    axes: VariableAxisConfig,
) -> (f32, f32) {
    if text.is_empty() || !font_px.is_finite() || font_px <= 0.0 {
        return (0.0, 0.0);
    }
    let lh = line_height_px(font, font_px);
    let max_w = match max_width {
        Some(w) if w.is_finite() && w > 0.0 => f64::from(w),
        _ => f64::INFINITY,
    };
    let lines = wrap_text_lines_with_widths(font, text, font_px, max_w, true, axes);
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
    use crate::fonts::resolve_bundled_orlo_font;

    use super::*;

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
}
