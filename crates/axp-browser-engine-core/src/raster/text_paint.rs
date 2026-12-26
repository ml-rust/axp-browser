//! Shaped paragraph and RTL text painting helpers for the `vello_cpu` backend.

use skrifa::raw::TableProvider;
use skrifa::{FontRef, MetadataProvider};
use vello_cpu::RenderContext;
use vello_cpu::color::{AlphaColor, Srgb};
use vello_cpu::kurbo::{BezPath, Rect as KRect};

use crate::css::WhiteSpace;
use crate::layout::{
    LayoutBox, line_height_px, measure_line_width, wrap_normalized_lines_with_axes,
};
use crate::opentype_shaper::shape_run_opentype;
use crate::shaping_metrics::VariableAxisConfig;
use crate::text_shaping::{
    ScriptKind, ShapedRun, TextDirection, detect_base_direction, is_combining_mark,
    shape_paragraph, unshape_arabic_to_base,
};

use super::backend::{DEFAULT_TEXT_COLOR, color_with_opacity};
use super::glyphs::{
    append_positioned_glyphs_to_path, append_text_run_advancing_with_fallback, scaled_ascent,
};

#[derive(Debug, Clone, Copy)]
pub(super) struct TextPaintStyle {
    pub(super) explicit_dir: Option<TextDirection>,
    pub(super) weight: u16,
    pub(super) italic: bool,
    pub(super) stretch: f32,
    pub(super) white_space: WhiteSpace,
    pub(super) text_overflow_ellipsis: bool,
}

#[allow(clippy::too_many_arguments)]
pub(super) fn paint_text_with_font(
    ctx: &mut RenderContext,
    font: &FontRef<'_>,
    text: &str,
    b: &LayoutBox,
    rect: KRect,
    scale_min: f32,
    style: TextPaintStyle,
) {
    let fg = b.color.unwrap_or(DEFAULT_TEXT_COLOR);
    let Some(paint) = color_with_opacity(fg, b.opacity) else {
        return;
    };
    let font_px = (b.font_size.max(6.0) * scale_min).min(256.0);
    let axes = VariableAxisConfig::from_css(style.weight, style.stretch)
        .with_italic(style.italic)
        .with_optical_size(font_px);
    let ascent = scaled_ascent(font, font_px).min(rect.height());
    let line_h = f64::from(line_height_px(Some(font), font_px, axes)).max(1.0);
    let base_dir = style
        .explicit_dir
        .unwrap_or_else(|| detect_base_direction(text));
    let mut lines = wrap_normalized_lines_with_axes(
        Some(font),
        text,
        font_px,
        rect.width(),
        axes,
        style.white_space,
    );
    if style.white_space == WhiteSpace::NoWrap
        && style.text_overflow_ellipsis
        && let Some(first) = lines.first_mut()
    {
        *first = truncate_line_with_ellipsis(font, first, font_px, rect.width(), axes);
    }
    let paint_max_x = rect.x1 + 1.0;
    let mut path = BezPath::new();
    let mut emitted = false;
    for (line_idx, line_text) in lines.iter().enumerate() {
        let baseline_y = rect.y0 + ascent + (line_idx as f64) * line_h;
        if baseline_y - ascent > rect.y1 + line_h {
            break;
        }
        let runs = shape_paragraph(line_text, base_dir, font_px);
        let line_width: f64 = runs.iter().map(|r| f64::from(r.advance_px)).sum();
        let mut pen_x = if base_dir == TextDirection::Rtl {
            (rect.x1 - line_width).max(rect.x0)
        } else {
            rect.x0
        };
        for run in runs {
            if pen_x > paint_max_x {
                break;
            }
            let (run_emitted, next_x) = paint_shaped_run(
                font,
                &run,
                font_px,
                pen_x,
                baseline_y,
                paint_max_x,
                style.weight,
                style.italic,
                axes,
                &mut path,
            );
            emitted |= run_emitted;
            pen_x = if run_emitted {
                next_x
            } else {
                pen_x.max(next_x).max(pen_x + f64::from(run.advance_px))
            };
        }
    }
    if emitted {
        ctx.set_paint(paint);
        ctx.fill_path(&path);
    }
}

