//! `skrifa`-backed text block measurement and greedy word-boundary line wrapping.

use skrifa::charmap::Charmap;
use skrifa::instance::{LocationRef, Size};
use skrifa::metrics::GlyphMetrics;
use skrifa::{FontRef, MetadataProvider};

use skrifa::raw::TableProvider;

use crate::line_break::{WhiteSpaceMode, wrap_with_uax14};
use crate::opentype_shaper::shape_run_opentype;
use crate::shaping_metrics::{
    DefaultFontMetrics, VariableAxisConfig, default_metrics_for, measure_shaped_width,
};
use crate::text_shaping::{
    ScriptKind, ShapedRun, TextDirection, detect_base_direction, estimate_char_advance,
    needs_shaping, shape_paragraph,
};

/// Fallback horizontal advance multiplier when a glyph metric is unavailable.
const FALLBACK_ADVANCE_FACTOR: f32 = 0.5;
/// Fallback line height multiplier when font metrics are unavailable.
const FALLBACK_LINE_HEIGHT_FACTOR: f32 = 1.25;

/// Measure the advance width of a single character in CSS pixels.
#[cfg(test)]
#[must_use]
pub(crate) fn char_advance(font: Option<&FontRef<'_>>, ch: char, font_px: f32) -> f32 {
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
    if let Some(m) = default_metrics_for(font) {
        return m.line_height_px_or(font_px, fallback);
    }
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
fn measure_line_width(font: Option<&FontRef<'_>>, line: &str, font_px: f32) -> f32 {
    measure_line_width_with_direction(font, line, font_px, None)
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
    if !font_px.is_finite() || font_px <= 0.0 || line.is_empty() {
        return 0.0;
    }
    if needs_shaping(line) || explicit_dir == Some(TextDirection::Rtl) {
        let base_dir = explicit_dir.unwrap_or_else(|| detect_base_direction(line));
        let runs = shape_paragraph(line, base_dir, font_px);
        return runs
            .iter()
            .map(|run| shaped_run_width(font, run, font_px))
            .sum();
    }
    measure_shaped_width(line, font, font_px, VariableAxisConfig::default())
}

fn shaped_run_width(font: Option<&FontRef<'_>>, run: &ShapedRun, font_px: f32) -> f32 {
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
        return shape_run_opentype(
            f,
            &run.text,
            run.script,
            run.direction,
            font_px,
            VariableAxisConfig::default(),
        )
        .iter()
        .map(|g| g.x_advance)
        .sum();
    }
    let glyph_metrics = f.glyph_metrics(Size::new(font_px), LocationRef::default());
    run.text
        .chars()
        .map(|ch| {
            let gid = charmap.map(ch).unwrap_or_default();
            match glyph_metrics.advance_width(gid) {
                Some(w) if w.is_finite() && w >= 0.0 => w,
                _ => fallback,
            }
        })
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
    wrap_text_lines_with_widths(font, text, font_px, max_width, false)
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
                measure_line_width(font, trimmed_para, font_px)
            } else {
                0.0
            };
            lines.push((trimmed_para, w));
            continue;
        }
        wrap_paragraph(font, trimmed_para, font_px, max_width, &mut lines);
    }
    lines
}

fn char_advance_for_wrap_cached(
    default_metrics: Option<&DefaultFontMetrics>,
    hoisted: Option<&(Charmap<'_>, GlyphMetrics<'_>)>,
    ch: char,
    font_px: f32,
) -> f32 {
    if !font_px.is_finite() || font_px <= 0.0 {
        return 0.0;
    }
    let fallback = font_px * FALLBACK_ADVANCE_FACTOR;
    if let Some(m) = default_metrics {
        if !ch.is_ascii() {
            let mut buf = [0u8; 4];
            let s = ch.encode_utf8(&mut buf);
            if needs_shaping(s) && !m.is_mapped_nonzero(ch) {
                return estimate_char_advance(ch, font_px);
            }
        }
        return m.char_advance_or(ch, font_px, fallback);
    }
    if !ch.is_ascii() {
        let mut buf = [0u8; 4];
        let s = ch.encode_utf8(&mut buf);
        if needs_shaping(s) {
            let missing = hoisted.is_none_or(|(cm, _)| cm.map(ch).is_none_or(|g| g.to_u32() == 0));
            if missing {
                return estimate_char_advance(ch, font_px);
            }
        }
    }
    let Some((charmap, glyph_metrics)) = hoisted else {
        return fallback;
    };
    let gid = charmap.map(ch).unwrap_or_default();
    match glyph_metrics.advance_width(gid) {
        Some(w) if w.is_finite() && w >= 0.0 => w,
        _ => fallback,
    }
}

