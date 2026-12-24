//! Vector chrome text rasterizer backed by embedded `OrloSans-Regular.ttf`,
//! `skrifa` glyph outlines, and `vello_cpu` (`u8_pipeline`).

use std::cell::RefCell;
use std::sync::OnceLock;

use skrifa::instance::{LocationRef, Size};
use skrifa::outline::{DrawSettings, OutlinePen};
use skrifa::{FontRef, MetadataProvider};
use vello_cpu::color::{AlphaColor, Srgb};
use vello_cpu::kurbo::BezPath;
use vello_cpu::{Pixmap, RasterizerSettings, RenderContext, Resources, TargetInit};

use crate::chrome_font::{GLYPH_ADVANCE, GLYPH_H, GLYPH_W, glyph_5x7};

/// Embedded OrloSans Regular TrueType font used for desktop chrome labels.
static ORLO_SANS_REGULAR: &[u8] = include_bytes!("../assets/fonts/orlo/OrloSans-Regular.ttf");

/// Cached parsed [`FontRef`] for `OrloSans-Regular.ttf`.
static EMBEDDED_FONT: OnceLock<Option<FontRef<'static>>> = OnceLock::new();

thread_local! {
    static RASTER_SCRATCH: RefCell<Option<(RenderContext, Pixmap, Resources)>> =
        const { RefCell::new(None) };
}

/// Maximum glyphs rasterized in a single chrome text label.
const MAX_CHROME_GLYPHS: usize = 512;

/// Return the cached embedded [`FontRef`] for `OrloSans-Regular.ttf`.
fn embedded_font() -> Option<FontRef<'static>> {
    EMBEDDED_FONT
        .get_or_init(|| FontRef::new(ORLO_SANS_REGULAR).ok())
        .clone()
}

/// Measure the rendered advance width of `text` at the given scale factor using
/// the same `OrloSans-Regular.ttf` metrics and fallback advance as rasterization.
pub(crate) fn measure_text_width(text: &str, scale: f32) -> f32 {
    if text.is_empty() {
        return 0.0;
    }
    let scale_f = if scale.is_finite() && scale > 0.0 {
        scale.clamp(0.5, 8.0)
    } else {
        1.0
    };
    let fallback_advance = f64::from(GLYPH_ADVANCE) * f64::from(scale_f);
    let Some(font) = embedded_font() else {
        return (text.chars().take(MAX_CHROME_GLYPHS).count() as f64 * fallback_advance) as f32;
    };
    let font_px = 11.0 * scale_f;
    let size = Size::new(font_px);
    let location = LocationRef::default();
    let charmap = font.charmap();
    let metrics = font.glyph_metrics(size, location);
    let mut width = 0.0f64;
    for ch in text.chars().take(MAX_CHROME_GLYPHS) {
        if ch == '\n' || ch == '\r' {
            continue;
        }
        let advance = charmap
            .map(ch)
            .and_then(|gid| metrics.advance_width(gid))
            .map_or(fallback_advance, f64::from);
        width += if advance.is_finite() && advance >= 0.0 {
            advance
        } else {
            fallback_advance
        };
    }
    width as f32
}

/// Rasterize `text` with `OrloSans-Regular.ttf` into an RGBA8 buffer starting at `(start_x, start_y)`
/// using a floating-point HiDPI scale factor.
///
/// Returns `false` if the embedded font cannot be parsed or the target dimensions are empty.
#[allow(clippy::too_many_arguments)]
pub(crate) fn draw_text_vector_rgba_scaled(
    buf: &mut [u8],
    canvas_w: u32,
    canvas_h: u32,
    start_x: u32,
    start_y: u32,
    max_width: u32,
    scale: f32,
    color: [u8; 4],
    text: &str,
) -> bool {
    let Some(font) = embedded_font() else {
        return false;
    };
    draw_text_with_font_rgba(
        &font, buf, canvas_w, canvas_h, start_x, start_y, max_width, scale, color, text,
    )
}

