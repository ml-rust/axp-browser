//! `vello_cpu` software paint backend with rounded boxes, images, glyphs, and redaction.

use std::collections::HashMap;
use std::sync::Arc;

use skrifa::FontRef;
use vello_cpu::color::{AlphaColor, Srgb};
use vello_cpu::kurbo::{
    Affine, BezPath, Rect as KRect, RoundedRect, RoundedRectRadii, Shape, Stroke,
};
use vello_cpu::peniko::{ColorStop, Extend, Gradient, ImageAlphaType, ImageQuality, ImageSampler};
use vello_cpu::{
    Image, ImageSource, PixelMetadata, Pixmap, RasterizerSettings, RenderContext, Resources,
    TargetInit,
};

use crate::css::{BorderRadii, BoxShadow, Color, LinearGradient, StyleMap, Transform2D};
use crate::dom::{NodeKind, SlabDom};
use crate::error::CoreEngineError;
use crate::images::{DecodedImage, DecodedImageCache};
use crate::layout::{LayoutBox, LayoutTree, Viewport, line_height_px, wrap_text_lines};
use crate::text_shaping::{
    ScriptKind, ShapedRun, TextDirection, detect_base_direction, is_combining_mark,
    shape_paragraph, unshape_arabic_to_base,
};

use super::glyphs::{append_text_run_advancing, scaled_ascent};

/// Maximum pixel width or height permitted for a software capture buffer.
pub const MAX_CAPTURE_DIM: u32 = 4_096;

/// Maximum byte size permitted for a software capture RGBA8 buffer (`64 MiB`).
pub const MAX_CAPTURE_BYTES: usize = 64 * 1024 * 1024;

const REDACT_RGBA: [u8; 4] = [0x18, 0x18, 0x18, 0xFF];
const VIDEO_POSTER_RGBA: [u8; 4] = [0x18, 0x1A, 0x20, 0xFF];
const DEFAULT_TEXT_COLOR: Color = Color {
    r: 0,
    g: 0,
    b: 0,
    a: 255,
};

/// Decoded RGBA8 video frames keyed by DOM slot index `(width, height, rgba_bytes)`.
pub type VideoFrameMap = HashMap<u32, (u32, u32, Vec<u8>)>;

/// Optional external resources supplied to the software paint backend.
#[derive(Default)]
pub struct PaintContext<'a> {
    /// Raw TrueType/OpenType font bytes (for example from a `SharedFontSlab`).
    pub font_bytes: Option<&'a [u8]>,
    /// Optional cache of decoded RGBA8 images keyed by `<img>` `src` attribute.
    pub images: Option<&'a DecodedImageCache>,
    /// Optional decoded RGBA8 video frames keyed by DOM slot index.
    pub video_frames: Option<&'a VideoFrameMap>,
    /// Optional `<canvas>` 2D RGBA8 pixel buffers keyed by DOM slot index.
    pub canvas_frames: Option<&'a VideoFrameMap>,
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

/// Render `layout` over `dom` using `vello_cpu`, resolving per-element fonts via `resolve_font`.
///
/// Enforces [`MAX_CAPTURE_DIM`] and [`MAX_CAPTURE_BYTES`] before allocating any render buffer.
/// Sensitive controls (`type="password"`, `autocomplete="cc-*"`, `[data-axp-sensitive]`,
/// `-webkit-text-security`) are always overpainted with opaque `[0x18, 0x18, 0x18, 0xFF]`.
pub fn render_rgba_with_font_resolver<'f, F>(
    dom: &SlabDom,
    layout: &LayoutTree,
    styles: &StyleMap,
    paint_ctx: &PaintContext<'_>,
    resolve_font: F,
    max_width: u32,
    max_height: u32,
) -> Result<RasterFrame, CoreEngineError>
where
    F: Fn(Option<&str>, u16, bool) -> Option<&'f [u8]>,
{
    let (width, height) = checked_target_dims(max_width, max_height)?;
    let font = match paint_ctx.font_bytes {
        Some(bytes) => FontRef::new(bytes).ok(),
        None => None,
    };
    let resources = SceneResources {
        dom: Some(dom),
        styles: Some(styles),
        font: font.as_ref(),
        resolve_font: Some(&resolve_font),
        images: paint_ctx.images,
        video_frames: paint_ctx.video_frames,
        canvas_frames: paint_ctx.canvas_frames,
    };
    let rgba = render_scene(layout.boxes(), layout.viewport(), &resources, width, height)?;
    Ok(RasterFrame {
        width,
        height,
        rgba,
    })
}