/// Paint a single pre-laid-out line of text at `rect` with `paint`.
#[allow(clippy::too_many_arguments)]
pub(super) fn paint_single_line_text(
    ctx: &mut RenderContext,
    font: &FontRef<'_>,
    line_text: &str,
    rect: KRect,
    paint_max_x: f64,
    font_px: f32,
    paint: AlphaColor<Srgb>,
    style: TextPaintStyle,
) {
    let axes = VariableAxisConfig::from_css(style.weight, style.stretch)
        .with_italic(style.italic)
        .with_optical_size(font_px);
    let ascent = scaled_ascent(font, font_px).min(rect.height());
    let baseline_y = rect.y0 + ascent;
    let base_dir = style
        .explicit_dir
        .unwrap_or_else(|| detect_base_direction(line_text));
    let runs = shape_paragraph(line_text, base_dir, font_px);
    let mut pen_x = rect.x0;
    let mut path = BezPath::new();
    let mut emitted = false;
    for run in runs {
        if pen_x > paint_max_x {
            break;
        }
        let (run_emitted, next_x) = paint_shaped_run(
            font,
            &run,
            font_px,
            pen_x,
            baseline_y,
            paint_max_x,
            style.weight,
            style.italic,
            axes,
            &mut path,
        );
        emitted |= run_emitted;
        pen_x = if run_emitted {
            next_x
        } else {
            pen_x.max(next_x).max(pen_x + f64::from(run.advance_px))
        };
    }
    if emitted {
        ctx.set_paint(paint);
        ctx.fill_path(&path);
    }
}

fn truncate_line_with_ellipsis(
    font: &FontRef<'_>,
    line: &str,
    font_px: f32,
    max_width: f64,
    axes: VariableAxisConfig,
) -> String {
    if !max_width.is_finite() || max_width <= 0.0 {
        return line.to_owned();
    }
    let full_w = f64::from(measure_line_width(Some(font), line, font_px, axes));
    if full_w <= max_width + 1.0 {
        return line.to_owned();
    }
    let ellipsis = "\u{2026}";
    let ell_w = f64::from(measure_line_width(Some(font), ellipsis, font_px, axes));
    let budget = (max_width - ell_w).max(0.0);
    let mut best_end = 0usize;
    for (idx, ch) in line.char_indices() {
        let end = idx + ch.len_utf8();
        let w = f64::from(measure_line_width(Some(font), &line[..end], font_px, axes));
        if w <= budget {
            best_end = end;
        } else {
            break;
        }
    }
    let mut out = line[..best_end].trim_end().to_owned();
    out.push_str(ellipsis);
    out
}

fn reverse_rtl_graphemes(text: &str) -> String {
    let mut clusters: Vec<(usize, usize)> = Vec::new();
    for (idx, ch) in text.char_indices() {
        let end = idx + ch.len_utf8();
        if is_combining_mark(ch)
            && let Some(last) = clusters.last_mut()
        {
            last.1 = end;
        } else {
            clusters.push((idx, end));
        }
    }
    let mut out = String::with_capacity(text.len());
    for (start, end) in clusters.into_iter().rev() {
        out.push_str(&text[start..end]);
    }
    out
}

fn visual_run_text(run: &ShapedRun) -> std::borrow::Cow<'_, str> {
    if run.direction == TextDirection::Rtl {
        std::borrow::Cow::Owned(reverse_rtl_graphemes(&run.text))
    } else {
        std::borrow::Cow::Borrowed(&run.text)
    }
}

