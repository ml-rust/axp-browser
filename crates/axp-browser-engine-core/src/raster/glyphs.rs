//! Vector glyph outline builder backed by `skrifa` (`OutlinePen` -> `kurbo::BezPath`).

use std::sync::Arc;

use skrifa::instance::{LocationRef, Size};
use skrifa::outline::{DrawSettings, OutlinePen};
use skrifa::{FontRef, GlyphId, MetadataProvider};
use vello_cpu::kurbo::BezPath;

use crate::opentype_shaper::PositionedGlyph;
use crate::shaping_metrics::VariableAxisConfig;

/// Maximum number of glyphs processed for a single text run to bound CPU time.
const MAX_GLYPHS_PER_RUN: usize = 2_048;

/// Append vector glyph outlines for a single-line horizontal run of `text` into `out`.
///
/// Advances left-to-right starting at `(start_x, baseline_y)` and stops once `pen_x > max_x`
/// or `MAX_GLYPHS_PER_RUN` characters have been visited.
/// Uses OpenType-to-viewport Y inversion (`baseline_y - y`). Returns `true` if at least one
/// glyph outline was emitted.
#[allow(dead_code)]
pub(super) fn append_text_run_advancing(
    font: &FontRef<'_>,
    text: &str,
    font_px: f32,
    start_x: f64,
    baseline_y: f64,
    max_x: f64,
    out: &mut BezPath,
) -> (bool, f64) {
    let mut no_fallback = |_ch: char| None;
    append_text_run_advancing_with_fallback(
        font,
        text,
        font_px,
        start_x,
        baseline_y,
        max_x,
        VariableAxisConfig::default(),
        out,
        &mut no_fallback,
    )
}

/// Append vector glyph outlines, invoking `resolve_fallback` when the primary font lacks a glyph.
#[allow(clippy::too_many_arguments)]
pub(super) fn append_text_run_advancing_with_fallback(
    font: &FontRef<'_>,
    text: &str,
    font_px: f32,
    start_x: f64,
    baseline_y: f64,
    max_x: f64,
    axes: VariableAxisConfig,
    out: &mut BezPath,
    resolve_fallback: &mut dyn FnMut(char) -> Option<Arc<[u8]>>,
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
    let primary_loc = axes.skrifa_location(font);
    let location = LocationRef::from(&primary_loc);
    let charmap = font.charmap();
    let fallback_advance = f64::from(font_px) * 0.5;

    let mut pen_x = start_x;
    let mut emitted = false;
    for ch in text.chars().take(MAX_GLYPHS_PER_RUN) {
        if pen_x > max_x {
            break;
        }
        let ch = if ch == '\t' {
            ' '
        } else if matches!(ch, '\x00'..='\x1F' | '\x7F' | '\u{200B}' | '\u{FEFF}') {
            continue;
        } else {
            ch
        };
        let (drew, adv) = if let Some(glyph_id) = charmap.map(ch).filter(|g| g.to_u32() != 0) {
            draw_glyph_and_advance(
                font,
                glyph_id,
                size,
                location,
                pen_x,
                baseline_y,
                fallback_advance,
                out,
            )
        } else if let Some(fb_bytes) = resolve_fallback(ch)
            && let Ok(fb_font) = FontRef::from_index(&fb_bytes, 0)
            && let Some(fb_gid) = fb_font.charmap().map(ch).filter(|g| g.to_u32() != 0)
        {
            let fb_loc = axes.skrifa_location(&fb_font);
            draw_glyph_and_advance(
                &fb_font,
                fb_gid,
                size,
                LocationRef::from(&fb_loc),
                pen_x,
                baseline_y,
                fallback_advance,
                out,
            )
        } else {
            draw_glyph_and_advance(
                font,
                GlyphId::default(),
                size,
                location,
                pen_x,
                baseline_y,
                fallback_advance,
                out,
            )
        };
        emitted |= drew;
        pen_x += adv;
    }
    (emitted, pen_x)
}

#[allow(clippy::too_many_arguments)]
fn draw_glyph_and_advance(
    font: &FontRef<'_>,
    glyph_id: GlyphId,
    size: Size,
    location: LocationRef<'_>,
    pen_x: f64,
    baseline_y: f64,
    fallback_advance: f64,
    out: &mut BezPath,
) -> (bool, f64) {
    let mut emitted = false;
    if let Some(glyph) = font.outline_glyphs().get(glyph_id) {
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
    let advance = font
        .glyph_metrics(size, location)
        .advance_width(glyph_id)
        .map_or(fallback_advance, f64::from);
    let adv = if advance.is_finite() && advance >= 0.0 {
        advance
    } else {
        fallback_advance
    };
    (emitted, adv)
}

/// Append vector glyph outlines for pre-shaped OpenType [`PositionedGlyph`]s into `out`.
#[allow(clippy::too_many_arguments)]
pub(super) fn append_positioned_glyphs_to_path(
    font: &FontRef<'_>,
    glyphs: &[PositionedGlyph],
    font_px: f32,
    start_x: f64,
    baseline_y: f64,
    max_x: f64,
    axes: VariableAxisConfig,
    out: &mut BezPath,
) -> (bool, f64) {
    if glyphs.is_empty()
        || !font_px.is_finite()
        || font_px <= 0.0
        || !start_x.is_finite()
        || !baseline_y.is_finite()
        || !max_x.is_finite()
    {
        return (false, start_x);
    }
    let size = Size::new(font_px);
    let primary_loc = axes.skrifa_location(font);
    let location = LocationRef::from(&primary_loc);
    let outlines = font.outline_glyphs();
    let mut pen_x = start_x;
    let mut emitted = false;
    for g in glyphs.iter().take(MAX_GLYPHS_PER_RUN) {
        if pen_x > max_x {
            break;
        }
        if let Some(outline) = outlines.get(g.glyph_id) {
            let mut pen = OffsetFlipPen {
                path: out,
                ox: pen_x + f64::from(g.x_offset),
                oy: baseline_y - f64::from(g.y_offset),
            };
            if outline
                .draw(DrawSettings::unhinted(size, location), &mut pen)
                .is_ok()
            {
                emitted = true;
            }
        }
        let adv = f64::from(g.x_advance);
        if adv.is_finite() && adv >= 0.0 {
            pen_x += adv;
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