#[allow(clippy::too_many_arguments)]
fn draw_text_with_font_rgba(
    font: &FontRef<'_>,
    buf: &mut [u8],
    canvas_w: u32,
    canvas_h: u32,
    start_x: u32,
    start_y: u32,
    max_width: u32,
    scale: f32,
    color: [u8; 4],
    text: &str,
) -> bool {
    if text.is_empty() || max_width == 0 || start_x >= canvas_w || start_y >= canvas_h {
        return true;
    }
    let scale_f = if scale.is_finite() && scale > 0.0 {
        scale.clamp(0.5, 8.0)
    } else {
        1.0
    };
    let s = (scale_f.round() as u32).max(1);
    let font_px = 11.0 * scale_f;
    let strip_w = max_width.min(canvas_w.saturating_sub(start_x));
    let strip_h = (((GLYPH_H.saturating_add(7)) as f32 * scale_f)
        .ceil()
        .max(1.0) as u32)
        .min(canvas_h.saturating_sub(start_y));
    let (Ok(w_u16), Ok(h_u16)) = (u16::try_from(strip_w), u16::try_from(strip_h)) else {
        return false;
    };
    if w_u16 == 0 || h_u16 == 0 {
        return true;
    }

    let size = Size::new(font_px);
    let location = LocationRef::default();
    let charmap = font.charmap();
    let metrics = font.glyph_metrics(size, location);
    let outlines = font.outline_glyphs();
    let font_metrics = font.metrics(size, location);
    let baseline_y = if font_metrics.ascent.is_finite() && font_metrics.ascent > 0.0 {
        f64::from(font_metrics.ascent).min(f64::from(strip_h.saturating_sub(1)))
    } else {
        f64::from(font_px) * 0.8
    };
    let fallback_advance = f64::from(GLYPH_ADVANCE) * f64::from(scale_f);

    let mut path = BezPath::new();
    let mut pen_x = 0.0f64;
    let max_x = f64::from(strip_w);
    let mut fallback_glyphs: Vec<(u32, char)> = Vec::new();
    let mut emitted_vector = false;

    for ch in text.chars().take(MAX_CHROME_GLYPHS) {
        if pen_x >= max_x {
            break;
        }
        if ch == '\n' || ch == '\r' {
            continue;
        }
        let glyph_id = charmap.map(ch);
        let drew_vector = glyph_id.is_some_and(|gid| {
            if let Some(glyph) = outlines.get(gid) {
                let mut pen = OffsetFlipPen {
                    path: &mut path,
                    ox: pen_x,
                    oy: baseline_y,
                };
                glyph
                    .draw(DrawSettings::unhinted(size, location), &mut pen)
                    .is_ok()
            } else {
                false
            }
        });
        if drew_vector {
            emitted_vector = true;
            let advance = glyph_id
                .and_then(|gid| metrics.advance_width(gid))
                .map_or(fallback_advance, f64::from);
            pen_x += if advance.is_finite() && advance >= 0.0 {
                advance
            } else {
                fallback_advance
            };
        } else {
            let local_x = pen_x.round().max(0.0) as u32;
            if local_x.saturating_add(GLYPH_W.saturating_mul(s)) <= strip_w {
                fallback_glyphs.push((local_x, ch));
            }
            pen_x += fallback_advance;
        }
    }

    if emitted_vector {
        rasterize_path_into_rgba(
            buf, canvas_w, canvas_h, start_x, start_y, w_u16, h_u16, color, &path,
        );
    }
    for (local_x, ch) in fallback_glyphs {
        draw_fallback_glyph(
            buf,
            canvas_w,
            canvas_h,
            start_x.saturating_add(local_x),
            start_y,
            s,
            color,
            ch,
        );
    }
    true
}

#[allow(clippy::too_many_arguments)]
fn rasterize_path_into_rgba(
    buf: &mut [u8],
    canvas_w: u32,
    canvas_h: u32,
    start_x: u32,
    start_y: u32,
    w_u16: u16,
    h_u16: u16,
    color: [u8; 4],
    path: &BezPath,
) {
    RASTER_SCRATCH.with(|cell| {
        let mut slot = cell.borrow_mut();
        let (ctx, target, resources) = match slot.as_mut() {
            Some((ctx, target, resources)) => {
                if ctx.width() != w_u16 || ctx.height() != h_u16 {
                    ctx.reset_and_resize(w_u16, h_u16);
                } else {
                    ctx.reset();
                }
                if target.width() != w_u16 || target.height() != h_u16 {
                    target.resize(w_u16, h_u16);
                }
                (ctx, target, resources)
            }
            None => {
                let entry = (
                    RenderContext::new(w_u16, h_u16),
                    Pixmap::new(w_u16, h_u16),
                    Resources::new(),
                );
                let (ctx, target, resources) = slot.insert(entry);
                (ctx, target, resources)
            }
        };
        ctx.set_paint(AlphaColor::<Srgb>::from_rgba8(
            color[0], color[1], color[2], color[3],
        ));
        ctx.fill_path(path);
        ctx.flush();
        ctx.render_with(
            &mut *target,
            resources,
            RasterizerSettings {
                target_init: TargetInit::Clear(AlphaColor::TRANSPARENT),
                ..Default::default()
            },
        );
        blit_premul_strip(
            buf,
            canvas_w,
            canvas_h,
            start_x,
            start_y,
            w_u16,
            h_u16,
            target.data_as_u8_slice(),
        );
    });
}

