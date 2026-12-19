//! Pure-Rust RGBA8 software box rasterizer with sensitive-field redaction.

use crate::css::Color;
use crate::layout::{LayoutBox, Viewport};

/// Maximum pixel width or height permitted for a software capture buffer.
pub const MAX_CAPTURE_DIM: u32 = 4_096;

/// Maximum byte size permitted for a software capture RGBA8 buffer (`64 MiB`).
pub const MAX_CAPTURE_BYTES: usize = 64 * 1024 * 1024;

const REDACT_RGBA: [u8; 4] = [0x18, 0x18, 0x18, 0xFF];

#[derive(Debug, Clone, Copy)]
struct PixelRect {
    x0: u32,
    y0: u32,
    x1: u32,
    y1: u32,
}

/// Render `boxes` within `viewport` into a bounded RGBA8 buffer.
///
/// Caps dimensions at `MAX_CAPTURE_DIM` and total allocation at `MAX_CAPTURE_BYTES`.
/// Returns `(0, 0, Vec::new())` when dimensions are zero or the byte size overflows.
pub(crate) fn render_boxes_rgba(
    boxes: &[LayoutBox],
    viewport: Viewport,
    max_width: u32,
    max_height: u32,
) -> (u32, u32, Vec<u8>) {
    let width = max_width.min(MAX_CAPTURE_DIM);
    let height = max_height.min(MAX_CAPTURE_DIM);
    if width == 0 || height == 0 {
        return (0, 0, Vec::new());
    }
    let Some(byte_len) = (width as usize)
        .checked_mul(height as usize)
        .and_then(|px| px.checked_mul(4))
    else {
        return (0, 0, Vec::new());
    };
    if byte_len > MAX_CAPTURE_BYTES {
        return (0, 0, Vec::new());
    }

    let mut rgba = vec![0xFFu8; byte_len];
    let sx = width as f32 / viewport.width.max(1.0);
    let sy = height as f32 / viewport.height.max(1.0);

    for b in boxes {
        if !b.visible {
            continue;
        }
        if !b.is_sensitive
            && b.background.is_none()
            && (b.border_width <= 0.0 || b.border_color.is_none())
        {
            continue;
        }
        let Some(rect) = project_box_to_pixels(b, viewport, sx, sy, width, height) else {
            continue;
        };
        if b.is_sensitive {
            fill_rect_opaque(&mut rgba, width, rect, REDACT_RGBA);
            continue;
        }
        if let Some(bg) = b.background {
            blend_rect(&mut rgba, width, rect, bg, b.opacity);
        }
        if b.border_width > 0.0
            && let Some(bc) = b.border_color
        {
            let bw = (b.border_width * sx.min(sy)).ceil().max(1.0) as u32;
            draw_border(&mut rgba, width, rect, bc, b.opacity, bw);
        }
    }
    (width, height, rgba)
}

fn project_box_to_pixels(
    b: &LayoutBox,
    viewport: Viewport,
    sx: f32,
    sy: f32,
    img_w: u32,
    img_h: u32,
) -> Option<PixelRect> {
    let mut doc_rect = b.bounds;
    if let Some(clip) = b.clip_rect {
        doc_rect = doc_rect.intersect(&clip)?;
    }
    let rx0 = ((doc_rect.x - viewport.scroll_x) * sx).floor();
    let ry0 = ((doc_rect.y - viewport.scroll_y) * sy).floor();
    let rx1 = ((doc_rect.x + doc_rect.width - viewport.scroll_x) * sx).ceil();
    let ry1 = ((doc_rect.y + doc_rect.height - viewport.scroll_y) * sy).ceil();

    let x0 = rx0.max(0.0).min(img_w as f32) as u32;
    let y0 = ry0.max(0.0).min(img_h as f32) as u32;
    let x1 = rx1.max(0.0).min(img_w as f32) as u32;
    let y1 = ry1.max(0.0).min(img_h as f32) as u32;
    (x1 > x0 && y1 > y0).then_some(PixelRect { x0, y0, x1, y1 })
}

fn fill_rect_opaque(rgba: &mut [u8], stride_px: u32, rect: PixelRect, color: [u8; 4]) {
    let stride = stride_px as usize;
    for y in rect.y0..rect.y1 {
        let row = (y as usize) * stride;
        for x in rect.x0..rect.x1 {
            let idx = (row + x as usize) * 4;
            if let Some(px) = rgba.get_mut(idx..idx + 4) {
                px.copy_from_slice(&color);
            }
        }
    }
}

fn blend_rect(rgba: &mut [u8], stride_px: u32, rect: PixelRect, color: Color, opacity: f32) {
    let src_a = (color.a as f32 / 255.0) * opacity.clamp(0.0, 1.0);
    if src_a <= 0.001 {
        return;
    }
    if src_a >= 0.999 {
        fill_rect_opaque(rgba, stride_px, rect, [color.r, color.g, color.b, 255]);
        return;
    }
    let inv_a = 1.0 - src_a;
    let stride = stride_px as usize;
    for y in rect.y0..rect.y1 {
        let row = (y as usize) * stride;
        for x in rect.x0..rect.x1 {
            let idx = (row + x as usize) * 4;
            if let Some(px) = rgba.get_mut(idx..idx + 4) {
                px[0] = (color.r as f32 * src_a + px[0] as f32 * inv_a).round() as u8;
                px[1] = (color.g as f32 * src_a + px[1] as f32 * inv_a).round() as u8;
                px[2] = (color.b as f32 * src_a + px[2] as f32 * inv_a).round() as u8;
                px[3] = 255;
            }
        }
    }
}

fn draw_border(
    rgba: &mut [u8],
    img_w: u32,
    rect: PixelRect,
    color: Color,
    opacity: f32,
    border_w: u32,
) {
    let top_y1 = rect.y0.saturating_add(border_w).min(rect.y1);
    let bot_y0 = rect.y1.saturating_sub(border_w).max(rect.y0);
    let left_x1 = rect.x0.saturating_add(border_w).min(rect.x1);
    let right_x0 = rect.x1.saturating_sub(border_w).max(rect.x0);

    blend_rect(
        rgba,
        img_w,
        PixelRect {
            x0: rect.x0,
            y0: rect.y0,
            x1: rect.x1,
            y1: top_y1,
        },
        color,
        opacity,
    );
    blend_rect(
        rgba,
        img_w,
        PixelRect {
            x0: rect.x0,
            y0: bot_y0,
            x1: rect.x1,
            y1: rect.y1,
        },
        color,
        opacity,
    );
    blend_rect(
        rgba,
        img_w,
        PixelRect {
            x0: rect.x0,
            y0: rect.y0,
            x1: left_x1,
            y1: rect.y1,
        },
        color,
        opacity,
    );
    blend_rect(
        rgba,
        img_w,
        PixelRect {
            x0: right_x0,
            y0: rect.y0,
            x1: rect.x1,
            y1: rect.y1,
        },
        color,
        opacity,
    );
}
