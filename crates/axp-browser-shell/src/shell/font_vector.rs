//! Vector chrome text rasterizer backed by embedded variable Orlo v1.400 fonts,
//! `skrifa` glyph outlines, and `vello_cpu` (`u8_pipeline`).

use std::cell::RefCell;
use std::sync::LazyLock;

use skrifa::instance::{Location, LocationRef, Size};
use skrifa::outline::{DrawSettings, HintingInstance, HintingOptions, OutlinePen};
use skrifa::{FontRef, MetadataProvider};
use vello_cpu::color::{AlphaColor, Srgb};
use vello_cpu::kurbo::BezPath;
use vello_cpu::{Pixmap, RasterizerSettings, RenderContext, Resources, TargetInit};

use crate::shell::font_bitmap::{GLYPH_ADVANCE, GLYPH_W, glyph_5x7};

/// Embedded variable Orlo Sans (`opsz`, `wght`) TrueType font for UI chrome.
static ORLO_SANS_VAR: &[u8] = include_bytes!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/assets/fonts/orlo/OrloSans[opsz,wght].ttf"
));

/// Embedded variable Orlo Mono (`wght`) TrueType font for code/tabular chrome.
static ORLO_MONO_VAR: &[u8] = include_bytes!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/assets/fonts/orlo/OrloMono[wght].ttf"
));

/// Cached parsed [`FontRef`] for `OrloSans[opsz,wght].ttf`.
static EMBEDDED_SANS_FONT: LazyLock<Option<FontRef<'static>>> =
    LazyLock::new(|| FontRef::new(ORLO_SANS_VAR).ok());

/// Cached parsed [`FontRef`] for `OrloMono[wght].ttf`.
static EMBEDDED_MONO_FONT: LazyLock<Option<FontRef<'static>>> =
    LazyLock::new(|| FontRef::new(ORLO_MONO_VAR).ok());

thread_local! {
    static RASTER_SCRATCH: RefCell<Option<(RenderContext, Pixmap, Resources)>> =
        const { RefCell::new(None) };
}

/// Maximum glyphs rasterized in a single chrome text label.
const MAX_CHROME_GLYPHS: usize = 512;

/// Font family and weight preset backed by embedded variable Orlo v1.400 fonts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum UiFont {
    /// Orlo Sans Regular (weight 400).
    Regular,
    /// Orlo Sans Medium (weight 500).
    Medium,
    /// Orlo Sans SemiBold (weight 600).
    SemiBold,
    /// Orlo Sans Bold (weight 700).
    Bold,
    /// Orlo Mono Regular (weight 400).
    Mono,
    /// Orlo Mono Medium (weight 500).
    MonoMedium,
}

impl UiFont {
    /// Returns `true` when this preset selects the monospace face.
    fn is_mono(self) -> bool {
        matches!(self, Self::Mono | Self::MonoMedium)
    }

    /// Returns the CSS/OpenType `wght` axis coordinate for this preset.
    fn weight(self) -> f32 {
        match self {
            Self::Regular | Self::Mono => 400.0,
            Self::Medium | Self::MonoMedium => 500.0,
            Self::SemiBold => 600.0,
            Self::Bold => 700.0,
        }
    }

    /// Returns a stable numeric font preset identifier for `ChromeGlyphAtlas` keys.
    #[must_use]
    pub(crate) const fn font_id(self) -> u32 {
        match self {
            Self::Regular => 0,
            Self::Medium => 1,
            Self::SemiBold => 3,
            Self::Bold => 4,
            Self::Mono => 5,
            Self::MonoMedium => 6,
        }
    }

