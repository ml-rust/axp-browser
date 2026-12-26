//! Zero-allocation-framebuffer GPU SDF & icon recorder used by [`crate::shell::vector::VectorPainter`].

use crate::shell::icons::UiIcon;
use crate::shell::layout::PixelRect;

use super::draw_list::{SdfRectInstance, srgb_rgba_to_linear};

/// Monochrome UI icon recorded during a GPU SDF paint pass for `R8Unorm` atlas emission.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct RecordedIcon {
    /// Lucide icon identifier.
    pub(crate) icon: UiIcon,
    /// Center X in physical pixels.
    pub(crate) cx: f64,
    /// Center Y in physical pixels.
    pub(crate) cy: f64,
    /// Rendered icon square size in physical pixels.
    pub(crate) size: f64,
    /// Logical stroke width (scaled by `size / 24.0` during rasterization).
    pub(crate) stroke_w: f64,
    /// sRGB RGBA8 tint color.
    pub(crate) color: [u8; 4],
}

/// Multi-color Browsr brand logo recorded during a GPU SDF paint pass for `RgbaIconAtlas` emission.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct RecordedBrandLogo {
    /// Center X in physical pixels.
    pub(crate) cx: f64,
    /// Center Y in physical pixels.
    pub(crate) cy: f64,
    /// Rendered logo square size in physical pixels.
    pub(crate) size: f64,
}

/// GPU SDF primitive recorder embedded in `VectorPainter` when rendering live frames.
#[derive(Debug, Default)]
pub(crate) struct SdfRecorder {
    scale: f32,
    clip_rect: [f32; 4],
    rects: Vec<SdfRectInstance>,
    icons: Vec<RecordedIcon>,
    logos: Vec<RecordedBrandLogo>,
}

impl SdfRecorder {
    /// Construct an empty GPU SDF recorder with uniform coordinate `scale`.
    #[must_use]
    pub(crate) fn new(scale: f32) -> Self {
        Self {
            scale: if scale.is_finite() && scale > 0.0 {
                scale.clamp(0.5, 4.0)
            } else {
                1.0
            },
            clip_rect: [0.0; 4],
            rects: Vec::new(),
            icons: Vec::new(),
            logos: Vec::new(),
        }
    }

    /// Set a physical-pixel scissor clip rectangle applied to recorded primitives.
    #[allow(dead_code)]
    pub(crate) fn set_clip_rect(&mut self, clip_rect: [f32; 4]) {
        self.clip_rect = clip_rect;
    }

    /// Return the physical-pixel scissor clip rectangle (`[0.0; 4]` = unclipped).
    #[must_use]
    pub(crate) const fn clip_rect(&self) -> [f32; 4] {
        self.clip_rect
    }

    /// Update the uniform coordinate scale applied to subsequent recorded primitives.
    pub(crate) fn set_scale(&mut self, scale: f32) {
        if scale.is_finite() && scale > 0.0 {
            self.scale = scale.clamp(0.5, 4.0);
        }
    }

    /// Consume this recorder and return its `(sdf_rects, icons, logos)` in physical pixel coordinates.
    #[must_use]
    pub(crate) fn into_parts(
        self,
    ) -> (
        Vec<SdfRectInstance>,
        Vec<RecordedIcon>,
        Vec<RecordedBrandLogo>,
    ) {
        (self.rects, self.icons, self.logos)
    }

