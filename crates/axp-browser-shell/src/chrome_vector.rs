//! Vector chrome painter wrapping `vello_cpu::RenderContext` (`u8_pipeline`).

use vello_cpu::color::{AlphaColor, Srgb};
use vello_cpu::kurbo::{Affine, BezPath, Cap, Circle, Join, Rect, RoundedRect, Shape, Stroke};
use vello_cpu::peniko::{Fill, ImageAlphaType};
use vello_cpu::{Pixmap, RasterizerSettings, RenderContext, Resources, TargetInit};

use crate::chrome::PixelRect;

/// Clamp a HiDPI display scale factor into `0.5..=4.0`, defaulting invalid values to `1.0`.
#[must_use]
pub(crate) fn clamp_scale_factor(scale_factor: f32) -> f32 {
    if !scale_factor.is_finite() || scale_factor <= 0.0 {
        1.0
    } else {
        scale_factor.clamp(0.5, 4.0)
    }
}

/// Scale a logical CSS pixel distance into rounded physical pixels.
#[must_use]
pub(crate) fn scale_u32(v: u32, scale: f32) -> u32 {
    (v as f32 * scale).round().max(0.0) as u32
}

/// Scale a floating-point logical distance or radius into physical pixels.
#[must_use]
pub(crate) fn scale_f64(v: f64, scale: f32) -> f64 {
    v * f64::from(scale)
}

/// Scale a logical [`PixelRect`] into physical pixels using edge rounding to avoid seams.
#[must_use]
pub(crate) fn scale_rect(r: PixelRect, scale: f32) -> PixelRect {
    let x0 = (r.x as f32 * scale).round().max(0.0) as u32;
    let y0 = (r.y as f32 * scale).round().max(0.0) as u32;
    let x1 = (r.x.saturating_add(r.width) as f32 * scale)
        .round()
        .max(0.0) as u32;
    let y1 = (r.y.saturating_add(r.height) as f32 * scale)
        .round()
        .max(0.0) as u32;
    PixelRect {
        x: x0,
        y: y0,
        width: x1.saturating_sub(x0),
        height: y1.saturating_sub(y0),
    }
}

const SHADOW_RGB: [u8; 3] = [0x00, 0x16, 0x22];
const SHADOW_BASE_ALPHA: f32 = 6.0 / 255.0;
const VEIL_RGB: [u8; 3] = [0x09, 0x14, 0x1e];
const VEIL_MAX_ALPHA: f32 = 0.36;
const PATH_TOLERANCE: f64 = 0.1;

/// Offscreen `vello_cpu` vector painter that alpha-blends rendered chrome layers into RGBA8.
pub(crate) struct VectorPainter {
    ctx: Option<RenderContext>,
    width: u16,
    height: u16,
    has_ops: bool,
}

impl VectorPainter {
    /// Construct a painter sized to `width x height` pixels.
    ///
    /// Dimensions outside `1..=u16::MAX` disable rendering without panicking.
    #[must_use]
    pub(crate) fn new(width: u32, height: u32) -> Self {
        let (Ok(w), Ok(h)) = (u16::try_from(width), u16::try_from(height)) else {
            return Self {
                ctx: None,
                width: 0,
                height: 0,
                has_ops: false,
            };
        };
        if w == 0 || h == 0 {
            return Self {
                ctx: None,
                width: 0,
                height: 0,
                has_ops: false,
            };
        }
        Self {
            ctx: Some(RenderContext::new(w, h)),
            width: w,
            height: h,
            has_ops: false,
        }
    }

    /// Apply a uniform HiDPI scale transform so subsequent logical-pixel ops rasterize sharply.
    pub(crate) fn set_scale(&mut self, scale: f32) {
        let s = clamp_scale_factor(scale);
        if (s - 1.0).abs() > f32::EPSILON
            && let Some(ctx) = self.ctx.as_mut()
        {
            ctx.set_transform(Affine::scale(f64::from(s)));
        }
    }

    /// Fill an axis-aligned rounded rectangle with `rgba`.
    pub(crate) fn fill_rounded_rect(&mut self, rect: PixelRect, radius: f64, rgba: [u8; 4]) {
        if rect.width == 0 || rect.height == 0 || rgba[3] == 0 {
            return;
        }
        let x0 = f64::from(rect.x);
        let y0 = f64::from(rect.y);
        let x1 = x0 + f64::from(rect.width);
        let y1 = y0 + f64::from(rect.height);
        self.fill_rounded_rect_f64(x0, y0, x1 - x0, y1 - y0, radius, rgba);
    }