#[allow(clippy::too_many_arguments)]
fn paint_shaped_run(
    font: &FontRef<'_>,
    run: &ShapedRun,
    font_px: f32,
    pen_x: f64,
    baseline_y: f64,
    max_x: f64,
    weight: u16,
    italic: bool,
    axes: VariableAxisConfig,
    path: &mut BezPath,
) -> (bool, f64) {
    if (font.gsub().is_ok() || font.gpos().is_ok()) && !run.text.is_empty() {
        let charmap = font.charmap();
        let all_mapped = run
            .text
            .chars()
            .filter(|ch| !ch.is_control())
            .all(|ch| charmap.map(ch).is_some_and(|gid| gid.to_u32() != 0));
        if all_mapped {
            let positioned =
                shape_run_opentype(font, &run.text, run.script, run.direction, font_px, axes);
            if !positioned.is_empty() {
                return append_positioned_glyphs_to_path(
                    font,
                    &positioned,
                    font_px,
                    pen_x,
                    baseline_y,
                    max_x,
                    axes,
                    path,
                );
            }
        }
    }
    let mut resolve_fb =
        |ch: char| crate::engine::resolve_system_fallback_for_char(ch, weight, italic);
    let visual = visual_run_text(run);
    let (emitted, next_x) = append_text_run_advancing_with_fallback(
        font,
        &visual,
        font_px,
        pen_x,
        baseline_y,
        max_x,
        axes,
        path,
        &mut resolve_fb,
    );
    if emitted || run.script != ScriptKind::Arabic {
        return (emitted, next_x);
    }
    let base = unshape_arabic_to_base(&run.text);
    if base == run.text {
        return (false, next_x);
    }
    let fallback: std::borrow::Cow<'_, str> = if run.direction == TextDirection::Rtl {
        std::borrow::Cow::Owned(reverse_rtl_graphemes(&base))
    } else {
        std::borrow::Cow::Owned(base)
    };
    append_text_run_advancing_with_fallback(
        font,
        &fallback,
        font_px,
        pen_x,
        baseline_y,
        max_x,
        axes,
        path,
        &mut resolve_fb,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn visual_run_text_preserves_ltr_digits_and_latin_inside_rtl() {
        let runs = shape_paragraph("مرحبا ABC 123 عالم", TextDirection::Rtl, 16.0);
        let rendered: Vec<String> = runs
            .iter()
            .map(|r| visual_run_text(r).into_owned())
            .collect();
        assert!(
            rendered.iter().any(|s| s.contains("ABC")),
            "expected ABC unreversed in {rendered:?}"
        );
        assert!(
            rendered.iter().any(|s| s.contains("123")),
            "expected 123 unreversed in {rendered:?}"
        );
    }

    #[test]
    fn append_positioned_glyphs_emits_outlines_and_advances() {
        let bytes = crate::fonts::resolve_bundled_orlo_font(None, 400, false);
        let font = FontRef::new(bytes).expect("bundled font");
        let axes = VariableAxisConfig::default();
        let shaped = shape_run_opentype(
            &font,
            "AV",
            ScriptKind::Latin,
            TextDirection::Ltr,
            16.0,
            axes,
        );
        assert!(!shaped.is_empty());
        let mut path = BezPath::new();
        let (emitted, end_x) = append_positioned_glyphs_to_path(
            &font, &shaped, 16.0, 10.0, 30.0, 200.0, axes, &mut path,
        );
        assert!(emitted);
        assert!(end_x > 10.0);
        assert!(!path.elements().is_empty());
    }

    #[test]
    fn shape_run_opentype_never_emits_notdef_for_whitespace_or_controls() {
        let bytes = crate::fonts::resolve_bundled_orlo_font(None, 400, false);
        let font = FontRef::new(bytes).expect("bundled font");
        let axes = VariableAxisConfig::default();
        let dirty = "\n\r\twww.speedtest.net\r\n\u{200B}\u{FEFF}\x07\x7F";
        let shaped = shape_run_opentype(
            &font,
            dirty,
            ScriptKind::Latin,
            TextDirection::Ltr,
            14.0,
            axes,
        );
        assert!(!shaped.is_empty());
        assert!(
            shaped.iter().all(|g| g.glyph_id.to_u32() != 0),
            "control/newline/tab/zwsp chars must never emit .notdef (glyph 0): {shaped:?}"
        );
    }

    #[test]
    fn truncate_line_with_ellipsis_preserves_clean_boundary() {
        let bytes = crate::fonts::resolve_bundled_orlo_font(None, 700, false);
        let font = FontRef::new(bytes).expect("bundled bold font");
        let axes = VariableAxisConfig::from_css(700, 100.0);
        let title = "Speedtest by Ookla - The Global Broadband Speed Test";
        let truncated = truncate_line_with_ellipsis(&font, title, 18.0, 260.0, axes);
        assert!(
            truncated.ends_with('\u{2026}'),
            "expected ellipsis suffix, got {truncated:?}"
        );
        assert!(truncated.len() < title.len());
        let width = measure_line_width(Some(&font), &truncated, 18.0, axes);
        assert!(
            f64::from(width) <= 261.0,
            "truncated line ({width}) must fit within max_width 260"
        );
    }
}