    /// Returns the cached [`FontRef`] backing this preset.
    pub(crate) fn font_ref(self) -> Option<FontRef<'static>> {
        if self.is_mono() {
            EMBEDDED_MONO_FONT.clone()
        } else {
            EMBEDDED_SANS_FONT.clone()
        }
    }

    /// Computes the normalized variation location for this preset at `font_px`.
    ///
    /// UI body sizes (`<= 34px` physical, i.e. `<= 17px` logical at 2x) stay on the
    /// `14pt` text optical master so counters and tracking stay crisp instead of
    /// tightening into display mode at 2x HiDPI.
    pub(crate) fn location_for(self, font: &FontRef<'_>, font_px: f32) -> Location {
        let wght = self.weight();
        if self.is_mono() {
            font.axes().location([("wght", wght)])
        } else {
            let opsz = if font_px <= 34.0 {
                14.0
            } else {
                (font_px * 0.5).clamp(14.0, 72.0)
            };
            font.axes().location([("wght", wght), ("opsz", opsz)])
        }
    }
}

/// Sanitize a pixel font size into a finite positive range.
fn sanitize_font_px(font_px: f32) -> f32 {
    if font_px.is_finite() && font_px > 0.0 {
        font_px.clamp(4.0, 128.0)
    } else {
        11.0
    }
}

/// Sanitize a HiDPI scale factor into `0.5..=8.0`.
fn sanitize_scale(scale: f32) -> f32 {
    if scale.is_finite() && scale > 0.0 {
        scale.clamp(0.5, 8.0)
    } else {
        1.0
    }
}

/// Measure the rendered advance width of `text` using the given [`UiFont`] and pixel size.
pub(crate) fn measure_text_styled(font_px: f32, font: UiFont, text: &str) -> u32 {
    measure_text_internal(font_px, font, text).ceil().max(0.0) as u32
}

/// Compute the top strip `y` coordinate for `draw_text_styled` so the font's optical
/// cap-height box `[baseline - cap_height, baseline]` is vertically centered inside
/// `[rect_y, rect_y + rect_h]`.
pub(crate) fn vertical_center_text_y(rect_y: u32, rect_h: u32, font_px: f32, style: UiFont) -> u32 {
    let px = sanitize_font_px(font_px);
    let (ascent, cap_height) = style.font_ref().map_or((px * 0.80, px * 0.71), |font| {
        let size = Size::new(px);
        let loc_owned = style.location_for(&font, px);
        let location = LocationRef::from(&loc_owned);
        let font_metrics = font.metrics(size, location);
        let ascent = if font_metrics.ascent.is_finite() && font_metrics.ascent > 0.0 {
            font_metrics.ascent
        } else {
            px * 0.80
        };
        let cap_height = font_metrics
            .cap_height
            .filter(|v| v.is_finite() && *v > 0.0)
            .unwrap_or(px * 0.71);
        (ascent, cap_height)
    });
    let desired_baseline = f64::from(rect_y) + (f64::from(rect_h) + f64::from(cap_height)) * 0.5;
    (desired_baseline - f64::from(ascent)).round().max(0.0) as u32
}

/// Measure the rendered advance width of `text` at the given scale factor using
/// the same `OrloSans` Regular metrics and fallback advance as rasterization.
pub(crate) fn measure_text_width(text: &str, scale: f32) -> f32 {
    let scale_f = sanitize_scale(scale);
    measure_text_internal(11.0 * scale_f, UiFont::Regular, text)
}

