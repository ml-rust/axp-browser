//! Lazy offscreen HTML5 Canvas 2D surface backed by `vello_cpu`.

use vello_cpu::color::{AlphaColor, Srgb};
use vello_cpu::kurbo::{Arc as KArc, BezPath, Rect as KRect, Shape, Stroke};
use vello_cpu::peniko::ImageAlphaType;
use vello_cpu::{Pixmap, RasterizerSettings, RenderContext, Resources, TargetInit};

use crate::error::CoreEngineError;

/// Maximum pixel width or height permitted for a `Canvas2D` backing surface.
pub const MAX_CANVAS_DIM: u32 = 4_096;

/// Maximum byte size permitted for a `Canvas2D` RGBA8 backing surface (`16 MiB`).
pub const MAX_CANVAS_BYTES: usize = 16 * 1024 * 1024;

/// Maximum aggregate RGBA8 byte budget across all active `Canvas2D` surfaces (`64 MiB`).
pub const MAX_TOTAL_CANVAS_BYTES: usize = 64 * 1024 * 1024;

const MAX_PENDING_OPS: usize = 16_384;
const MAX_PATH_ELEMENTS: usize = 16_384;

/// Unpremultiplied RGBA8 pixel data returned by [`Canvas2D::get_image_data`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CanvasImageData {
    /// Width of the extracted region in pixels.
    pub width: u32,
    /// Height of the extracted region in pixels.
    pub height: u32,
    /// Packed RGBA8 pixel bytes (`width * height * 4`).
    pub data: Vec<u8>,
}

#[derive(Debug, Clone)]
enum DrawOp {
    FillRect {
        rect: KRect,
        color: AlphaColor<Srgb>,
    },
    StrokeRect {
        rect: KRect,
        color: AlphaColor<Srgb>,
        line_width: f64,
    },
    FillPath {
        path: BezPath,
        color: AlphaColor<Srgb>,
    },
    StrokePath {
        path: BezPath,
        color: AlphaColor<Srgb>,
        line_width: f64,
    },
}

/// Bounded offscreen HTML5 Canvas 2D state and software rasterization surface.
///
/// The RGBA8 pixel buffer is allocated lazily when drawing or readback occurs,
/// and is strictly capped at [`MAX_CANVAS_DIM`] per axis and [`MAX_CANVAS_BYTES`] total.
#[derive(Debug, Clone)]
pub struct Canvas2D {
    width: u32,
    height: u32,
    origin_clean: bool,
    fill_style_str: String,
    fill_color: [u8; 4],
    stroke_style_str: String,
    stroke_color: [u8; 4],
    line_width: f64,
    global_alpha: f64,
    current_path: BezPath,
    pending_ops: Vec<DrawOp>,
    pixels: Option<Vec<u8>>,
}

impl Canvas2D {
    /// Create a new bounded `Canvas2D` context with the given pixel dimensions.
    ///
    /// Rejects zero dimensions or sizes exceeding [`MAX_CANVAS_DIM`] / [`MAX_CANVAS_BYTES`].
    pub fn new(width: u32, height: u32) -> Result<Self, CoreEngineError> {
        checked_canvas_bytes(width, height)?;
        Ok(Self {
            width,
            height,
            origin_clean: true,
            fill_style_str: "#000000".to_owned(),
            fill_color: [0, 0, 0, 255],
            stroke_style_str: "#000000".to_owned(),
            stroke_color: [0, 0, 0, 255],
            line_width: 1.0,
            global_alpha: 1.0,
            current_path: BezPath::new(),
            pending_ops: Vec::new(),
            pixels: None,
        })
    }

    /// Canvas width in pixels.
    #[must_use]
    pub fn width(&self) -> u32 {
        self.width
    }

    /// Canvas height in pixels.
    #[must_use]
    pub fn height(&self) -> u32 {
        self.height
    }

    /// Total RGBA8 byte footprint required for this canvas surface (`width * height * 4`).
    #[must_use]
    pub fn byte_len(&self) -> usize {
        (self.width as usize)
            .saturating_mul(self.height as usize)
            .saturating_mul(4)
    }

