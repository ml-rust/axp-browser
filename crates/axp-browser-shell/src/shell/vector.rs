//! Vector chrome painter wrapping `vello_cpu::RenderContext` (`u8_pipeline`).

use vello_cpu::color::{AlphaColor, Srgb};
use vello_cpu::kurbo::{Affine, BezPath, Cap, Circle, Join, Rect, RoundedRect, Shape, Stroke};
use vello_cpu::peniko::{Fill, Gradient, ImageAlphaType};
use vello_cpu::{Pixmap, RasterizerSettings, RenderContext, Resources, TargetInit};

use crate::gpu::sdf::SdfRecorder;
use crate::shell::icons::UiIcon;
use crate::shell::layout::PixelRect;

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

const SHADOW_RGB: [u8; 3] = [0x00, 0x09, 0x13];
const VEIL_RGB: [u8; 3] = [0x09, 0x14, 0x1e];
const VEIL_MAX_ALPHA: f32 = 0.36;
const PATH_TOLERANCE: f64 = 0.1;
/// Cosine and sine of CSS `140deg` gradient axis `(sin(140°), -cos(140°))`.
const GRAD_140_DX: f64 = 0.642_787_609_686_539_4;
const GRAD_140_DY: f64 = 0.766_044_443_118_978;

/// Parameters for one analytical Gaussian rounded-rectangle shadow pass.
struct ShadowLayer {
    y_offset: f64,
    blur: f64,
    peak_alpha: f32,
    max_alpha: u8,
}

const OVERLAY_AMBIENT_SHADOW: ShadowLayer = ShadowLayer {
    y_offset: 8.0,
    blur: 24.0,
    peak_alpha: 18.0 / 255.0,
    max_alpha: 96,
};

const OVERLAY_KEY_SHADOW: ShadowLayer = ShadowLayer {
    y_offset: 1.5,
    blur: 4.0,
    peak_alpha: 10.0 / 255.0,
    max_alpha: 48,
};

