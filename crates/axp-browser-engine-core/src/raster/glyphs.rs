//! Vector glyph outline builder backed by `skrifa` (`OutlinePen` -> `kurbo::BezPath`).

use skrifa::instance::{LocationRef, Size};
use skrifa::outline::{DrawSettings, OutlinePen};
use skrifa::{FontRef, MetadataProvider};
use vello_cpu::kurbo::BezPath;

/// Maximum number of glyphs processed for a single text run to bound CPU time.
const MAX_GLYPHS_PER_RUN: usize = 2_048;

/// Append vector glyph outlines for a single-line horizontal run of `text` into `out`.
///
/// Advances left-to-right starting at `(start_x, baseline_y)` and stops once `pen_x > max_x`
/// or `MAX_GLYPHS_PER_RUN` characters have been visited.
/// Uses OpenType-to-viewport Y inversion (`baseline_y - y`). Returns `true` if at least one
/// glyph outline was emitted.
pub(super) fn append_text_run_advancing(
    font: &FontRef<'_>,
    text: &str,
    font_px: f32,
    start_x: f64,
    baseline_y: f64,
    max_x: f64,
    out: &mut BezPath,
) -> (bool, f64) {
    if text.is_empty()
        || !font_px.is_finite()
        || font_px <= 0.0
        || !start_x.is_finite()
        || !baseline_y.is_finite()
        || !max_x.is_finite()
    {
        return (false, start_x);
    }
    let size = Size::new(font_px);
    let location = LocationRef::default();
    let charmap = font.charmap();
    let metrics = font.glyph_metrics(size, location);
    let outlines = font.outline_glyphs();
    let fallback_advance = f64::from(font_px) * 0.5;

    let mut pen_x = start_x;
    let mut emitted = false;
    for ch in text.chars().take(MAX_GLYPHS_PER_RUN) {
        if pen_x > max_x {
            break;
        }
        if ch == '\n' || ch == '\r' {
            continue;
        }
        let glyph_id = charmap.map(ch).unwrap_or_default();
        if let Some(glyph) = outlines.get(glyph_id) {
            let mut pen = OffsetFlipPen {
                path: out,
                ox: pen_x,
                oy: baseline_y,
            };
            if glyph
                .draw(DrawSettings::unhinted(size, location), &mut pen)
                .is_ok()
            {
                emitted = true;
            }
        }
        let advance = metrics
            .advance_width(glyph_id)
            .map_or(fallback_advance, f64::from);
        if advance.is_finite() && advance >= 0.0 {
            pen_x += advance;
        } else {
            pen_x += fallback_advance;
        }
    }
    (emitted, pen_x)
}

/// Return the scaled ascender height in pixels for `font_px`, falling back to `0.8 * font_px`.
pub(super) fn scaled_ascent(font: &FontRef<'_>, font_px: f32) -> f64 {
    let size = Size::new(font_px.max(1.0));
    let m = font.metrics(size, LocationRef::default());
    if m.ascent.is_finite() && m.ascent > 0.0 {
        f64::from(m.ascent)
    } else {
        f64::from(font_px.max(1.0)) * 0.8
    }
}

struct OffsetFlipPen<'a> {
    path: &'a mut BezPath,
    ox: f64,
    oy: f64,
}

impl OutlinePen for OffsetFlipPen<'_> {
    fn move_to(&mut self, x: f32, y: f32) {
        self.path
            .move_to((self.ox + f64::from(x), self.oy - f64::from(y)));
    }

    fn line_to(&mut self, x: f32, y: f32) {
        self.path
            .line_to((self.ox + f64::from(x), self.oy - f64::from(y)));
    }

    fn quad_to(&mut self, cx0: f32, cy0: f32, x: f32, y: f32) {
        self.path.quad_to(
            (self.ox + f64::from(cx0), self.oy - f64::from(cy0)),
            (self.ox + f64::from(x), self.oy - f64::from(y)),
        );
    }

    fn curve_to(&mut self, cx0: f32, cy0: f32, cx1: f32, cy1: f32, x: f32, y: f32) {
        self.path.curve_to(
            (self.ox + f64::from(cx0), self.oy - f64::from(cy0)),
            (self.ox + f64::from(cx1), self.oy - f64::from(cy1)),
            (self.ox + f64::from(x), self.oy - f64::from(y)),
        );
    }

    fn close(&mut self) {
        self.path.close_path();
    }
}