#[allow(clippy::too_many_arguments)]
fn blit_premul_strip(
    buf: &mut [u8],
    canvas_w: u32,
    canvas_h: u32,
    start_x: u32,
    start_y: u32,
    w_u16: u16,
    h_u16: u16,
    src: &[u8],
) {
    let sw = usize::from(w_u16);
    let sh = usize::from(h_u16);
    for row in 0..sh {
        let dy = start_y.saturating_add(row as u32);
        if dy >= canvas_h {
            break;
        }
        let dst_row_base = (dy as usize).saturating_mul(canvas_w as usize);
        let src_row_base = row.saturating_mul(sw);
        for col in 0..sw {
            let dx = start_x.saturating_add(col as u32);
            if dx >= canvas_w {
                break;
            }
            let si = src_row_base.saturating_add(col).saturating_mul(4);
            let di = dst_row_base.saturating_add(dx as usize).saturating_mul(4);
            let (Some(si_end), Some(di_end)) = (si.checked_add(4), di.checked_add(4)) else {
                continue;
            };
            if let (Some(sp), Some(dp)) = (src.get(si..si_end), buf.get_mut(di..di_end))
                && sp[3] > 0
            {
                blend_premul_rgba_over(dp, [sp[0], sp[1], sp[2], sp[3]]);
            }
        }
    }
}

fn blend_premul_rgba_over(dst: &mut [u8], src: [u8; 4]) {
    let sa = u32::from(src[3]);
    if sa == 255 {
        dst.copy_from_slice(&src);
        return;
    }
    let inv = 255 - sa;
    dst[0] = (u32::from(src[0]) + (u32::from(dst[0]) * inv) / 255).min(255) as u8;
    dst[1] = (u32::from(src[1]) + (u32::from(dst[1]) * inv) / 255).min(255) as u8;
    dst[2] = (u32::from(src[2]) + (u32::from(dst[2]) * inv) / 255).min(255) as u8;
    dst[3] = (sa + (u32::from(dst[3]) * inv) / 255).min(255) as u8;
}

fn blend_rgba_over(dst: &mut [u8], src: [u8; 4]) {
    let sa = u32::from(src[3]);
    if sa == 255 {
        dst.copy_from_slice(&src);
        return;
    }
    let inv = 255 - sa;
    dst[0] = ((u32::from(src[0]) * sa + u32::from(dst[0]) * inv) / 255) as u8;
    dst[1] = ((u32::from(src[1]) * sa + u32::from(dst[1]) * inv) / 255) as u8;
    dst[2] = ((u32::from(src[2]) * sa + u32::from(dst[2]) * inv) / 255) as u8;
    dst[3] = (sa + (u32::from(dst[3]) * inv) / 255).min(255) as u8;
}

#[allow(clippy::too_many_arguments)]
fn draw_fallback_glyph(
    buf: &mut [u8],
    canvas_w: u32,
    canvas_h: u32,
    ox: u32,
    oy: u32,
    scale: u32,
    color: [u8; 4],
    ch: char,
) {
    let rows = glyph_5x7(ch);
    for (row_idx, row_bits) in rows.iter().enumerate() {
        for col_idx in 0..GLYPH_W {
            if (row_bits >> (GLYPH_W - 1 - col_idx)) & 1 == 0 {
                continue;
            }
            let py = oy.saturating_add((row_idx as u32).saturating_mul(scale));
            let px = ox.saturating_add(col_idx.saturating_mul(scale));
            let x_end = px.saturating_add(scale).min(canvas_w);
            let y_end = py.saturating_add(scale).min(canvas_h);
            for yy in py..y_end {
                let row_base = (yy as usize).saturating_mul(canvas_w as usize);
                for xx in px..x_end {
                    let idx = row_base.saturating_add(xx as usize).saturating_mul(4);
                    let Some(idx_end) = idx.checked_add(4) else {
                        continue;
                    };
                    if let Some(dst) = buf.get_mut(idx..idx_end) {
                        blend_rgba_over(dst, color);
                    }
                }
            }
        }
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

#[cfg(test)]
mod tests {
    use super::*;

    fn count_lit_pixels(buf: &[u8]) -> usize {
        buf.as_chunks::<4>().0.iter().filter(|px| px[3] > 0).count()
    }

    #[test]
    fn vector_font_renders_at_scale_1_and_scale_2() {
        let mut buf1 = vec![0u8; (160 * 32 * 4) as usize];
        let mut buf2 = vec![0u8; (320 * 64 * 4) as usize];
        assert!(draw_text_vector_rgba_scaled(
            &mut buf1,
            160,
            32,
            4,
            4,
            150,
            1.0,
            [255, 255, 255, 255],
            "AXP Browser"
        ));
        assert!(draw_text_vector_rgba_scaled(
            &mut buf2,
            320,
            64,
            4,
            4,
            300,
            2.0,
            [255, 255, 255, 255],
            "AXP Browser"
        ));
        let lit1 = count_lit_pixels(&buf1);
        let lit2 = count_lit_pixels(&buf2);
        assert!(lit1 > 0);
        assert!(lit2 > lit1 * 2);
    }

    #[test]
    fn unmapped_glyph_falls_back_to_bitmap() {
        let mut buf = vec![0u8; (64 * 24 * 4) as usize];
        assert!(draw_text_vector_rgba_scaled(
            &mut buf,
            64,
            24,
            2,
            2,
            60,
            1.0,
            [20, 200, 120, 255],
            "\u{E000}"
        ));
        assert!(count_lit_pixels(&buf) > 0);
    }
}
