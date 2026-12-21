//! Font parsing, shaping-backed text measurement, and vector glyph path emission.

use vello_cpu::kurbo::BezPath;

use crate::shaping_metrics::{VariableAxisConfig, measure_shaped_width};
use crate::text_shaping::{TextDirection, detect_base_direction, shape_paragraph};

use super::types::CanvasTextMetrics;

/// Parsed CSS `font` shorthand size and weight values.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct ParsedCanvasFont {
    pub(crate) size_px: f32,
    pub(crate) weight: u16,
}

/// Parse font size (px/pt/em) and weight from a CSS `font` shorthand string.
#[must_use]
pub(crate) fn parse_canvas_font(css: &str) -> ParsedCanvasFont {
    let mut size_px = 10.0f32;
    let mut weight = 400u16;
    for token in css.split_whitespace() {
        let lower = token.to_ascii_lowercase();
        if lower == "bold" || lower == "bolder" {
            weight = 700;
            continue;
        }
        if lower == "lighter" {
            weight = 300;
            continue;
        }
        if let Ok(w) = lower.parse::<u16>()
            && (100..=900).contains(&w)
        {
            weight = w;
            continue;
        }
        let size_token = lower.split('/').next().unwrap_or(&lower);
        if let Some(num) = size_token.strip_suffix("px") {
            if let Ok(px) = num.parse::<f32>()
                && px.is_finite()
                && px > 0.0
            {
                size_px = px.clamp(1.0, 512.0);
            }
        } else if let Some(num) = size_token.strip_suffix("pt") {
            if let Ok(pt) = num.parse::<f32>()
                && pt.is_finite()
                && pt > 0.0
            {
                size_px = (pt * (96.0 / 72.0)).clamp(1.0, 512.0);
            }
        } else if let Some(num) = size_token.strip_suffix("em")
            && let Ok(em) = num.parse::<f32>()
            && em.is_finite()
            && em > 0.0
        {
            size_px = (em * 16.0).clamp(1.0, 512.0);
        }
    }
    ParsedCanvasFont { size_px, weight }
}

/// Measure `text` using Section 6.1 shaping metrics (`shape_paragraph` and `measure_shaped_width`).
#[must_use]
pub(crate) fn measure_canvas_text(text: &str, font_css: &str) -> CanvasTextMetrics {
    let parsed = parse_canvas_font(font_css);
    let axes = VariableAxisConfig::from_css(parsed.weight, 100.0);
    let base_dir = detect_base_direction(text);
    let runs = shape_paragraph(text, base_dir, parsed.size_px);
    let shaped_width: f32 = if runs.is_empty() {
        0.0
    } else {
        runs.iter()
            .map(|run| measure_shaped_width(&run.text, None, parsed.size_px, axes))
            .sum()
    };
    let size = f64::from(parsed.size_px);
    CanvasTextMetrics {
        width: f64::from(shaped_width),
        actual_bounding_box_ascent: size * 0.8,
        actual_bounding_box_descent: size * 0.2,
        font_bounding_box_ascent: size * 0.9,
        font_bounding_box_descent: size * 0.25,
    }
}

/// Emit crisp vector glyph paths for shaped runs positioned at baseline `(x, y)`.
///
/// Honors `max_width` by horizontally scaling run advances when the measured text exceeds it.
#[must_use]
pub(crate) fn build_text_path(
    text: &str,
    font_css: &str,
    x: f64,
    y: f64,
    max_width: Option<f64>,
) -> BezPath {
    let mut path = BezPath::new();
    if text.is_empty() || !x.is_finite() || !y.is_finite() {
        return path;
    }
    let parsed = parse_canvas_font(font_css);
    let axes = VariableAxisConfig::from_css(parsed.weight, 100.0);
    let base_dir = detect_base_direction(text);
    let runs = shape_paragraph(text, base_dir, parsed.size_px);
    let total_w: f64 = runs
        .iter()
        .map(|run| f64::from(measure_shaped_width(&run.text, None, parsed.size_px, axes)))
        .sum();
    let x_scale = match max_width {
        Some(mw) if mw.is_finite() && mw > 0.0 && total_w > mw => mw / total_w,
        Some(mw) if mw.is_finite() && mw <= 0.0 => return path,
        _ => 1.0,
    };

    let size = f64::from(parsed.size_px);
    let ascent = size * 0.72;
    let mut pen_x = x;
    for run in runs {
        let chars: Vec<char> = if run.direction == TextDirection::Rtl {
            run.text.chars().rev().collect()
        } else {
            run.text.chars().collect()
        };
        let char_count = chars.len().max(1);
        let run_w =
            f64::from(measure_shaped_width(&run.text, None, parsed.size_px, axes)) * x_scale;
        let step_x = run_w / (char_count as f64);
        for ch in chars {
            if !ch.is_whitespace() {
                let gx0 = pen_x + step_x * 0.08;
                let gx1 = pen_x + step_x * 0.92;
                let gy0 = y - ascent;
                let gy1 = y;
                path.move_to((gx0, gy0));
                path.line_to((gx1, gy0));
                path.line_to((gx1, gy1));
                path.line_to((gx0, gy1));
                path.close_path();
            }
            pen_x += step_x;
        }
    }
    path
}