    /// Returns `true` if the backing RGBA8 pixel buffer has been allocated.
    #[must_use]
    pub fn is_allocated(&self) -> bool {
        self.pixels.is_some()
    }

    /// Returns `true` if the canvas has not been tainted by cross-origin data.
    #[must_use]
    pub fn is_origin_clean(&self) -> bool {
        self.origin_clean
    }

    /// Mark the canvas as tainted by cross-origin image data, blocking [`Self::get_image_data`].
    pub fn mark_tainted(&mut self) {
        self.origin_clean = false;
    }

    /// Current CSS color string for `fillStyle`.
    #[must_use]
    pub fn fill_style(&self) -> &str {
        &self.fill_style_str
    }

    /// Update `fillStyle` from a CSS color string. Ignores invalid values per spec.
    pub fn set_fill_style(&mut self, css: &str) -> bool {
        if let Some(rgba) = parse_css_color(css) {
            self.fill_color = rgba;
            self.fill_style_str = format_css_color(rgba);
            return true;
        }
        false
    }

    /// Current CSS color string for `strokeStyle`.
    #[must_use]
    pub fn stroke_style(&self) -> &str {
        &self.stroke_style_str
    }

    /// Update `strokeStyle` from a CSS color string. Ignores invalid values per spec.
    pub fn set_stroke_style(&mut self, css: &str) -> bool {
        if let Some(rgba) = parse_css_color(css) {
            self.stroke_color = rgba;
            self.stroke_style_str = format_css_color(rgba);
            return true;
        }
        false
    }

    /// Current stroke line width in CSS pixels.
    #[must_use]
    pub fn line_width(&self) -> f64 {
        self.line_width
    }

    /// Update `lineWidth`. Ignores non-finite or non-positive values per spec.
    pub fn set_line_width(&mut self, width: f64) {
        if width.is_finite() && width > 0.0 {
            self.line_width = width.min(f64::from(MAX_CANVAS_DIM));
        }
    }

    /// Current `globalAlpha` multiplier (`0.0..=1.0`).
    #[must_use]
    pub fn global_alpha(&self) -> f64 {
        self.global_alpha
    }

    /// Update `globalAlpha`. Ignores non-finite or out-of-range values per spec.
    pub fn set_global_alpha(&mut self, alpha: f64) {
        if alpha.is_finite() && (0.0..=1.0).contains(&alpha) {
            self.global_alpha = alpha;
        }
    }

    /// Fill a rectangle with the current `fillStyle`.
    pub fn fill_rect(&mut self, x: f64, y: f64, width: f64, height: f64) {
        let Some(rect) = normalize_rect(x, y, width, height) else {
            return;
        };
        let color = rgba_to_alpha_color_with_alpha(self.fill_color, self.global_alpha);
        self.push_draw_op(DrawOp::FillRect { rect, color });
    }

    /// Stroke a rectangle outline with the current `strokeStyle` and `lineWidth`.
    pub fn stroke_rect(&mut self, x: f64, y: f64, width: f64, height: f64) {
        let Some(rect) = normalize_rect(x, y, width, height) else {
            return;
        };
        let color = rgba_to_alpha_color_with_alpha(self.stroke_color, self.global_alpha);
        self.push_draw_op(DrawOp::StrokeRect {
            rect,
            color,
            line_width: self.line_width,
        });
    }

    /// Clear a rectangle to transparent black (`rgba(0, 0, 0, 0)`).
    pub fn clear_rect(&mut self, x: f64, y: f64, width: f64, height: f64) {
        let Some(rect) = normalize_rect(x, y, width, height) else {
            return;
        };
        let full_clear = rect.x0 <= 0.0
            && rect.y0 <= 0.0
            && rect.x1 >= f64::from(self.width)
            && rect.y1 >= f64::from(self.height);
        if full_clear {
            self.pending_ops.clear();
            if let Some(pixels) = self.pixels.as_mut() {
                pixels.fill(0);
            }
            return;
        }
        self.flush_pending();
        let Some(pixels) = self.pixels.as_mut() else {
            return;
        };
        let x0 = (rect.x0.floor().max(0.0) as u32).min(self.width);
        let y0 = (rect.y0.floor().max(0.0) as u32).min(self.height);
        let x1 = (rect.x1.ceil().max(0.0) as u32).min(self.width);
        let y1 = (rect.y1.ceil().max(0.0) as u32).min(self.height);
        for py in y0..y1 {
            let row_start = (py as usize)
                .saturating_mul(self.width as usize)
                .saturating_mul(4);
            let start = row_start.saturating_add((x0 as usize).saturating_mul(4));
            let end = row_start.saturating_add((x1 as usize).saturating_mul(4));
            if let Some(slice) = pixels.get_mut(start..end) {
                slice.fill(0);
            }
        }
    }