fn wrap_paragraph<'a>(
    font: Option<&FontRef<'_>>,
    para: &'a str,
    font_px: f32,
    max_width: f64,
    out: &mut Vec<(&'a str, f32)>,
) {
    let default_metrics = default_metrics_for(font);
    let hoisted = if default_metrics.is_none() {
        font.map(|f| {
            (
                f.charmap(),
                f.glyph_metrics(Size::new(font_px), LocationRef::default()),
            )
        })
    } else {
        None
    };
    let mut line_start = 0usize;
    let mut line_width = 0.0f64;
    let mut non_ws_width = 0.0f64;
    let mut last_break_end: Option<usize> = None;
    let mut last_break_next: Option<usize> = None;
    let mut last_break_width = 0.0f64;
    let iter = para.char_indices().peekable();

    for (byte_idx, ch) in iter {
        let ch_len = ch.len_utf8();
        let adv = f64::from(char_advance_for_wrap_cached(
            default_metrics,
            hoisted.as_ref(),
            ch,
            font_px,
        ));

        if line_width + adv > max_width && byte_idx > line_start {
            if let (Some(brk_end), Some(brk_next)) = (last_break_end, last_break_next) {
                let slice = para[line_start..brk_end].trim_end();
                if !slice.is_empty() {
                    out.push((slice, last_break_width as f32));
                }
                line_start = brk_next;
                line_width = f64::from(measure_line_width(
                    font,
                    &para[line_start..byte_idx],
                    font_px,
                ));
                last_break_end = None;
                last_break_next = None;
                if ch.is_ascii_whitespace() {
                    line_start = byte_idx + ch_len;
                    line_width = 0.0;
                    non_ws_width = 0.0;
                    continue;
                }
                if line_width + adv > max_width && byte_idx > line_start {
                    out.push((&para[line_start..byte_idx], line_width as f32));
                    line_start = byte_idx;
                    line_width = adv;
                    non_ws_width = adv;
                } else {
                    line_width += adv;
                    non_ws_width = line_width;
                }
                continue;
            }
            out.push((&para[line_start..byte_idx], line_width as f32));
            line_start = byte_idx;
            line_width = adv;
            non_ws_width = if ch.is_ascii_whitespace() { 0.0 } else { adv };
            last_break_end = None;
            last_break_next = None;
            continue;
        }

        if ch.is_ascii_whitespace() {
            if last_break_end.is_none() || line_width > 0.0 {
                last_break_end = Some(byte_idx);
                last_break_next = Some(byte_idx + ch_len);
                last_break_width = non_ws_width;
            }
            line_width += adv;
        } else {
            line_width += adv;
            non_ws_width = line_width;
        }
    }

    if line_start < para.len() {
        let tail = para[line_start..].trim_end();
        if !tail.is_empty() {
            out.push((tail, non_ws_width as f32));
        }
    }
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
        measure_line_width(font, slice, font_px)
    })
}

/// Measure `(width, height)` in CSS pixels for a text block under optional `max_width`.
#[must_use]
pub fn measure_text_block(
    font: Option<&FontRef<'_>>,
    text: &str,
    font_px: f32,
    max_width: Option<f32>,
) -> (f32, f32) {
    if text.is_empty() || !font_px.is_finite() || font_px <= 0.0 {
        return (0.0, 0.0);
    }
    let lh = line_height_px(font, font_px);
    let max_w = match max_width {
        Some(w) if w.is_finite() && w > 0.0 => f64::from(w),
        _ => f64::INFINITY,
    };
    let lines = wrap_text_lines_with_widths(font, text, font_px, max_w, true);
    if lines.is_empty() {
        return (0.0, lh);
    }
    let width = lines.iter().map(|(_, w)| *w).fold(0.0f32, f32::max);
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
    fn cached_default_font_metrics_match_uncached_font_ref() {
        let bytes = resolve_bundled_orlo_font(None, 400, false);
        let font = FontRef::new(bytes).expect("default bundled font");
        let metrics = default_metrics_for(Some(&font)).expect("cached default font metrics");

        for &font_px in &[12.0f32, 16.0, 24.5] {
            let lh_cached = line_height_px(Some(&font), font_px);
            let lh_raw = uncached_line_height(&font, font_px);
            assert!(
                (lh_cached - lh_raw).abs() <= 1e-4,
                "line_height mismatch at {font_px}: cached={lh_cached} raw={lh_raw}"
            );

            for b in 0x20u8..=0x7Eu8 {
                let ch = b as char;
                let cached = char_advance(Some(&font), ch, font_px);
                let raw = uncached_char_advance(&font, ch, font_px);
                assert!(
                    (cached - raw).abs() <= 1e-3,
                    "ASCII {ch:?} mismatch at {font_px}: cached={cached} raw={raw}"
                );
            }

            for ch in ['é', 'ñ', 'α', '—', '€', '你', 'م'] {
                // First call populates the non-ASCII cache; second call hits the cache.
                let first = char_advance(Some(&font), ch, font_px);
                let second = char_advance(Some(&font), ch, font_px);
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
}