/// Offscreen `vello_cpu` vector painter that alpha-blends rendered chrome layers into RGBA8,
/// or records directly into GPU [`SdfRectInstance`] + icon lists when in SDF recorder mode.
pub(crate) struct VectorPainter {
    ctx: Option<RenderContext>,
    sdf: Option<SdfRecorder>,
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
                sdf: None,
                width: 0,
                height: 0,
                has_ops: false,
            };
        };
        if w == 0 || h == 0 {
            return Self {
                ctx: None,
                sdf: None,
                width: 0,
                height: 0,
                has_ops: false,
            };
        }
        Self {
            ctx: Some(RenderContext::new(w, h)),
            sdf: None,
            width: w,
            height: h,
            has_ops: false,
        }
    }

    /// Construct a zero-framebuffer GPU SDF recorder scaling logical coords by `scale`.
    #[must_use]
    pub(crate) fn new_sdf_recorder(scale: f32) -> Self {
        Self {
            ctx: None,
            sdf: Some(SdfRecorder::new(scale)),
            width: 0,
            height: 0,
            has_ops: false,
        }
    }

    /// Consume this painter and return its GPU [`SdfRecorder`], when in SDF recorder mode.
    #[must_use]
    pub(crate) fn into_sdf_recorder(self) -> Option<SdfRecorder> {
        self.sdf
    }

    /// Record the multi-color Browsr brand logo directly into the GPU SDF recorder when active.
    pub(crate) fn record_brand_logo(&mut self, cx: f64, cy: f64, size: f64) -> bool {
        if let Some(rec) = self.sdf.as_mut() {
            rec.record_brand_logo(cx, cy, size);
            self.has_ops = true;
            return true;
        }
        false
    }

    /// Record a monochrome Lucide icon directly into the GPU SDF recorder when active.
    pub(crate) fn record_icon(
        &mut self,
        icon: UiIcon,
        cx: f64,
        cy: f64,
        size: f64,
        stroke_w: f64,
        color: [u8; 4],
    ) -> bool {
        if let Some(rec) = self.sdf.as_mut() {
            rec.record_icon(icon, cx, cy, size, stroke_w, color);
            self.has_ops = true;
            return true;
        }
        false
    }

    /// Apply a uniform HiDPI scale transform so subsequent logical-pixel ops rasterize sharply.
    pub(crate) fn set_scale(&mut self, scale: f32) {
        if let Some(rec) = self.sdf.as_mut() {
            rec.set_scale(scale);
            return;
        }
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
        if let Some(rec) = self.sdf.as_mut() {
            rec.fill_rounded_rect_f64(x, y, w, h, radius, rgba);
            self.has_ops = true;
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

    /// Fill an axis-aligned rectangle with independent corner radii `(tl, tr, br, bl)`.
    pub(crate) fn fill_rounded_rect_radii(
        &mut self,
        rect: PixelRect,
        radii: (f64, f64, f64, f64),
        rgba: [u8; 4],
    ) {
        if rect.width == 0 || rect.height == 0 || rgba[3] == 0 {
            return;
        }
        if let Some(rec) = self.sdf.as_mut() {
            rec.fill_rounded_rect_radii(rect, radii, rgba);
            self.has_ops = true;
            return;
        }
        let Some(ctx) = self.ctx.as_mut() else {
            return;
        };
        let x0 = f64::from(rect.x);
        let y0 = f64::from(rect.y);
        let w = f64::from(rect.width);
        let h = f64::from(rect.height);
        let max_r = (w * 0.5).min(h * 0.5);
        let clamp = |r: f64| r.max(0.0).min(max_r);
        let shape = RoundedRect::new(
            x0,
            y0,
            x0 + w,
            y0 + h,
            (
                clamp(radii.0),
                clamp(radii.1),
                clamp(radii.2),
                clamp(radii.3),
            ),
        );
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
        if let Some(rec) = self.sdf.as_mut() {
            rec.stroke_rounded_rect(rect, radius, stroke_w, rgba);
            self.has_ops = true;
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
        let r = (radius - half).max(0.0).min(w * 0.5).min(h * 0.5);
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

    /// Fill an axis-aligned rectangle with a solid or translucent RGBA8 color.
    pub(crate) fn fill_rect_alpha(&mut self, rect: PixelRect, color: [u8; 4]) {
        self.fill_rounded_rect(rect, 0.0, color);
    }

    /// Fill an axis-aligned rounded rectangle with a diagonal (`140deg`) linear gradient.
    pub(crate) fn fill_linear_gradient_rect(
        &mut self,
        rect: PixelRect,
        radius: f64,
        top_left: [u8; 4],
        bottom_right: [u8; 4],
    ) {
        if rect.width == 0 || rect.height == 0 || (top_left[3] == 0 && bottom_right[3] == 0) {
            return;
        }
        if let Some(rec) = self.sdf.as_mut() {
            let mid = lerp_rgba(top_left, bottom_right, 0.5);
            rec.fill_rounded_rect_f64(
                f64::from(rect.x),
                f64::from(rect.y),
                f64::from(rect.width),
                f64::from(rect.height),
                radius,
                mid,
            );
            self.has_ops = true;
            return;
        }
        let x0 = f64::from(rect.x);
        let y0 = f64::from(rect.y);
        let w = f64::from(rect.width);
        let h = f64::from(rect.height);
        let hw = w * 0.5;
        let hh = h * 0.5;
        let cx = x0 + hw;
        let cy = y0 + hh;
        let half_proj = hw * GRAD_140_DX + hh * GRAD_140_DY;
        let start = (cx - GRAD_140_DX * half_proj, cy - GRAD_140_DY * half_proj);
        let end = (cx + GRAD_140_DX * half_proj, cy + GRAD_140_DY * half_proj);
        let stops = [
            (0.0_f32, to_alpha_color(top_left)),
            (1.0_f32, to_alpha_color(bottom_right)),
        ];
        let gradient = Gradient::new_linear(start, end).with_stops(stops.as_slice());
        let r = radius.max(0.0).min(hw).min(hh);
        let path =
            RoundedRect::from_rect(Rect::new(x0, y0, x0 + w, y0 + h), r).to_path(PATH_TOLERANCE);
        self.fill_path_gradient(&path, Fill::NonZero, gradient);
    }

    /// Paint a silky two-stop elevation shadow matching `--shadow-overlay`
    /// (`0 12px 28px` ambient + `0 2px 6px` key) using quadratic alpha falloff.
    pub(crate) fn draw_shadow_stack(&mut self, rect: PixelRect, radius: f64, intensity: f32) {
        self.draw_shadow_layer(rect, radius, intensity, OVERLAY_AMBIENT_SHADOW);
        self.draw_shadow_layer(rect, radius, intensity, OVERLAY_KEY_SHADOW);
    }

    fn draw_shadow_layer(
        &mut self,
        rect: PixelRect,
        radius: f64,
        intensity: f32,
        layer: ShadowLayer,
    ) {
        if rect.width == 0 || rect.height == 0 || !intensity.is_finite() || intensity <= 0.0 {
            return;
        }
        let alpha = (layer.peak_alpha * intensity.clamp(0.0, 2.5) * 255.0)
            .round()
            .clamp(0.0, f32::from(layer.max_alpha)) as u8;
        if alpha == 0 {
            return;
        }
        if let Some(rec) = self.sdf.as_mut() {
            rec.draw_shadow_layer(
                rect,
                radius,
                layer.y_offset,
                layer.blur,
                [SHADOW_RGB[0], SHADOW_RGB[1], SHADOW_RGB[2], alpha],
            );
            self.has_ops = true;
            return;
        }
        let Some(ctx) = self.ctx.as_mut() else {
            return;
        };
        let x0 = f64::from(rect.x);
        let y0 = f64::from(rect.y) + layer.y_offset;
        let x1 = x0 + f64::from(rect.width);
        let y1 = y0 + f64::from(rect.height);
        let shadow_rect = Rect::new(x0, y0, x1, y1);
        let r = radius
            .max(0.0)
            .min(f64::from(rect.width) * 0.5)
            .min(f64::from(rect.height) * 0.5) as f32;
        let std_dev = (layer.blur * 0.5).max(0.5) as f32;
        ctx.set_paint(to_alpha_color([
            SHADOW_RGB[0],
            SHADOW_RGB[1],
            SHADOW_RGB[2],
            alpha,
        ]));
        ctx.fill_blurred_rounded_rect(&shadow_rect, r, std_dev);
        self.has_ops = true;
    }

    /// Fill a circle centered at `(cx, cy)` with radius `r`.
    pub(crate) fn fill_circle(&mut self, cx: f64, cy: f64, r: f64, rgba: [u8; 4]) {
        if r <= 0.0 || rgba[3] == 0 {
            return;
        }
        if let Some(rec) = self.sdf.as_mut() {
            rec.fill_circle(cx, cy, r, rgba);
            self.has_ops = true;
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
        if let Some(rec) = self.sdf.as_mut() {
            rec.stroke_circle(cx, cy, r, stroke_w, rgba);
            self.has_ops = true;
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

    /// Draw a translucent backdrop veil scoped to `rect` using the caller-supplied RGBA8 `color`.
    pub(crate) fn draw_backdrop_veil_rect(&mut self, rect: PixelRect, color: [u8; 4]) {
        self.fill_rect_alpha(rect, color);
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
        self.draw_backdrop_veil_rect(
            PixelRect {
                x: 0,
                y: 0,
                width,
                height,
            },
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

    /// Fill a `kurbo::BezPath` with a `vello_cpu::peniko::Gradient` (linear, radial, or sweep).
    pub(crate) fn fill_path_gradient(
        &mut self,
        path: &BezPath,
        fill_rule: Fill,
        gradient: Gradient,
    ) {
        let Some(ctx) = self.ctx.as_mut() else {
            return;
        };
        ctx.set_paint(gradient);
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

/// Apply an `O(W * H)` 3-pass separable box blur to an RGBA8 buffer in place.
///
/// Uses clamped edge sampling and integer accumulators with `radius_px` clamped to `1..=32`.
pub(crate) fn blur_rgba_backdrop(buf: &mut [u8], width: u32, height: u32, radius_px: u32) {
    if width == 0 || height == 0 {
        return;
    }
    let Some(pixel_count) = (width as usize).checked_mul(height as usize) else {
        return;
    };
    let Some(byte_len) = pixel_count.checked_mul(4) else {
        return;
    };
    let Some(active) = buf.get_mut(..byte_len) else {
        return;
    };
    let radius = radius_px.clamp(1, 32) as usize;
    let w = width as usize;
    let h = height as usize;
    let mut scratch = vec![0u8; byte_len];
    for _ in 0..3 {
        box_blur_h(active, &mut scratch, w, h, radius);
        box_blur_v(&scratch, active, w, h, radius);
    }
}

fn read_rgba_u32(src: &[u8], offset: usize) -> [u32; 4] {
    let Some(end) = offset.checked_add(4) else {
        return [0; 4];
    };
    let Some(p) = src.get(offset..end) else {
        return [0; 4];
    };
    [
        u32::from(p[0]),
        u32::from(p[1]),
        u32::from(p[2]),
        u32::from(p[3]),
    ]
}

fn write_avg_rgba(dst: &mut [u8], offset: usize, acc: [u32; 4], win: u32, half: u32) {
    let Some(end) = offset.checked_add(4) else {
        return;
    };
    let Some(p) = dst.get_mut(offset..end) else {
        return;
    };
    p[0] = ((acc[0] + half) / win) as u8;
    p[1] = ((acc[1] + half) / win) as u8;
    p[2] = ((acc[2] + half) / win) as u8;
    p[3] = ((acc[3] + half) / win) as u8;
}

fn box_blur_h(src: &[u8], dst: &mut [u8], w: usize, h: usize, r: usize) {
    let win = (r * 2 + 1) as u32;
    let half = win / 2;
    let r_i = r as isize;
    let max_x = w.saturating_sub(1) as isize;
    let row_bytes = w.saturating_mul(4);

    for y in 0..h {
        let row_off = y.saturating_mul(row_bytes);
        let mut acc = [0u32; 4];
        for k in -r_i..=r_i {
            let sx = k.clamp(0, max_x) as usize;
            let px = read_rgba_u32(src, row_off + sx * 4);
            for c in 0..4 {
                acc[c] += px[c];
            }
        }
        for x in 0..w {
            write_avg_rgba(dst, row_off + x * 4, acc, win, half);
            let out_x = (x as isize - r_i).clamp(0, max_x) as usize;
            let in_x = (x as isize + r_i + 1).clamp(0, max_x) as usize;
            let p_out = read_rgba_u32(src, row_off + out_x * 4);
            let p_in = read_rgba_u32(src, row_off + in_x * 4);
            for c in 0..4 {
                acc[c] = acc[c] + p_in[c] - p_out[c];
            }
        }
    }
}

fn box_blur_v(src: &[u8], dst: &mut [u8], w: usize, h: usize, r: usize) {
    let win = (r * 2 + 1) as u32;
    let half = win / 2;
    let r_i = r as isize;
    let max_y = h.saturating_sub(1) as isize;
    let stride = w.saturating_mul(4);

    for x in 0..w {
        let col_off = x.saturating_mul(4);
        let mut acc = [0u32; 4];
        for k in -r_i..=r_i {
            let sy = k.clamp(0, max_y) as usize;
            let px = read_rgba_u32(src, sy * stride + col_off);
            for c in 0..4 {
                acc[c] += px[c];
            }
        }
        for y in 0..h {
            write_avg_rgba(dst, y * stride + col_off, acc, win, half);
            let out_y = (y as isize - r_i).clamp(0, max_y) as usize;
            let in_y = (y as isize + r_i + 1).clamp(0, max_y) as usize;
            let p_out = read_rgba_u32(src, out_y * stride + col_off);
            let p_in = read_rgba_u32(src, in_y * stride + col_off);
            for c in 0..4 {
                acc[c] = acc[c] + p_in[c] - p_out[c];
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::blur_rgba_backdrop;

    #[test]
    fn blur_rgba_backdrop_softens_edge_and_handles_small_buffers() {
        let mut empty = [];
        blur_rgba_backdrop(&mut empty, 0, 0, 5);
        blur_rgba_backdrop(&mut empty, 4, 4, 5);

        let mut single = [10u8, 20, 30, 255];
        blur_rgba_backdrop(&mut single, 1, 1, 10);
        assert_eq!(single, [10, 20, 30, 255]);

        let (w, h) = (32u32, 16u32);
        let mut img = vec![0u8; (w * h * 4) as usize];
        for y in 0..h {
            for x in 0..w {
                let off = ((y * w + x) * 4) as usize;
                let v = if x < w / 2 { 0u8 } else { 255u8 };
                img[off..off + 4].copy_from_slice(&[v, v, v, 255]);
            }
        }

        blur_rgba_backdrop(&mut img, w, h, 4);

        let mid_y = (h / 2) as usize;
        let row = mid_y * (w as usize) * 4;
        let left_edge = img[row + 15 * 4];
        let right_edge = img[row + 16 * 4];
        let far_left = img[row];
        let far_right = img[row + 31 * 4];

        assert!(left_edge > 40 && left_edge < 215, "left_edge={left_edge}");
        assert!(
            right_edge > 40 && right_edge < 215,
            "right_edge={right_edge}"
        );
        assert!(left_edge < right_edge);
        assert!(far_left < left_edge);
        assert!(far_right > right_edge);
        assert_eq!(img[row + 15 * 4 + 3], 255);
    }
}