/// Render `layout` over `dom` using `vello_cpu` and optional font/image resources.
///
/// Enforces [`MAX_CAPTURE_DIM`] and [`MAX_CAPTURE_BYTES`] before allocating any render buffer.
/// Sensitive controls (`type="password"`, `autocomplete="cc-*"`, `[data-axp-sensitive]`,
/// `-webkit-text-security`) are always overpainted with opaque `[0x18, 0x18, 0x18, 0xFF]`.
pub fn render_rgba_with_resources(
    dom: &SlabDom,
    layout: &LayoutTree,
    styles: &StyleMap,
    paint_ctx: &PaintContext<'_>,
    max_width: u32,
    max_height: u32,
) -> Result<RasterFrame, CoreEngineError> {
    render_rgba_with_font_resolver(
        dom,
        layout,
        styles,
        paint_ctx,
        |_, _, _| paint_ctx.font_bytes,
        max_width,
        max_height,
    )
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
    let empty = SceneResources {
        dom: None,
        styles: None,
        font: None,
        resolve_font: None,
        images: None,
        video_frames: None,
        canvas_frames: None,
    };
    match render_scene(boxes, viewport, &empty, width, height) {
        Ok(rgba) => (width, height, rgba),
        Err(_) => (0, 0, Vec::new()),
    }
}

type FontResolver<'a, 'f> = &'a dyn Fn(Option<&str>, u16, bool) -> Option<&'f [u8]>;

struct SceneResources<'a, 'b, 'f> {
    dom: Option<&'a SlabDom>,
    styles: Option<&'a StyleMap>,
    font: Option<&'a FontRef<'b>>,
    resolve_font: Option<FontResolver<'a, 'f>>,
    images: Option<&'a DecodedImageCache>,
    video_frames: Option<&'a VideoFrameMap>,
    canvas_frames: Option<&'a VideoFrameMap>,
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
    scene_resources: &SceneResources<'_, '_, '_>,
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
        paint_single_box(&mut ctx, b, rect, scale_min, scene_resources);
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
    resources: &SceneResources<'_, '_, '_>,
) {
    let tf = b.transform();
    let has_tf = !tf.is_identity();
    if has_tf {
        ctx.set_transform(compute_box_transform(tf, rect, scale_min));
    }

    let radii = scaled_radii(b.border_radii(), rect, scale_min);

    if let Some(shadow) = b.box_shadow() {
        paint_box_shadow(ctx, rect, radii, shadow, b.opacity, scale_min);
    }

    if let Some(grad) = b.background_gradient() {
        paint_linear_gradient(ctx, rect, radii, grad, b.opacity);
    } else if let Some(bg) = b.background
        && let Some(paint) = color_with_opacity(bg, b.opacity)
    {
        ctx.set_paint(paint);
        fill_rect_or_rounded(ctx, rect, radii);
    }

    if let (Some(dom), Some(images)) = (resources.dom, resources.images)
        && let Some(slot) = dom.get(b.slot_index)
        && slot.tag().is_some_and(|t| t.eq_ignore_ascii_case("img"))
        && let Some(src) = slot.attr("src")
        && let Some(decoded) = images.peek(src)
    {
        draw_decoded_image(ctx, &decoded, rect, b.opacity);
    }

    if let Some(dom) = resources.dom
        && let Some(slot) = dom.get(b.slot_index)
        && slot.tag().is_some_and(|t| t.eq_ignore_ascii_case("video"))
    {
        paint_video_box(ctx, b.slot_index, rect, radii, b.opacity, resources);
    }

    if let (Some(dom), Some(canvas_frames)) = (resources.dom, resources.canvas_frames)
        && let Some(slot) = dom.get(b.slot_index)
        && slot.tag().is_some_and(|t| t.eq_ignore_ascii_case("canvas"))
        && let Some((cw, ch, rgba)) = canvas_frames.get(&b.slot_index)
    {
        let _ = draw_raw_rgba_frame(ctx, *cw, *ch, rgba, rect, b.opacity);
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
            let inner_radii = RoundedRectRadii::new(
                (radii.top_left - inset).max(0.0),
                (radii.top_right - inset).max(0.0),
                (radii.bottom_right - inset).max(0.0),
                (radii.bottom_left - inset).max(0.0),
            );
            stroke_rect_or_rounded(ctx, stroke_rect, inner_radii);
        }
    }

    if b.is_text
        && let Some(dom) = resources.dom
        && let Some(slot) = dom.get(b.slot_index)
        && let NodeKind::Text(ref text) = slot.kind
        && !text.trim().is_empty()
    {
        if let Some(ref elem_font) =
            resolve_element_font(b.slot_index, resources.styles, resources.resolve_font)
        {
            paint_text_with_font(ctx, elem_font, text, b, rect, scale_min);
        } else if let Some(default_font) = resources.font {
            paint_text_with_font(ctx, default_font, text, b, rect, scale_min);
        }
    }

    if has_tf {
        ctx.reset_transform();
    }
}