    /// Fill a floating-point rounded rectangle with `rgba`.
    pub(crate) fn fill_rounded_rect_f64(
        &mut self,
        x: f64,
        y: f64,
        w: f64,
        h: f64,
        radius: f64,
        rgba: [u8; 4],
    ) {
        if w <= 0.0 || h <= 0.0 || rgba[3] == 0 {
            return;
        }
        let Some(ctx) = self.ctx.as_mut() else {
            return;
        };
        let r = radius.max(0.0).min(w * 0.5).min(h * 0.5);
        let shape = RoundedRect::from_rect(Rect::new(x, y, x + w, y + h), r);
        let path = shape.to_path(PATH_TOLERANCE);
        ctx.set_paint(to_alpha_color(rgba));
        ctx.fill_path(&path);
        self.has_ops = true;
    }

    /// Stroke the outline of an axis-aligned rounded rectangle.
    pub(crate) fn stroke_rounded_rect(
        &mut self,
        rect: PixelRect,
        radius: f64,
        stroke_w: f64,
        rgba: [u8; 4],
    ) {
        if rect.width == 0 || rect.height == 0 || stroke_w <= 0.0 || rgba[3] == 0 {
            return;
        }
        let Some(ctx) = self.ctx.as_mut() else {
            return;
        };
        let half = stroke_w * 0.5;
        let x0 = f64::from(rect.x) + half;
        let y0 = f64::from(rect.y) + half;
        let w = (f64::from(rect.width) - stroke_w).max(0.0);
        let h = (f64::from(rect.height) - stroke_w).max(0.0);
        let r = radius.max(0.0).min(w * 0.5).min(h * 0.5);
        let shape = RoundedRect::from_rect(Rect::new(x0, y0, x0 + w, y0 + h), r);
        let path = shape.to_path(PATH_TOLERANCE);
        ctx.set_paint(to_alpha_color(rgba));
        ctx.set_stroke(
            Stroke::new(stroke_w)
                .with_caps(Cap::Round)
                .with_join(Join::Round),
        );
        ctx.stroke_path(&path);
        self.has_ops = true;
    }

    /// Paint a 7-pass soft drop shadow stack behind a rounded surface.
    pub(crate) fn draw_shadow_stack(&mut self, rect: PixelRect, radius: f64, intensity: f32) {
        if rect.width == 0 || rect.height == 0 || !intensity.is_finite() || intensity <= 0.0 {
            return;
        }
        let alpha_f = (SHADOW_BASE_ALPHA * intensity.clamp(0.0, 4.0)).clamp(0.0, 1.0);
        let alpha = (alpha_f * 255.0).round().clamp(0.0, 255.0) as u8;
        if alpha == 0 {
            return;
        }
        let rgba = [SHADOW_RGB[0], SHADOW_RGB[1], SHADOW_RGB[2], alpha];
        let base_x = f64::from(rect.x);
        let base_y = f64::from(rect.y);
        let base_w = f64::from(rect.width);
        let base_h = f64::from(rect.height);
        for step in (1u8..=7).rev() {
            let j = f64::from(step);
            self.fill_rounded_rect_f64(
                base_x - j * 1.5,
                base_y - j * 0.7 + 4.0,
                base_w + j * 3.0,
                base_h + j * 2.2,
                radius.max(0.0) + j,
                rgba,
            );
        }
    }

    /// Fill a circle centered at `(cx, cy)` with radius `r`.
    pub(crate) fn fill_circle(&mut self, cx: f64, cy: f64, r: f64, rgba: [u8; 4]) {
        if r <= 0.0 || rgba[3] == 0 {
            return;
        }
        let Some(ctx) = self.ctx.as_mut() else {
            return;
        };
        let path = Circle::new((cx, cy), r).to_path(PATH_TOLERANCE);
        ctx.set_paint(to_alpha_color(rgba));
        ctx.fill_path(&path);
        self.has_ops = true;
    }

    /// Stroke a circle centered at `(cx, cy)` with radius `r`.
    pub(crate) fn stroke_circle(&mut self, cx: f64, cy: f64, r: f64, stroke_w: f64, rgba: [u8; 4]) {
        if r <= 0.0 || stroke_w <= 0.0 || rgba[3] == 0 {
            return;
        }
        let Some(ctx) = self.ctx.as_mut() else {
            return;
        };
        let path = Circle::new((cx, cy), r).to_path(PATH_TOLERANCE);
        ctx.set_paint(to_alpha_color(rgba));
        ctx.set_stroke(
            Stroke::new(stroke_w)
                .with_caps(Cap::Round)
                .with_join(Join::Round),
        );
        ctx.stroke_path(&path);
        self.has_ops = true;
    }

