//! `vello_cpu` software paint backend with rounded boxes, images, glyphs, and redaction.

use std::sync::Arc;

use skrifa::FontRef;
use vello_cpu::color::{AlphaColor, Srgb};
use vello_cpu::kurbo::{Affine, BezPath, Rect as KRect, RoundedRect, Shape, Stroke};
use vello_cpu::peniko::{Extend, ImageAlphaType, ImageQuality, ImageSampler};
use vello_cpu::{
    Image, ImageSource, PixelMetadata, Pixmap, RasterizerSettings, RenderContext, Resources,
    TargetInit,
};

use crate::css::{Color, StyleMap};
use crate::dom::{NodeKind, SlabDom};
use crate::error::CoreEngineError;
use crate::images::{DecodedImage, DecodedImageCache};
use crate::layout::{LayoutBox, LayoutTree, Viewport};

use super::glyphs::{append_text_run, scaled_ascent};

/// Maximum pixel width or height permitted for a software capture buffer.
pub const MAX_CAPTURE_DIM: u32 = 4_096;

/// Maximum byte size permitted for a software capture RGBA8 buffer (`64 MiB`).
pub const MAX_CAPTURE_BYTES: usize = 64 * 1024 * 1024;

const REDACT_RGBA: [u8; 4] = [0x18, 0x18, 0x18, 0xFF];
const DEFAULT_TEXT_COLOR: Color = Color {
    r: 0,
    g: 0,
    b: 0,
    a: 255,
};

/// Optional external resources supplied to the software paint backend.
#[derive(Default)]
pub struct PaintContext<'a> {
    /// Raw TrueType/OpenType font bytes (for example from a `SharedFontSlab`).
    pub font_bytes: Option<&'a [u8]>,
    /// Optional cache of decoded RGBA8 images keyed by `<img>` `src` attribute.
    pub images: Option<&'a DecodedImageCache>,
}

/// Rendered RGBA8 frame produced by [`render_rgba_with_resources`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RasterFrame {
    /// Frame width in pixels.
    pub width: u32,
    /// Frame height in pixels.
    pub height: u32,
    /// Packed unpremultiplied RGBA8 pixels (`width * height * 4`).
    pub rgba: Vec<u8>,
}

/// Render `layout` over `dom` using `vello_cpu` and optional font/image resources.
///
/// Enforces [`MAX_CAPTURE_DIM`] and [`MAX_CAPTURE_BYTES`] before allocating any render buffer.
/// Sensitive controls (`type="password"`, `autocomplete="cc-*"`, `[data-axp-sensitive]`,
/// `-webkit-text-security`) are always overpainted with opaque `[0x18, 0x18, 0x18, 0xFF]`.
pub fn render_rgba_with_resources(
    dom: &SlabDom,
    layout: &LayoutTree,
    _styles: &StyleMap,
    paint_ctx: &PaintContext<'_>,
    max_width: u32,
    max_height: u32,
) -> Result<RasterFrame, CoreEngineError> {
    let (width, height) = checked_target_dims(max_width, max_height)?;
    let font = match paint_ctx.font_bytes {
        Some(bytes) => FontRef::new(bytes).ok(),
        None => None,
    };
    let rgba = render_scene(
        layout.boxes(),
        layout.viewport(),
        Some(dom),
        font.as_ref(),
        paint_ctx.images,
        width,
        height,
    )?;
    Ok(RasterFrame {
        width,
        height,
        rgba,
    })
}

/// Render `boxes` within `viewport` into a bounded RGBA8 buffer.
///
/// Caps dimensions at [`MAX_CAPTURE_DIM`] and total allocation at [`MAX_CAPTURE_BYTES`].
/// Returns `(0, 0, Vec::new())` when dimensions are zero or exceed the byte cap.
pub(crate) fn render_boxes_rgba(
    boxes: &[LayoutBox],
    viewport: Viewport,
    max_width: u32,
    max_height: u32,
) -> (u32, u32, Vec<u8>) {
    let width = max_width.min(MAX_CAPTURE_DIM);
    let height = max_height.min(MAX_CAPTURE_DIM);
    if checked_byte_len(width, height).is_err() {
        return (0, 0, Vec::new());
    }
    match render_scene(boxes, viewport, None, None, None, width, height) {
        Ok(rgba) => (width, height, rgba),
        Err(_) => (0, 0, Vec::new()),
    }
}

fn checked_target_dims(max_width: u32, max_height: u32) -> Result<(u32, u32), CoreEngineError> {
    let width = max_width.min(MAX_CAPTURE_DIM);
    let height = max_height.min(MAX_CAPTURE_DIM);
    checked_byte_len(width, height)?;
    Ok((width, height))
}