fn compute_box_transform(tf: Transform2D, rect: KRect, scale_min: f32) -> Affine {
    let cx = 0.5 * (rect.x0 + rect.x1);
    let cy = 0.5 * (rect.y0 + rect.y1);
    let scale = f64::from(scale_min);
    let tx = f64::from(tf.translate_x) * scale;
    let ty = f64::from(tf.translate_y) * scale;
    let sx = f64::from(tf.scale_x);
    let sy = f64::from(tf.scale_y);
    if !cx.is_finite()
        || !cy.is_finite()
        || !tx.is_finite()
        || !ty.is_finite()
        || !sx.is_finite()
        || !sy.is_finite()
    {
        return Affine::IDENTITY;
    }
    Affine::translate((-cx, -cy))
        .then_scale_non_uniform(sx, sy)
        .then_translate((cx + tx, cy + ty).into())
}

fn scaled_radii(radii: BorderRadii, rect: KRect, scale_min: f32) -> RoundedRectRadii {
    let max_r = 0.5 * rect.width().min(rect.height());
    let clamp = |r: f32| {
        if r.is_finite() {
            f64::from(r.max(0.0) * scale_min).min(max_r)
        } else {
            0.0
        }
    };
    RoundedRectRadii::new(
        clamp(radii.top_left),
        clamp(radii.top_right),
        clamp(radii.bottom_right),
        clamp(radii.bottom_left),
    )
}

fn radii_is_nonzero(radii: RoundedRectRadii) -> bool {
    radii.top_left > 0.01
        || radii.top_right > 0.01
        || radii.bottom_right > 0.01
        || radii.bottom_left > 0.01
}

fn paint_box_shadow(
    ctx: &mut RenderContext,
    rect: KRect,
    radii: RoundedRectRadii,
    shadow: BoxShadow,
    opacity: f32,
    scale_min: f32,
) {
    let scale = f64::from(scale_min);
    let ox = f64::from(shadow.offset_x) * scale;
    let oy = f64::from(shadow.offset_y) * scale;
    let spread = f64::from(shadow.spread) * scale;
    let blur = f64::from(shadow.blur.max(0.0)) * scale;
    if !ox.is_finite() || !oy.is_finite() || !spread.is_finite() || !blur.is_finite() {
        return;
    }
    let base = KRect::new(
        rect.x0 + ox - spread,
        rect.y0 + oy - spread,
        rect.x1 + ox + spread,
        rect.y1 + oy + spread,
    );
    if !base.x0.is_finite()
        || !base.y0.is_finite()
        || !base.x1.is_finite()
        || !base.y1.is_finite()
        || base.width() <= 0.0
        || base.height() <= 0.0
    {
        return;
    }
    if blur <= 0.5 {
        if let Some(paint) = color_with_opacity(shadow.color, opacity) {
            ctx.set_paint(paint);
            fill_rect_or_rounded(ctx, base, radii);
        }
        return;
    }
    let layers = 4u32;
    for i in (0..layers).rev() {
        let t = (f64::from(i) + 1.0) / f64::from(layers);
        let expand = blur * t * 0.5;
        let layer_alpha = opacity / f32::from(layers as u8);
        if let Some(paint) = color_with_opacity(shadow.color, layer_alpha) {
            ctx.set_paint(paint);
            let r = base.inset(-expand);
            let layer_radii = RoundedRectRadii::new(
                radii.top_left + expand,
                radii.top_right + expand,
                radii.bottom_right + expand,
                radii.bottom_left + expand,
            );
            fill_rect_or_rounded(ctx, r, layer_radii);
        }
    }
}