    /// Draw a translucent full-window backdrop veil (`#09141e` at `alpha * 0.36`).
    pub(crate) fn draw_backdrop_veil(&mut self, width: u32, height: u32, alpha: f32) {
        if width == 0 || height == 0 || !alpha.is_finite() || alpha <= 0.0 {
            return;
        }
        let a = ((alpha.clamp(0.0, 1.0) * VEIL_MAX_ALPHA) * 255.0)
            .round()
            .clamp(0.0, 255.0) as u8;
        if a == 0 {
            return;
        }
        self.fill_rounded_rect_f64(
            0.0,
            0.0,
            f64::from(width),
            f64::from(height),
            0.0,
            [VEIL_RGB[0], VEIL_RGB[1], VEIL_RGB[2], a],
        );
    }

    /// Stroke a `kurbo::BezPath` with round caps and round joins.
    pub(crate) fn stroke_path(&mut self, path: &BezPath, stroke_w: f64, rgba: [u8; 4]) {
        if stroke_w <= 0.0 || rgba[3] == 0 {
            return;
        }
        let Some(ctx) = self.ctx.as_mut() else {
            return;
        };
        ctx.set_paint(to_alpha_color(rgba));
        ctx.set_stroke(
            Stroke::new(stroke_w)
                .with_caps(Cap::Round)
                .with_join(Join::Round),
        );
        ctx.stroke_path(path);
        self.has_ops = true;
    }

    /// Fill a `kurbo::BezPath` using the requested fill rule.
    pub(crate) fn fill_path(&mut self, path: &BezPath, fill_rule: Fill, rgba: [u8; 4]) {
        if rgba[3] == 0 {
            return;
        }
        let Some(ctx) = self.ctx.as_mut() else {
            return;
        };
        ctx.set_paint(to_alpha_color(rgba));
        ctx.set_fill_rule(fill_rule);
        ctx.fill_path(path);
        ctx.set_fill_rule(Fill::NonZero);
        self.has_ops = true;
    }

    /// Rasterize recorded vector primitives into a standalone RGBA8 buffer.
    #[must_use]
    pub(crate) fn render_to_rgba(&mut self) -> Vec<u8> {
        let len = usize::from(self.width)
            .saturating_mul(usize::from(self.height))
            .saturating_mul(4);
        if !self.has_ops || len == 0 {
            return vec![0u8; len];
        }
        let Some(mut ctx) = self.ctx.take() else {
            return vec![0u8; len];
        };
        ctx.flush();
        let mut target = Pixmap::new(self.width, self.height);
        let mut resources = Resources::new();
        ctx.render_with(
            &mut target,
            &mut resources,
            RasterizerSettings {
                target_init: TargetInit::Clear(AlphaColor::TRANSPARENT),
                ..Default::default()
            },
        );
        target.take_rgba8(ImageAlphaType::Alpha)
    }

    /// Rasterize recorded vector primitives and alpha-blend them onto `dst`.
    pub(crate) fn render_into_rgba(&mut self, dst: &mut [u8], width: u32, height: u32) {
        if !self.has_ops {
            return;
        }
        let Some(mut ctx) = self.ctx.take() else {
            return;
        };
        ctx.flush();

        let mut target = Pixmap::new(self.width, self.height);
        let mut resources = Resources::new();
        ctx.render_with(
            &mut target,
            &mut resources,
            RasterizerSettings {
                target_init: TargetInit::Clear(AlphaColor::TRANSPARENT),
                ..Default::default()
            },
        );
        let src = target.take_rgba8(ImageAlphaType::Alpha);
        let copy_w = usize::from(self.width).min(width as usize);
        let copy_h = usize::from(self.height).min(height as usize);
        let src_stride = usize::from(self.width);
        let dst_stride = width as usize;

        for row in 0..copy_h {
            let src_row_base = row.saturating_mul(src_stride);
            let dst_row_base = row.saturating_mul(dst_stride);
            for col in 0..copy_w {
                let si = src_row_base.saturating_add(col).saturating_mul(4);
                let di = dst_row_base.saturating_add(col).saturating_mul(4);
                let (Some(si_end), Some(di_end)) = (si.checked_add(4), di.checked_add(4)) else {
                    continue;
                };
                if let (Some(sp), Some(dp)) = (src.get(si..si_end), dst.get_mut(di..di_end))
                    && sp[3] > 0
                {
                    blend_rgba_over(dp, [sp[0], sp[1], sp[2], sp[3]]);
                }
            }
        }
    }
}

fn to_alpha_color(rgba: [u8; 4]) -> AlphaColor<Srgb> {
    AlphaColor::<Srgb>::from_rgba8(rgba[0], rgba[1], rgba[2], rgba[3])
}