fn checked_byte_len(width: u32, height: u32) -> Result<usize, CoreEngineError> {
    if width == 0 || height == 0 {
        return Err(CoreEngineError::Paint(format!(
            "raster dimension is zero ({width}x{height})"
        )));
    }
    let byte_len = (width as usize)
        .checked_mul(height as usize)
        .and_then(|px| px.checked_mul(4))
        .ok_or_else(|| CoreEngineError::Paint("raster buffer byte size overflow".to_owned()))?;
    if byte_len > MAX_CAPTURE_BYTES {
        return Err(CoreEngineError::Paint(format!(
            "raster buffer ({byte_len} bytes) exceeds MAX_CAPTURE_BYTES ({MAX_CAPTURE_BYTES})"
        )));
    }
    Ok(byte_len)
}

fn render_scene(
    boxes: &[LayoutBox],
    viewport: Viewport,
    dom: Option<&SlabDom>,
    font: Option<&FontRef<'_>>,
    images: Option<&DecodedImageCache>,
    width: u32,
    height: u32,
) -> Result<Vec<u8>, CoreEngineError> {
    let w_u16 = u16::try_from(width)
        .map_err(|_| CoreEngineError::Paint(format!("width {width} exceeds u16::MAX")))?;
    let h_u16 = u16::try_from(height)
        .map_err(|_| CoreEngineError::Paint(format!("height {height} exceeds u16::MAX")))?;

    let mut ctx = RenderContext::new(w_u16, h_u16);
    let sx = width as f32 / viewport.width.max(1.0);
    let sy = height as f32 / viewport.height.max(1.0);
    let scale_min = sx.min(sy).max(0.01);
    let mut redact_rects: Vec<KRect> = Vec::new();

    for b in boxes {
        if !b.visible {
            continue;
        }
        let Some(rect) = project_box_rect(b, viewport, sx, sy, width, height) else {
            continue;
        };
        if b.is_sensitive {
            redact_rects.push(rect);
            continue;
        }
        let pushed_clip = if b.clip_rect.is_some() {
            ctx.push_clip_rect(&rect);
            true
        } else {
            false
        };
        paint_single_box(&mut ctx, b, rect, scale_min, dom, font, images);
        if pushed_clip {
            ctx.pop_clip();
        }
    }

    if !redact_rects.is_empty() {
        let redact_color =
            AlphaColor::<Srgb>::from_rgba8(REDACT_RGBA[0], REDACT_RGBA[1], REDACT_RGBA[2], 255);
        ctx.set_paint(redact_color);
        for rect in redact_rects {
            ctx.fill_rect(&rect);
        }
    }

    ctx.flush();
    let mut target = Pixmap::new(w_u16, h_u16);
    let mut resources = Resources::new();
    ctx.render_with(
        &mut target,
        &mut resources,
        RasterizerSettings {
            target_init: TargetInit::Clear(AlphaColor::WHITE),
            ..Default::default()
        },
    );
    Ok(target.take_rgba8(ImageAlphaType::Alpha))
}

fn paint_single_box(
    ctx: &mut RenderContext,
    b: &LayoutBox,
    rect: KRect,
    scale_min: f32,
    dom: Option<&SlabDom>,
    font: Option<&FontRef<'_>>,
    images: Option<&DecodedImageCache>,
) {
    let radius = if b.border_radius.is_finite() {
        f64::from(b.border_radius.max(0.0) * scale_min).min(0.5 * rect.width().min(rect.height()))
    } else {
        0.0
    };

    if let Some(bg) = b.background
        && let Some(paint) = color_with_opacity(bg, b.opacity)
    {
        ctx.set_paint(paint);
        fill_rect_or_rounded(ctx, rect, radius);
    }

    if let (Some(dom), Some(images)) = (dom, images)
        && let Some(slot) = dom.get(b.slot_index)
        && slot.tag().is_some_and(|t| t.eq_ignore_ascii_case("img"))
        && let Some(src) = slot.attr("src")
        && let Some(decoded) = images.peek(src)
    {
        draw_decoded_image(ctx, &decoded, rect, b.opacity);
    }

    if b.border_width.is_finite()
        && b.border_width > 0.0
        && let Some(bc) = b.border_color
        && let Some(paint) = color_with_opacity(bc, b.opacity)
    {
        let max_bw = 0.5 * rect.width().min(rect.height());
        let bw = f64::from((b.border_width * scale_min).max(1.0)).min(max_bw);
        let inset = 0.5 * bw;
        let stroke_rect = rect.inset(-inset);
        if stroke_rect.width() > 0.0 && stroke_rect.height() > 0.0 {
            ctx.set_stroke(Stroke::new(bw));
            ctx.set_paint(paint);
            let inner_radius = (radius - inset).max(0.0);
            stroke_rect_or_rounded(ctx, stroke_rect, inner_radius);
        }
    }

    if b.is_text
        && let (Some(dom), Some(font)) = (dom, font)
        && let Some(slot) = dom.get(b.slot_index)
        && let NodeKind::Text(ref text) = slot.kind
        && !text.trim().is_empty()
    {
        let fg = b.color.unwrap_or(DEFAULT_TEXT_COLOR);
        if let Some(paint) = color_with_opacity(fg, b.opacity) {
            let font_px = (b.font_size.max(6.0) * scale_min).min(256.0);
            let ascent = scaled_ascent(font, font_px).min(rect.height());
            let mut path = BezPath::new();
            if append_text_run(
                font,
                text,
                font_px,
                rect.x0,
                rect.y0 + ascent,
                rect.x1,
                &mut path,
            ) {
                ctx.set_paint(paint);
                ctx.fill_path(&path);
            }
        }
    }
}