    /// Reset the current sub-path list.
    pub fn begin_path(&mut self) {
        self.current_path = BezPath::new();
    }

    /// Begin a new sub-path at `(x, y)`.
    pub fn move_to(&mut self, x: f64, y: f64) {
        if !x.is_finite() || !y.is_finite() {
            return;
        }
        if self.current_path.elements().len() < MAX_PATH_ELEMENTS {
            self.current_path.move_to((x, y));
        }
    }

    /// Connect the last point in the current sub-path to `(x, y)` with a straight line.
    pub fn line_to(&mut self, x: f64, y: f64) {
        if !x.is_finite() || !y.is_finite() {
            return;
        }
        if self.current_path.elements().len() >= MAX_PATH_ELEMENTS {
            return;
        }
        if self.current_path.elements().is_empty() {
            self.current_path.move_to((x, y));
        } else {
            self.current_path.line_to((x, y));
        }
    }

    /// Append a circular arc sub-path centered at `(x, y)` with `radius`.
    pub fn arc(
        &mut self,
        x: f64,
        y: f64,
        radius: f64,
        start_angle: f64,
        end_angle: f64,
        anticlockwise: bool,
    ) {
        if !x.is_finite()
            || !y.is_finite()
            || !radius.is_finite()
            || radius < 0.0
            || !start_angle.is_finite()
            || !end_angle.is_finite()
            || self.current_path.elements().len() >= MAX_PATH_ELEMENTS
        {
            return;
        }
        let tau = std::f64::consts::TAU;
        let mut sweep = end_angle - start_angle;
        if anticlockwise {
            if sweep <= -tau {
                sweep = -tau;
            } else {
                sweep = sweep.rem_euclid(tau);
                if sweep > 0.0 {
                    sweep -= tau;
                }
            }
        } else if sweep >= tau {
            sweep = tau;
        } else {
            sweep = sweep.rem_euclid(tau);
            if sweep == 0.0 && (end_angle - start_angle).abs() > 0.0 {
                sweep = tau;
            }
        }
        let arc = KArc::new((x, y), (radius, radius), start_angle, sweep, 0.0);
        let mut first = true;
        for el in arc.path_elements(0.1) {
            if self.current_path.elements().len() >= MAX_PATH_ELEMENTS {
                break;
            }
            if first
                && !self.current_path.elements().is_empty()
                && let vello_cpu::kurbo::PathEl::MoveTo(pt) = el
            {
                self.current_path.line_to(pt);
            } else {
                self.current_path.push(el);
            }
            first = false;
        }
    }

    /// Close the current sub-path by connecting back to its starting point.
    pub fn close_path(&mut self) {
        if !self.current_path.elements().is_empty()
            && self.current_path.elements().len() < MAX_PATH_ELEMENTS
        {
            self.current_path.close_path();
        }
    }

    /// Fill the current path using `fillStyle`.
    pub fn fill(&mut self) {
        if self.current_path.elements().is_empty() {
            return;
        }
        let op = DrawOp::FillPath {
            path: self.current_path.clone(),
            color: rgba_to_alpha_color_with_alpha(self.fill_color, self.global_alpha),
        };
        self.push_draw_op(op);
    }