fn measure_text_internal(font_px: f32, style: UiFont, text: &str) -> f32 {
    if text.is_empty() {
        return 0.0;
    }
    let px = sanitize_font_px(font_px);
    let scale_f = (px / 11.0).clamp(0.5, 12.0);
    let fallback_advance = f64::from(GLYPH_ADVANCE) * f64::from(scale_f);
    let Some(font) = style.font_ref() else {
        return (text.chars().take(MAX_CHROME_GLYPHS).count() as f64 * fallback_advance) as f32;
    };
    let size = Size::new(px);
    let loc_owned = style.location_for(&font, px);
    let location = LocationRef::from(&loc_owned);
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

/// Rasterize `text` with the specified [`UiFont`] and pixel size into an RGBA8 buffer
/// starting at `(x, y)`, clipped to `max_width`.
#[allow(clippy::too_many_arguments)]
pub(crate) fn draw_text_styled(
    buf: &mut [u8],
    width: u32,
    height: u32,
    x: u32,
    y: u32,
    max_width: u32,
    font_px: f32,
    font: UiFont,
    color: [u8; 4],
    text: &str,
) {
    let Some(font_ref) = font.font_ref() else {
        return;
    };
    let _ = draw_text_with_font_rgba(
        &font_ref, font, buf, width, height, x, y, max_width, font_px, color, text,
    );
}

/// Rasterize `text` with `OrloSans` Regular into an RGBA8 buffer starting at `(start_x, start_y)`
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
    let Some(font) = UiFont::Regular.font_ref() else {
        return false;
    };
    let font_px = 11.0 * sanitize_scale(scale);
    draw_text_with_font_rgba(
        &font,
        UiFont::Regular,
        buf,
        canvas_w,
        canvas_h,
        start_x,
        start_y,
        max_width,
        font_px,
        color,
        text,
    )
}