fn paint_linear_gradient(
    ctx: &mut RenderContext,
    rect: KRect,
    radii: RoundedRectRadii,
    grad: &LinearGradient,
    opacity: f32,
) {
    if grad.stops.len() < 2 {
        return;
    }
    let rad = f64::from(grad.angle_deg).to_radians();
    let dx = rad.sin();
    let dy = -rad.cos();
    let cx = 0.5 * (rect.x0 + rect.x1);
    let cy = 0.5 * (rect.y0 + rect.y1);
    let half_len = 0.5 * (rect.width() * dx.abs() + rect.height() * dy.abs());
    let start = (cx - dx * half_len, cy - dy * half_len);
    let end = (cx + dx * half_len, cy + dy * half_len);

    let mut gradient = Gradient::new_linear(start, end);
    let stops: Vec<ColorStop> = grad
        .stops
        .iter()
        .map(|s| {
            let color = color_with_opacity(s.color, opacity)
                .unwrap_or_else(|| AlphaColor::from_rgba8(s.color.r, s.color.g, s.color.b, 0));
            ColorStop::from((s.position, color))
        })
        .collect();
    gradient.stops.extend(stops);
    ctx.set_paint(gradient);
    fill_rect_or_rounded(ctx, rect, radii);
}

fn paint_text_with_font(
    ctx: &mut RenderContext,
    font: &FontRef<'_>,
    text: &str,
    b: &LayoutBox,
    rect: KRect,
    scale_min: f32,
) {
    let fg = b.color.unwrap_or(DEFAULT_TEXT_COLOR);
    let Some(paint) = color_with_opacity(fg, b.opacity) else {
        return;
    };
    let font_px = (b.font_size.max(6.0) * scale_min).min(256.0);
    let ascent = scaled_ascent(font, font_px).min(rect.height());
    let line_h = f64::from(line_height_px(Some(font), font_px)).max(1.0);
    let base_dir = detect_base_direction(text);
    let lines = wrap_text_lines(Some(font), text, font_px, rect.width());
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
            if pen_x > rect.x1 {
                break;
            }
            let (run_emitted, next_x) =
                paint_shaped_run(font, &run, font_px, pen_x, baseline_y, rect.x1, &mut path);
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

fn paint_shaped_run(
    font: &FontRef<'_>,
    run: &ShapedRun,
    font_px: f32,
    pen_x: f64,
    baseline_y: f64,
    max_x: f64,
    path: &mut BezPath,
) -> (bool, f64) {
    let visual: std::borrow::Cow<'_, str> = if run.direction == TextDirection::Rtl {
        std::borrow::Cow::Owned(reverse_rtl_graphemes(&run.text))
    } else {
        std::borrow::Cow::Borrowed(&run.text)
    };
    let (emitted, next_x) =
        append_text_run_advancing(font, &visual, font_px, pen_x, baseline_y, max_x, path);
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
    append_text_run_advancing(font, &fallback, font_px, pen_x, baseline_y, max_x, path)
}

fn resolve_element_font<'f>(
    slot_index: u32,
    styles: Option<&StyleMap>,
    resolve_font: Option<FontResolver<'_, 'f>>,
) -> Option<FontRef<'f>> {
    let resolver = resolve_font?;
    let style = styles?.get(&slot_index)?;
    let bytes = resolver(
        style.font_family.as_deref(),
        style.font_weight,
        style.font_italic,
    )?;
    FontRef::new(bytes).ok()
}

fn fill_rect_or_rounded(ctx: &mut RenderContext, rect: KRect, radii: RoundedRectRadii) {
    if radii_is_nonzero(radii) {
        let rrect = RoundedRect::from_rect(rect, radii);
        ctx.fill_path(&rrect.to_path(0.1));
    } else {
        ctx.fill_rect(&rect);
    }
}

fn stroke_rect_or_rounded(ctx: &mut RenderContext, rect: KRect, radii: RoundedRectRadii) {
    if radii_is_nonzero(radii) {
        let rrect = RoundedRect::from_rect(rect, radii);
        ctx.stroke_path(&rrect.to_path(0.1));
    } else {
        ctx.stroke_rect(&rect);
    }
}