    /// Stroke the current path using `strokeStyle` and `lineWidth`.
    pub fn stroke(&mut self) {
        if self.current_path.elements().is_empty() {
            return;
        }
        let op = DrawOp::StrokePath {
            path: self.current_path.clone(),
            color: rgba_to_alpha_color_with_alpha(self.stroke_color, self.global_alpha),
            line_width: self.line_width,
        };
        self.push_draw_op(op);
    }

    /// Write raw RGBA8 pixel bytes into the canvas buffer at `(dx, dy)`.
    pub fn put_image_data(&mut self, img_w: u32, img_h: u32, data: &[u8], dx: i32, dy: i32) {
        if img_w == 0 || img_h == 0 {
            return;
        }
        let expected = (img_w as usize)
            .checked_mul(img_h as usize)
            .and_then(|px| px.checked_mul(4));
        if expected.is_none_or(|n| data.len() < n) {
            return;
        }
        self.flush_pending();
        self.ensure_pixel_buffer();
        let Some(dst) = self.pixels.as_mut() else {
            return;
        };
        let cw = i64::from(self.width);
        let ch = i64::from(self.height);
        let dst_x0 = i64::from(dx).max(0);
        let dst_y0 = i64::from(dy).max(0);
        let dst_x1 = (i64::from(dx) + i64::from(img_w)).min(cw);
        let dst_y1 = (i64::from(dy) + i64::from(img_h)).min(ch);
        if dst_x0 >= dst_x1 || dst_y0 >= dst_y1 {
            return;
        }
        let row_bytes = ((dst_x1 - dst_x0) as usize) * 4;
        let src_x0 = (dst_x0 - i64::from(dx)) as usize;
        let src_y0 = (dst_y0 - i64::from(dy)) as usize;
        let rows = (dst_y1 - dst_y0) as usize;
        for row in 0..rows {
            let s_idx = ((src_y0 + row) * (img_w as usize) + src_x0) * 4;
            let d_idx = ((dst_y0 as usize + row) * (self.width as usize) + (dst_x0 as usize)) * 4;
            if let (Some(s_row), Some(d_row)) = (
                data.get(s_idx..s_idx + row_bytes),
                dst.get_mut(d_idx..d_idx + row_bytes),
            ) {
                d_row.copy_from_slice(s_row);
            }
        }
    }

    /// Flush pending draw ops and clone the allocated RGBA8 backing buffer for compositing.
    pub fn snapshot_rgba(&mut self) -> Option<(u32, u32, Vec<u8>)> {
        self.flush_pending();
        self.pixels
            .as_ref()
            .map(|px| (self.width, self.height, px.clone()))
    }

    /// Read back an RGBA8 pixel rectangle, failing closed if the canvas is origin-tainted.
    pub fn get_image_data(
        &mut self,
        sx: i32,
        sy: i32,
        sw: i32,
        sh: i32,
    ) -> Result<CanvasImageData, CoreEngineError> {
        if !self.origin_clean {
            return Err(CoreEngineError::ActionRejected(
                "SecurityError: canvas is tainted by cross-origin data".to_owned(),
            ));
        }
        if sw == 0 || sh == 0 {
            return Err(CoreEngineError::Paint(
                "IndexSizeError: getImageData width and height must be non-zero".to_owned(),
            ));
        }
        let (x0, w_u32) = normalize_signed_span(sx, sw);
        let (y0, h_u32) = normalize_signed_span(sy, sh);
        let out_bytes = checked_canvas_bytes(w_u32, h_u32)?;
        self.flush_pending();

        let mut data = vec![0u8; out_bytes];
        if let Some(src) = self.pixels.as_deref() {
            copy_region_rgba(
                src,
                self.width,
                self.height,
                x0,
                y0,
                w_u32,
                h_u32,
                &mut data,
            );
        }
        Ok(CanvasImageData {
            width: w_u32,
            height: h_u32,
            data,
        })
    }

    fn push_draw_op(&mut self, op: DrawOp) {
        self.ensure_pixel_buffer();
        self.pending_ops.push(op);
        if self.pending_ops.len() >= MAX_PENDING_OPS {
            self.flush_pending();
        }
    }