fn fill_rect_or_rounded(ctx: &mut RenderContext, rect: KRect, radius: f64) {
    if radius > 0.01 {
        let rrect = RoundedRect::from_rect(rect, radius);
        ctx.fill_path(&rrect.to_path(0.1));
    } else {
        ctx.fill_rect(&rect);
    }
}

fn stroke_rect_or_rounded(ctx: &mut RenderContext, rect: KRect, radius: f64) {
    if radius > 0.01 {
        let rrect = RoundedRect::from_rect(rect, radius);
        ctx.stroke_path(&rrect.to_path(0.1));
    } else {
        ctx.stroke_rect(&rect);
    }
}

fn draw_decoded_image(ctx: &mut RenderContext, img: &DecodedImage, dst: KRect, opacity: f32) {
    if !opacity.is_finite() {
        return;
    }
    let alpha = opacity.clamp(0.0, 1.0);
    if alpha <= 0.001 || img.width == 0 || img.height == 0 {
        return;
    }
    let (Ok(w_u16), Ok(h_u16)) = (u16::try_from(img.width), u16::try_from(img.height)) else {
        return;
    };
    let Some(expected_len) = usize::from(w_u16)
        .checked_mul(usize::from(h_u16))
        .and_then(|n| n.checked_mul(4))
    else {
        return;
    };
    if img.rgba.len() != expected_len {
        return;
    }
    let mut owned = Vec::with_capacity(expected_len);
    owned.extend_from_slice(&img.rgba);
    let pixmap = Pixmap::from_parts(
        owned,
        w_u16,
        h_u16,
        PixelMetadata::new(ImageAlphaType::Alpha, true),
    );
    let brush = Image {
        image: ImageSource::Pixmap(Arc::new(pixmap)),
        sampler: ImageSampler {
            x_extend: Extend::Pad,
            y_extend: Extend::Pad,
            quality: ImageQuality::Medium,
            alpha,
        },
    };
    let sx = dst.width() / f64::from(w_u16);
    let sy = dst.height() / f64::from(h_u16);
    let transform = Affine::scale_non_uniform(sx, sy).then_translate((dst.x0, dst.y0).into());
    ctx.set_paint_transform(transform);
    ctx.set_paint(brush);
    ctx.fill_rect(&dst);
    ctx.reset_paint_transform();
}

fn color_with_opacity(color: Color, opacity: f32) -> Option<AlphaColor<Srgb>> {
    if !opacity.is_finite() {
        return None;
    }
    let a = ((f32::from(color.a) / 255.0) * opacity.clamp(0.0, 1.0) * 255.0)
        .round()
        .clamp(0.0, 255.0) as u8;
    if a == 0 {
        return None;
    }
    Some(AlphaColor::from_rgba8(color.r, color.g, color.b, a))
}

fn project_box_rect(
    b: &LayoutBox,
    viewport: Viewport,
    sx: f32,
    sy: f32,
    img_w: u32,
    img_h: u32,
) -> Option<KRect> {
    let mut doc_rect = b.bounds;
    if let Some(clip) = b.clip_rect {
        doc_rect = doc_rect.intersect(&clip)?;
    }
    let rx0 = f64::from((doc_rect.x - viewport.scroll_x) * sx);
    let ry0 = f64::from((doc_rect.y - viewport.scroll_y) * sy);
    let rx1 = f64::from((doc_rect.x + doc_rect.width - viewport.scroll_x) * sx);
    let ry1 = f64::from((doc_rect.y + doc_rect.height - viewport.scroll_y) * sy);

    let x0 = rx0.max(0.0).min(f64::from(img_w));
    let y0 = ry0.max(0.0).min(f64::from(img_h));
    let x1 = rx1.max(0.0).min(f64::from(img_w));
    let y1 = ry1.max(0.0).min(f64::from(img_h));
    (x1 > x0 && y1 > y0).then_some(KRect::new(x0, y0, x1, y1))
}