fn paint_video_box(
    ctx: &mut RenderContext,
    slot_index: u32,
    rect: KRect,
    radii: RoundedRectRadii,
    opacity: f32,
    resources: &SceneResources<'_, '_, '_>,
) {
    if let Some(frames) = resources.video_frames
        && let Some((fw, fh, rgba)) = frames.get(&slot_index)
        && draw_raw_rgba_frame(ctx, *fw, *fh, rgba, rect, opacity)
    {
        return;
    }
    let poster = Color {
        r: VIDEO_POSTER_RGBA[0],
        g: VIDEO_POSTER_RGBA[1],
        b: VIDEO_POSTER_RGBA[2],
        a: VIDEO_POSTER_RGBA[3],
    };
    if let Some(paint) = color_with_opacity(poster, opacity) {
        ctx.set_paint(paint);
        fill_rect_or_rounded(ctx, rect, radii);
    }
    let cx = 0.5 * (rect.x0 + rect.x1);
    let cy = 0.5 * (rect.y0 + rect.y1);
    let tri = (rect.width().min(rect.height()) * 0.22).max(2.0);
    let mut path = BezPath::new();
    path.move_to((cx - tri * 0.5, cy - tri * 0.7));
    path.line_to((cx - tri * 0.5, cy + tri * 0.7));
    path.line_to((cx + tri * 0.7, cy));
    path.close_path();
    let icon_color = Color {
        r: 0xF0,
        g: 0xF2,
        b: 0xF5,
        a: 0xE6,
    };
    if let Some(paint) = color_with_opacity(icon_color, opacity) {
        ctx.set_paint(paint);
        ctx.fill_path(&path);
    }
}