    fn ensure_pixel_buffer(&mut self) {
        if self.pixels.is_none()
            && let Ok(byte_len) = checked_canvas_bytes(self.width, self.height)
        {
            self.pixels = Some(vec![0u8; byte_len]);
        }
    }

    fn flush_pending(&mut self) {
        if self.pending_ops.is_empty() {
            return;
        }
        let (Ok(w_u16), Ok(h_u16)) = (u16::try_from(self.width), u16::try_from(self.height)) else {
            self.pending_ops.clear();
            return;
        };
        let mut ctx = RenderContext::new(w_u16, h_u16);
        for op in self.pending_ops.drain(..) {
            apply_draw_op(&mut ctx, op);
        }
        ctx.flush();
        let mut target = Pixmap::new(w_u16, h_u16);
        let mut resources = Resources::new();
        ctx.render_with(
            &mut target,
            &mut resources,
            RasterizerSettings {
                target_init: TargetInit::Clear(AlphaColor::<Srgb>::from_rgba8(0, 0, 0, 0)),
                ..Default::default()
            },
        );
        let batch = target.take_rgba8(ImageAlphaType::Alpha);
        self.ensure_pixel_buffer();
        if let Some(dst) = self.pixels.as_mut() {
            composite_source_over(&batch, dst);
        }
    }
}

fn apply_draw_op(ctx: &mut RenderContext, op: DrawOp) {
    match op {
        DrawOp::FillRect { rect, color } => {
            ctx.set_paint(color);
            ctx.fill_rect(&rect);
        }
        DrawOp::StrokeRect {
            rect,
            color,
            line_width,
        } => {
            ctx.set_stroke(Stroke::new(line_width));
            ctx.set_paint(color);
            ctx.stroke_rect(&rect);
        }
        DrawOp::FillPath { path, color } => {
            ctx.set_paint(color);
            ctx.fill_path(&path);
        }
        DrawOp::StrokePath {
            path,
            color,
            line_width,
        } => {
            ctx.set_stroke(Stroke::new(line_width));
            ctx.set_paint(color);
            ctx.stroke_path(&path);
        }
    }
}

fn checked_canvas_bytes(width: u32, height: u32) -> Result<usize, CoreEngineError> {
    if width == 0 || height == 0 {
        return Err(CoreEngineError::Paint(format!(
            "canvas dimension is zero ({width}x{height})"
        )));
    }
    if width > MAX_CANVAS_DIM || height > MAX_CANVAS_DIM {
        return Err(CoreEngineError::Paint(format!(
            "canvas dimension ({width}x{height}) exceeds MAX_CANVAS_DIM ({MAX_CANVAS_DIM})"
        )));
    }
    let byte_len = (width as usize)
        .checked_mul(height as usize)
        .and_then(|px| px.checked_mul(4))
        .ok_or_else(|| CoreEngineError::Paint("canvas byte size overflow".to_owned()))?;
    if byte_len > MAX_CANVAS_BYTES {
        return Err(CoreEngineError::Paint(format!(
            "canvas buffer ({byte_len} bytes) exceeds MAX_CANVAS_BYTES ({MAX_CANVAS_BYTES})"
        )));
    }
    Ok(byte_len)
}

fn normalize_rect(x: f64, y: f64, width: f64, height: f64) -> Option<KRect> {
    if !x.is_finite() || !y.is_finite() || !width.is_finite() || !height.is_finite() {
        return None;
    }
    if width == 0.0 || height == 0.0 {
        return None;
    }
    let x2 = x + width;
    let y2 = y + height;
    Some(KRect::new(x.min(x2), y.min(y2), x.max(x2), y.max(y2)))
}

fn normalize_signed_span(origin: i32, extent: i32) -> (i64, u32) {
    if extent < 0 {
        let start = i64::from(origin) + i64::from(extent);
        (start, extent.unsigned_abs())
    } else {
        (i64::from(origin), extent as u32)
    }
}