    /// Record a filled rounded rectangle with uniform corner radius.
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
        let s = f64::from(self.scale);
        let rect = [
            (x * s) as f32,
            (y * s) as f32,
            (w * s) as f32,
            (h * s) as f32,
        ];
        let r = (radius.max(0.0) * s) as f32;
        self.rects.push(
            SdfRectInstance::rounded_rect(rect, r, srgb_rgba_to_linear(rgba))
                .with_clip(self.clip_rect),
        );
    }

    /// Record a filled rounded rectangle with independent corner radii `(tl, tr, br, bl)`.
    pub(crate) fn fill_rounded_rect_radii(
        &mut self,
        rect: PixelRect,
        radii: (f64, f64, f64, f64),
        rgba: [u8; 4],
    ) {
        if rect.width == 0 || rect.height == 0 || rgba[3] == 0 {
            return;
        }
        let s = self.scale;
        let inst = SdfRectInstance {
            rect: [
                rect.x as f32 * s,
                rect.y as f32 * s,
                rect.width as f32 * s,
                rect.height as f32 * s,
            ],
            radii: [
                (radii.0.max(0.0) as f32) * s,
                (radii.1.max(0.0) as f32) * s,
                (radii.2.max(0.0) as f32) * s,
                (radii.3.max(0.0) as f32) * s,
            ],
            fill_color: srgb_rgba_to_linear(rgba),
            border_color: [0.0; 4],
            clip_rect: self.clip_rect,
            params: [0.0; 4],
        };
        self.rects.push(inst);
    }

    /// Record an analytical AA inner border stroke around a rounded rectangle.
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
        let s = self.scale;
        let inst = SdfRectInstance::rounded_rect(
            [
                rect.x as f32 * s,
                rect.y as f32 * s,
                rect.width as f32 * s,
                rect.height as f32 * s,
            ],
            (radius.max(0.0) as f32) * s,
            [0.0; 4],
        )
        .with_border((stroke_w as f32) * s, srgb_rgba_to_linear(rgba))
        .with_clip(self.clip_rect);
        self.rects.push(inst);
    }

    /// Record an analytical elevation drop shadow behind `rect`.
    pub(crate) fn draw_shadow_layer(
        &mut self,
        rect: PixelRect,
        radius: f64,
        y_offset: f64,
        blur: f64,
        rgba: [u8; 4],
    ) {
        if rect.width == 0 || rect.height == 0 || rgba[3] == 0 {
            return;
        }
        let s = self.scale;
        let inst = SdfRectInstance::rounded_rect(
            [
                rect.x as f32 * s,
                rect.y as f32 * s,
                rect.width as f32 * s,
                rect.height as f32 * s,
            ],
            (radius.max(0.0) as f32) * s,
            srgb_rgba_to_linear(rgba),
        )
        .with_shadow((blur as f32) * s, 0.0, (y_offset as f32) * s)
        .with_clip(self.clip_rect);
        self.rects.push(inst);
    }

    /// Record a filled circle as an SDF rounded rectangle with `radius = r`.
    pub(crate) fn fill_circle(&mut self, cx: f64, cy: f64, r: f64, rgba: [u8; 4]) {
        if r <= 0.0 || rgba[3] == 0 {
            return;
        }
        self.fill_rounded_rect_f64(cx - r, cy - r, r * 2.0, r * 2.0, r, rgba);
    }

    /// Record a stroked circle as an SDF rounded-rect border with `radius = r`.
    pub(crate) fn stroke_circle(&mut self, cx: f64, cy: f64, r: f64, stroke_w: f64, rgba: [u8; 4]) {
        if r <= 0.0 || stroke_w <= 0.0 || rgba[3] == 0 {
            return;
        }
        let s = self.scale;
        let inst = SdfRectInstance::rounded_rect(
            [
                ((cx - r) as f32) * s,
                ((cy - r) as f32) * s,
                ((r * 2.0) as f32) * s,
                ((r * 2.0) as f32) * s,
            ],
            (r as f32) * s,
            [0.0; 4],
        )
        .with_border((stroke_w as f32) * s, srgb_rgba_to_linear(rgba))
        .with_clip(self.clip_rect);
        self.rects.push(inst);
    }

    /// Record a Lucide monochrome UI icon for `R8Unorm` atlas emission.
    pub(crate) fn record_icon(
        &mut self,
        icon: UiIcon,
        cx: f64,
        cy: f64,
        size: f64,
        stroke_w: f64,
        color: [u8; 4],
    ) {
        if size <= 0.0 || stroke_w <= 0.0 || color[3] == 0 {
            return;
        }
        let s = f64::from(self.scale);
        self.icons.push(RecordedIcon {
            icon,
            cx: cx * s,
            cy: cy * s,
            size: size * s,
            stroke_w,
            color,
        });
    }

    /// Record the multi-color Browsr brand logo for `RgbaIconAtlas` emission.
    pub(crate) fn record_brand_logo(&mut self, cx: f64, cy: f64, size: f64) {
        if size <= 0.0 || !size.is_finite() {
            return;
        }
        let s = f64::from(self.scale);
        self.logos.push(RecordedBrandLogo {
            cx: cx * s,
            cy: cy * s,
            size: size * s,
        });
    }
}