fn draw_raw_rgba_frame(
    ctx: &mut RenderContext,
    width: u32,
    height: u32,
    rgba: &[u8],
    dst: KRect,
    opacity: f32,
) -> bool {
    if !opacity.is_finite() || width == 0 || height == 0 {
        return false;
    }
    let alpha = opacity.clamp(0.0, 1.0);
    if alpha <= 0.001 {
        return true;
    }
    let (Ok(w_u16), Ok(h_u16)) = (u16::try_from(width), u16::try_from(height)) else {
        return false;
    };
    let expected = usize::from(w_u16)
        .checked_mul(usize::from(h_u16))
        .and_then(|n| n.checked_mul(4));
    if expected != Some(rgba.len()) {
        return false;
    }
    let pixmap = Arc::new(Pixmap::from_parts(
        rgba.to_vec(),
        w_u16,
        h_u16,
        PixelMetadata::new(ImageAlphaType::Alpha, true),
    ));
    let brush = Image {
        image: ImageSource::Pixmap(pixmap),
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
    true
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
    let Some(pixmap) = img.cached_pixmap() else {
        return;
    };
    let brush = Image {
        image: ImageSource::Pixmap(pixmap),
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

#[cfg(test)]
mod tests {
    use std::cell::RefCell;

    use crate::css::compute_styles;
    use crate::dom::parse_html_chunked;
    use crate::layout::compute_layout;

    use super::*;

    #[test]
    fn render_rgba_with_font_resolver_queries_inline_font_styles() {
        let html = r#"<!doctype html><html><head><style>
            div { position: absolute; left: 10px; width: 120px; height: 30px; font-size: 16px; }
            #a { top: 10px; }
            #b { top: 50px; }
            #c { top: 90px; }
        </style></head><body style="font-family: 'DejaVu Sans';">
            <div id="a">Regular</div>
            <div id="b" style="font-weight: bold;">Bold</div>
            <div id="c" style="font-family: 'Liberation Sans', sans-serif; font-weight: 600; font-style: oblique 12deg;"><span>Nested</span></div>
        </body></html>"#;
        let dom = parse_html_chunked(html);
        let styles = compute_styles(&dom);
        let layout = compute_layout(&dom, &styles, Viewport::default());
        let calls: RefCell<Vec<(Option<String>, u16, bool)>> = RefCell::new(Vec::new());

        let frame = render_rgba_with_font_resolver(
            &dom,
            &layout,
            &styles,
            &PaintContext::default(),
            |family, weight, italic| {
                calls
                    .borrow_mut()
                    .push((family.map(ToOwned::to_owned), weight, italic));
                None
            },
            320,
            240,
        )
        .expect("render with resolver");

        assert_eq!((frame.width, frame.height), (320, 240));
        let recorded = calls.into_inner();
        assert_eq!(
            recorded,
            vec![
                (Some("DejaVu Sans".to_owned()), 400, false),
                (Some("DejaVu Sans".to_owned()), 700, false),
                (Some("Liberation Sans, sans-serif".to_owned()), 600, true),
            ]
        );
    }

    #[test]
    fn render_rgba_with_font_resolver_uses_computed_stylesheet_ua_and_inherited_fonts() {
        let html = r#"<!doctype html><html><head><style>
            div { position: absolute; left: 10px; width: 160px; height: 24px; font-size: 16px; }
            .promo { font-weight: 700; font-style: italic; }
            #p1 { top: 10px; }
            #p2 { top: 40px; }
            #p3 { top: 70px; }
            #p4 { top: 100px; }
        </style></head><body>
            <div id="p1" class="promo"><span>Promo</span></div>
            <div id="p2"><strong>Strong</strong></div>
            <div id="p3"><em>Emphasis</em></div>
            <div id="p4" style="font-family: 'DejaVu Sans'; font-weight: 700;"><span>Inherited</span></div>
        </body></html>"#;
        let dom = parse_html_chunked(html);
        let styles = compute_styles(&dom);
        let layout = compute_layout(&dom, &styles, Viewport::default());
        let calls: RefCell<Vec<(Option<String>, u16, bool)>> = RefCell::new(Vec::new());

        let frame = render_rgba_with_font_resolver(
            &dom,
            &layout,
            &styles,
            &PaintContext::default(),
            |family, weight, italic| {
                calls
                    .borrow_mut()
                    .push((family.map(ToOwned::to_owned), weight, italic));
                None
            },
            320,
            240,
        )
        .expect("render with computed styles");

        assert_eq!((frame.width, frame.height), (320, 240));
        let recorded = calls.into_inner();
        assert_eq!(
            recorded,
            vec![
                (None, 700, true),
                (None, 700, false),
                (None, 400, true),
                (Some("DejaVu Sans".to_owned()), 700, false),
            ]
        );
    }

    #[test]
    fn video_box_composites_frame_and_falls_back_to_dark_poster() {
        let html = r#"<!doctype html><html><body>
            <video id="v-frame" width="100" height="80" style="position: absolute; left: 0px; top: 0px;"></video>
            <video id="v-poster" width="100" height="80" style="position: absolute; left: 100px; top: 0px;"></video>
        </body></html>"#;
        let dom = parse_html_chunked(html);
        let styles = compute_styles(&dom);
        let vp = Viewport {
            width: 200.0,
            height: 80.0,
            scroll_x: 0.0,
            scroll_y: 0.0,
        };
        let layout = compute_layout(&dom, &styles, vp);
        let frame_slot = (0..dom.len() as u32)
            .find(|&i| dom.get(i).and_then(|s| s.attr("id")) == Some("v-frame"))
            .expect("v-frame slot");

        let mut video_frames = HashMap::new();
        let px_rgba = [0x10u8, 0xCC, 0x33, 0xFF].repeat(4);
        video_frames.insert(frame_slot, (2u32, 2u32, px_rgba));

        let ctx = PaintContext {
            font_bytes: None,
            images: None,
            video_frames: Some(&video_frames),
            canvas_frames: None,
        };
        let rendered = render_rgba_with_resources(&dom, &layout, &styles, &ctx, 200, 80)
            .expect("render video boxes");
        let pixel = |x: u32, y: u32| -> [u8; 4] {
            let idx = ((y * rendered.width + x) * 4) as usize;
            [
                rendered.rgba[idx],
                rendered.rgba[idx + 1],
                rendered.rgba[idx + 2],
                rendered.rgba[idx + 3],
            ]
        };

        assert_eq!(pixel(20, 20), [0x10, 0xCC, 0x33, 0xFF]);
        assert_eq!(pixel(110, 10), VIDEO_POSTER_RGBA);
        assert_ne!(pixel(150, 40), VIDEO_POSTER_RGBA);
    }
}