#[allow(clippy::too_many_arguments)]
fn draw_text_with_font_rgba(
    font: &FontRef<'_>,
    style: UiFont,
    buf: &mut [u8],
    canvas_w: u32,
    canvas_h: u32,
    start_x: u32,
    start_y: u32,
    max_width: u32,
    font_px: f32,
    color: [u8; 4],
    text: &str,
) -> bool {
    if text.is_empty() || max_width == 0 || start_x >= canvas_w || start_y >= canvas_h {
        return true;
    }
    let px = sanitize_font_px(font_px);
    let scale_f = (px / 11.0).clamp(0.5, 12.0);
    let s = (scale_f.round() as u32).max(1);
    let size = Size::new(px);
    let loc_owned = style.location_for(font, px);
    let location = LocationRef::from(&loc_owned);
    let font_metrics = font.metrics(size, location);
    let ascent = if font_metrics.ascent.is_finite() && font_metrics.ascent > 0.0 {
        f64::from(font_metrics.ascent)
    } else {
        f64::from(px) * 0.8
    };
    let descent = if font_metrics.descent.is_finite() {
        f64::from(font_metrics.descent).abs()
    } else {
        f64::from(px) * 0.25
    };
    let strip_w = max_width.min(canvas_w.saturating_sub(start_x));
    let desired_h = (ascent + descent + 2.0).ceil().max(f64::from(px)) as u32;
    let strip_h = desired_h.max(1).min(canvas_h.saturating_sub(start_y));
    let (Ok(w_u16), Ok(h_u16)) = (u16::try_from(strip_w), u16::try_from(strip_h)) else {
        return false;
    };
    if w_u16 == 0 || h_u16 == 0 {
        return true;
    }

    let charmap = font.charmap();
    let metrics = font.glyph_metrics(size, location);
    let outlines = font.outline_glyphs();
    let hinting = HintingInstance::new(&outlines, size, location, HintingOptions::default()).ok();
    let baseline_y = ascent.min(f64::from(strip_h.saturating_sub(1)));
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
                let draw_settings = match &hinting {
                    Some(h) => DrawSettings::hinted(h, false),
                    None => DrawSettings::unhinted(size, location),
                };
                glyph.draw(draw_settings, &mut pen).is_ok()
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

/// Precomputed sRGB `u8` (`0..=255`) to linear `f32` lookup table (zero `powf` in hot loops).
static SRGB_TO_LINEAR_LUT: LazyLock<[f32; 256]> = LazyLock::new(|| {
    std::array::from_fn(|i| {
        let x = (i as f32) / 255.0;
        if x <= 0.04045 {
            x / 12.92
        } else {
            ((x + 0.055) / 1.055).powf(2.4)
        }
    })
});

/// Number of entries in [`LINEAR_TO_SRGB_LUT`] (13-bit quantization guarantees exact `0..=255` round-trip).
const LINEAR_TO_SRGB_LUT_LEN: usize = 8192;

/// Precomputed linear `[0.0, 1.0]` to sRGB `u8` lookup table (zero `powf` in hot loops).
static LINEAR_TO_SRGB_LUT: LazyLock<[u8; LINEAR_TO_SRGB_LUT_LEN]> = LazyLock::new(|| {
    let max_idx = (LINEAR_TO_SRGB_LUT_LEN - 1) as f32;
    std::array::from_fn(|i| {
        let x = (i as f32) / max_idx;
        let s = if x <= 0.003_130_8 {
            x * 12.92
        } else {
            1.055 * x.powf(1.0 / 2.4) - 0.055
        };
        (s * 255.0).round().clamp(0.0, 255.0) as u8
    })
});

fn srgb_u8_to_linear(v: u8) -> f32 {
    SRGB_TO_LINEAR_LUT[usize::from(v)]
}

fn linear_to_srgb_u8(v: f32) -> u8 {
    let clamped = v.clamp(0.0, 1.0);
    let idx = (clamped * ((LINEAR_TO_SRGB_LUT_LEN - 1) as f32)).round() as usize;
    LINEAR_TO_SRGB_LUT[idx.min(LINEAR_TO_SRGB_LUT_LEN - 1)]
}

fn blend_premul_rgba_over(dst: &mut [u8], src: [u8; 4]) {
    let sa = src[3];
    if sa == 255 {
        dst.copy_from_slice(&src);
        return;
    }
    let a = f32::from(sa) / 255.0;
    let inv = 1.0 - a;
    for ch in 0..3 {
        let src_straight = ((f32::from(src[ch]) / a).round().clamp(0.0, 255.0)) as u8;
        let sl = srgb_u8_to_linear(src_straight);
        let dl = srgb_u8_to_linear(dst[ch]);
        dst[ch] = linear_to_srgb_u8(sl * a + dl * inv);
    }
    dst[3] = (u32::from(sa) + (u32::from(dst[3]) * u32::from(255 - sa)) / 255).min(255) as u8;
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
    fn styled_weights_and_mono_render_and_measure() {
        let mut regular = vec![0u8; (200 * 48 * 4) as usize];
        let mut bold = vec![0u8; (200 * 48 * 4) as usize];
        let mut mono = vec![0u8; (200 * 48 * 4) as usize];
        draw_text_styled(
            &mut regular,
            200,
            48,
            4,
            4,
            190,
            18.0,
            UiFont::Regular,
            [255, 255, 255, 255],
            "Hello",
        );
        draw_text_styled(
            &mut bold,
            200,
            48,
            4,
            4,
            190,
            18.0,
            UiFont::Bold,
            [255, 255, 255, 255],
            "Hello",
        );
        draw_text_styled(
            &mut mono,
            200,
            48,
            4,
            4,
            190,
            14.0,
            UiFont::Mono,
            [255, 255, 255, 255],
            "<div>",
        );
        assert!(count_lit_pixels(&regular) > 0);
        assert!(count_lit_pixels(&bold) > count_lit_pixels(&regular));
        assert!(count_lit_pixels(&mono) > 0);
        assert!(measure_text_styled(18.0, UiFont::Bold, "Hello") > 0);
        assert!(
            measure_text_styled(14.0, UiFont::Mono, "iiii")
                == measure_text_styled(14.0, UiFont::Mono, "MMMM")
        );
    }

    #[test]
    fn srgb_linear_luts_round_trip_all_u8_values() {
        for v in 0..=255u8 {
            let lin = srgb_u8_to_linear(v);
            assert!((0.0..=1.0).contains(&lin));
            assert_eq!(linear_to_srgb_u8(lin), v);
        }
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