#[allow(clippy::too_many_arguments)]
fn copy_region_rgba(
    src: &[u8],
    src_w: u32,
    src_h: u32,
    sx: i64,
    sy: i64,
    out_w: u32,
    out_h: u32,
    dst: &mut [u8],
) {
    let sw = i64::from(src_w);
    let sh = i64::from(src_h);
    let src_x0 = sx.max(0);
    let src_y0 = sy.max(0);
    let src_x1 = sx.saturating_add(i64::from(out_w)).min(sw);
    let src_y1 = sy.saturating_add(i64::from(out_h)).min(sh);
    if src_x0 >= src_x1 || src_y0 >= src_y1 {
        return;
    }
    let row_bytes = ((src_x1 - src_x0) as usize) * 4;
    let dst_x0 = (src_x0 - sx) as usize;
    let dst_y0 = (src_y0 - sy) as usize;
    let rows = (src_y1 - src_y0) as usize;
    for row in 0..rows {
        let s_idx = ((src_y0 as usize + row) * (src_w as usize) + (src_x0 as usize)) * 4;
        let d_idx = ((dst_y0 + row) * (out_w as usize) + dst_x0) * 4;
        if let (Some(s_row), Some(d_row)) = (
            src.get(s_idx..s_idx + row_bytes),
            dst.get_mut(d_idx..d_idx + row_bytes),
        ) {
            d_row.copy_from_slice(s_row);
        }
    }
}

fn composite_source_over(src: &[u8], dst: &mut [u8]) {
    for (s_px, d_px) in src
        .as_chunks::<4>()
        .0
        .iter()
        .zip(dst.as_chunks_mut::<4>().0.iter_mut())
    {
        let sa = s_px[3];
        if sa == 0 {
            continue;
        }
        if sa == 255 || d_px[3] == 0 {
            d_px.copy_from_slice(s_px);
            continue;
        }
        let sf = f32::from(sa) / 255.0;
        let df = f32::from(d_px[3]) / 255.0;
        let out_a = sf + df * (1.0 - sf);
        if out_a <= 0.0 {
            d_px.fill(0);
            continue;
        }
        for ch in 0..3 {
            let blended =
                (f32::from(s_px[ch]) * sf + f32::from(d_px[ch]) * df * (1.0 - sf)) / out_a;
            d_px[ch] = blended.round().clamp(0.0, 255.0) as u8;
        }
        d_px[3] = (out_a * 255.0).round().clamp(0.0, 255.0) as u8;
    }
}

fn rgba_to_alpha_color_with_alpha(rgba: [u8; 4], global_alpha: f64) -> AlphaColor<Srgb> {
    let a = (f64::from(rgba[3]) * global_alpha.clamp(0.0, 1.0))
        .round()
        .clamp(0.0, 255.0) as u8;
    AlphaColor::<Srgb>::from_rgba8(rgba[0], rgba[1], rgba[2], a)
}

fn format_css_color(rgba: [u8; 4]) -> String {
    if rgba[3] == 255 {
        format!("#{:02x}{:02x}{:02x}", rgba[0], rgba[1], rgba[2])
    } else {
        let a = f32::from(rgba[3]) / 255.0;
        format!("rgba({}, {}, {}, {:.3})", rgba[0], rgba[1], rgba[2], a)
    }
}

/// Parse a CSS color string (`#rgb`, `#rrggbb`, `#rrggbbaa`, `rgb()`, `rgba()`, or named).
pub(crate) fn parse_css_color(raw: &str) -> Option<[u8; 4]> {
    let trimmed = raw.trim().to_ascii_lowercase();
    if let Some(hex) = trimmed.strip_prefix('#') {
        return parse_hex_color(hex);
    }
    if let Some(inner) = trimmed
        .strip_prefix("rgba(")
        .or_else(|| trimmed.strip_prefix("rgb("))
        .and_then(|s| s.strip_suffix(')'))
    {
        return parse_rgb_fn(inner);
    }
    parse_named_color(&trimmed)
}