fn blend_rgba_over(dst: &mut [u8], src: [u8; 4]) {
    let sa = u32::from(src[3]);
    if sa == 255 {
        dst.copy_from_slice(&src);
        return;
    }
    let inv = 255u32.saturating_sub(sa);
    dst[0] = ((u32::from(src[0]) * sa + u32::from(dst[0]) * inv) / 255) as u8;
    dst[1] = ((u32::from(src[1]) * sa + u32::from(dst[1]) * inv) / 255) as u8;
    dst[2] = ((u32::from(src[2]) * sa + u32::from(dst[2]) * inv) / 255) as u8;
    dst[3] = (sa + (u32::from(dst[3]) * inv) / 255).min(255) as u8;
}

/// Linearly interpolate two RGBA8 colors by `t` in `[0.0, 1.0]`.
#[must_use]
pub(crate) fn lerp_rgba(a: [u8; 4], b: [u8; 4], t: f32) -> [u8; 4] {
    let k = if t.is_finite() {
        t.clamp(0.0, 1.0)
    } else {
        0.0
    };
    let mix = |x: u8, y: u8| -> u8 {
        let xf = f32::from(x);
        let yf = f32::from(y);
        (xf + (yf - xf) * k).round().clamp(0.0, 255.0) as u8
    };
    [
        mix(a[0], b[0]),
        mix(a[1], b[1]),
        mix(a[2], b[2]),
        mix(a[3], b[3]),
    ]
}

/// Fill an axis-aligned rectangle directly in an RGBA8 buffer without vector overhead.
pub(crate) fn fill_rect(buf: &mut [u8], cw: u32, ch: u32, rect: PixelRect, color: [u8; 4]) {
    let x0 = rect.x.min(cw);
    let y0 = rect.y.min(ch);
    let x1 = rect.x.saturating_add(rect.width).min(cw);
    let y1 = rect.y.saturating_add(rect.height).min(ch);
    if x0 >= x1 || y0 >= y1 {
        return;
    }
    let cw_usize = cw as usize;
    for y in y0..y1 {
        let row_start = (y as usize).saturating_mul(cw_usize);
        for x in x0..x1 {
            let idx = row_start.saturating_add(x as usize).saturating_mul(4);
            if let Some(dst) = buf.get_mut(idx..idx + 4) {
                dst.copy_from_slice(&color);
            }
        }
    }
}

/// Copy an RGBA8 web pane frame into `content`, clipping to canvas bounds.
pub(crate) fn blit_web_pane(
    dst: &mut [u8],
    cw: u32,
    ch: u32,
    content: PixelRect,
    src_w: u32,
    src_h: u32,
    src: &[u8],
) {
    let copy_w = src_w.min(content.width).min(cw.saturating_sub(content.x));
    let copy_h = src_h.min(content.height).min(ch.saturating_sub(content.y));
    if copy_w == 0 || copy_h == 0 {
        return;
    }
    let src_stride = (src_w as usize).saturating_mul(4);
    let dst_stride = (cw as usize).saturating_mul(4);
    let row_bytes = (copy_w as usize).saturating_mul(4);
    for row in 0..copy_h {
        let s_start = (row as usize).saturating_mul(src_stride);
        let s_end = s_start.saturating_add(row_bytes);
        let d_start = (content.y.saturating_add(row) as usize)
            .saturating_mul(dst_stride)
            .saturating_add((content.x as usize).saturating_mul(4));
        let d_end = d_start.saturating_add(row_bytes);
        if let (Some(src_row), Some(dst_row)) =
            (src.get(s_start..s_end), dst.get_mut(d_start..d_end))
        {
            dst_row.copy_from_slice(src_row);
        } else {
            break;
        }
    }
}

pub(crate) fn draw_split_dividers(
    buf: &mut [u8],
    cw: u32,
    ch: u32,
    content: PixelRect,
    panes: &[(u64, PixelRect)],
    divider: [u8; 4],
    thickness: u32,
) {
    if panes.len() <= 1 {
        return;
    }
    let c_right = content.x.saturating_add(content.width);
    let c_bottom = content.y.saturating_add(content.height);
    for (_, rect) in panes {
        let rx = rect.x.saturating_add(rect.width);
        if rx < c_right {
            fill_rect(
                buf,
                cw,
                ch,
                PixelRect {
                    x: rx.saturating_sub(thickness / 2),
                    y: rect.y,
                    width: thickness,
                    height: rect.height,
                },
                divider,
            );
        }
        let by = rect.y.saturating_add(rect.height);
        if by < c_bottom {
            fill_rect(
                buf,
                cw,
                ch,
                PixelRect {
                    x: rect.x,
                    y: by.saturating_sub(thickness / 2),
                    width: rect.width,
                    height: thickness,
                },
                divider,
            );
        }
    }
}