fn parse_hex_color(hex: &str) -> Option<[u8; 4]> {
    let bytes = hex.as_bytes();
    match bytes.len() {
        3 | 4 => {
            let r = parse_hex_nibble(bytes[0])? * 17;
            let g = parse_hex_nibble(bytes[1])? * 17;
            let b = parse_hex_nibble(bytes[2])? * 17;
            let a = if bytes.len() == 4 {
                parse_hex_nibble(bytes[3])? * 17
            } else {
                255
            };
            Some([r, g, b, a])
        }
        6 | 8 => {
            let r = u8::from_str_radix(hex.get(0..2)?, 16).ok()?;
            let g = u8::from_str_radix(hex.get(2..4)?, 16).ok()?;
            let b = u8::from_str_radix(hex.get(4..6)?, 16).ok()?;
            let a = if bytes.len() == 8 {
                u8::from_str_radix(hex.get(6..8)?, 16).ok()?
            } else {
                255
            };
            Some([r, g, b, a])
        }
        _ => None,
    }
}

fn parse_hex_nibble(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        _ => None,
    }
}

fn parse_rgb_fn(inner: &str) -> Option<[u8; 4]> {
    let parts: Vec<&str> = inner
        .split([',', '/', ' ', '\t'])
        .filter(|s| !s.is_empty())
        .collect();
    if parts.len() != 3 && parts.len() != 4 {
        return None;
    }
    let parse_chan = |s: &str| -> Option<u8> {
        let v = s.parse::<f32>().ok()?;
        v.is_finite().then_some(v.round().clamp(0.0, 255.0) as u8)
    };
    let r = parse_chan(parts[0])?;
    let g = parse_chan(parts[1])?;
    let b = parse_chan(parts[2])?;
    let a = if let Some(raw_a) = parts.get(3) {
        let v = raw_a.parse::<f32>().ok()?;
        if !v.is_finite() {
            return None;
        }
        (v.clamp(0.0, 1.0) * 255.0).round() as u8
    } else {
        255
    };
    Some([r, g, b, a])
}

fn parse_named_color(name: &str) -> Option<[u8; 4]> {
    let rgba = match name {
        "transparent" => [0, 0, 0, 0],
        "black" => [0, 0, 0, 255],
        "white" => [255, 255, 255, 255],
        "red" => [255, 0, 0, 255],
        "green" => [0, 128, 0, 255],
        "lime" => [0, 255, 0, 255],
        "blue" => [0, 0, 255, 255],
        "yellow" => [255, 255, 0, 255],
        "cyan" | "aqua" => [0, 255, 255, 255],
        "magenta" | "fuchsia" => [255, 0, 255, 255],
        "orange" => [255, 165, 0, 255],
        "purple" => [128, 0, 128, 255],
        "gray" | "grey" => [128, 128, 128, 255],
        "silver" => [192, 192, 192, 255],
        "maroon" => [128, 0, 0, 255],
        "navy" => [0, 0, 128, 255],
        "teal" => [0, 128, 128, 255],
        "olive" => [128, 128, 0, 255],
        _ => return None,
    };
    Some(rgba)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn canvas_is_lazy_and_enforces_bounds() {
        let canvas = Canvas2D::new(64, 64);
        assert!(canvas.is_ok());
        if let Ok(c) = canvas {
            assert!(!c.is_allocated());
            assert!(c.is_origin_clean());
        }
        assert!(Canvas2D::new(0, 10).is_err());
        assert!(Canvas2D::new(MAX_CANVAS_DIM + 1, 10).is_err());
    }

    #[test]
    fn canvas_fill_clear_path_and_taint() {
        let Ok(mut canvas) = Canvas2D::new(32, 32) else {
            return;
        };
        assert!(canvas.set_fill_style("#ff0000"));
        canvas.fill_rect(0.0, 0.0, 16.0, 16.0);
        assert!(canvas.is_allocated());
        canvas.clear_rect(4.0, 4.0, 4.0, 4.0);

        let Ok(img) = canvas.get_image_data(0, 0, 16, 16) else {
            return;
        };
        assert_eq!(&img.data[0..4], &[255, 0, 0, 255]);
        let cleared_idx = ((5 * 16 + 5) * 4) as usize;
        assert_eq!(&img.data[cleared_idx..cleared_idx + 4], &[0, 0, 0, 0]);

        canvas.mark_tainted();
        assert!(canvas.get_image_data(0, 0, 1, 1).is_err());
    }
}
