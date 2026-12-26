//! Bounded offscreen HTML5 `CanvasRenderingContext2D` state and rasterizer.

use vello_cpu::kurbo::BezPath;

use crate::error::CoreEngineError;

use super::color::{encode_rgba_bytes, encode_rgba_png_data_url, format_css_color};
use super::helpers::{
    append_arc_subpath, blit_region_rgba, checked_canvas_bytes, copy_region_rgba, normalize_rect,
    normalize_signed_span,
};
use super::paint::{
    CanvasScratch, DrawGeometry, DrawOp, ShadowSpec, apply_line_dash, as_axis_aligned_rect,
    clear_with_clip, multiply_affine, path_bounds, rect_to_path, render_draw_ops, transform_path,
};
use super::text::{build_text_path, measure_canvas_text};
use super::types::{
    CanvasCompositeOp, CanvasGradient, CanvasImageData, CanvasPaintStyle, CanvasPattern,
    CanvasPatternRepeat, CanvasState, CanvasTextMetrics, ClipRect, IDENTITY_TRANSFORM,
    MAX_CANVAS_DIM, MAX_CLIP_PATHS, MAX_LINE_DASH_LEN, MAX_PATH_ELEMENTS, MAX_PENDING_OPS,
    MAX_SHADOW_BLUR, MAX_STATE_STACK_DEPTH, resolve_css_color,
};

/// Bounded offscreen HTML5 Canvas 2D state and software rasterization surface.
///
/// The RGBA8 pixel buffer is allocated lazily when drawing or readback occurs,
/// and is strictly capped at [`MAX_CANVAS_DIM`] per axis and `MAX_CANVAS_BYTES` total.
#[derive(Debug, Clone)]
pub struct Canvas2D {
    width: u32,
    height: u32,
    origin_clean: bool,
    state: CanvasState,
    state_stack: Vec<CanvasState>,
    current_path: BezPath,
    pending_ops: Vec<DrawOp>,
    pixels: Option<Vec<u8>>,
    dirty_since_snapshot: bool,
    scratch: CanvasScratch,
}

impl Canvas2D {
    /// Create a new bounded `Canvas2D` context with the given pixel dimensions.
    ///
    /// Zero dimensions produce a valid empty surface; sizes exceeding limits return `Err`.
    pub fn new(width: u32, height: u32) -> Result<Self, CoreEngineError> {
        checked_canvas_bytes(width, height)?;
        Ok(Self {
            width,
            height,
            origin_clean: true,
            state: CanvasState::new(width, height),
            state_stack: Vec::new(),
            current_path: BezPath::new(),
            pending_ops: Vec::new(),
            pixels: None,
            dirty_since_snapshot: false,
            scratch: CanvasScratch::default(),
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
    /// Mark the canvas as tainted by cross-origin image data, blocking readback.
    pub fn mark_tainted(&mut self) {
        self.origin_clean = false;
    }

    /// Push a snapshot of the active drawing state onto the state stack.
    pub fn save(&mut self) {
        if self.state_stack.len() < MAX_STATE_STACK_DEPTH {
            self.state_stack.push(self.state.clone());
        }
    }

    /// Restore the most recently saved drawing state, if any.
    pub fn restore(&mut self) {
        if let Some(prev) = self.state_stack.pop() {
            self.state = prev;
        }
    }

    /// Return the current depth of the `save()` / `restore()` state stack.
    #[must_use]
    pub fn state_stack_depth(&self) -> usize {
        self.state_stack.len()
    }

    /// Replace the current 2D affine transform with `[a, b, c, d, e, f]`.
    pub fn set_transform(&mut self, a: f32, b: f32, c: f32, d: f32, e: f32, f: f32) {
        if [a, b, c, d, e, f].iter().all(|v| v.is_finite()) {
            self.state.transform = [a, b, c, d, e, f];
        }
    }

    /// Multiply the current 2D affine transform by `[a, b, c, d, e, f]`.
    pub fn transform(&mut self, a: f32, b: f32, c: f32, d: f32, e: f32, f: f32) {
        if [a, b, c, d, e, f].iter().all(|v| v.is_finite()) {
            self.state.transform = multiply_affine(self.state.transform, [a, b, c, d, e, f]);
        }
    }

    /// Reset the current 2D affine transform to the identity matrix.
    pub fn reset_transform(&mut self) {
        self.state.transform = IDENTITY_TRANSFORM;
    }

    /// Return the current 2D affine transform `[a, b, c, d, e, f]`.
    #[must_use]
    pub fn get_transform(&self) -> [f32; 6] {
        self.state.transform
    }

    /// Translate the current transform origin by `(tx, ty)`.
    pub fn translate(&mut self, tx: f32, ty: f32) {
        self.transform(1.0, 0.0, 0.0, 1.0, tx, ty);
    }

    /// Scale the current transform axes by `(sx, sy)`.
    pub fn scale(&mut self, sx: f32, sy: f32) {
        self.transform(sx, 0.0, 0.0, sy, 0.0, 0.0);
    }

    /// Rotate the current transform by `angle` radians clockwise.
    pub fn rotate(&mut self, angle: f32) {
        if !angle.is_finite() {
            return;
        }
        let (sin, cos) = angle.sin_cos();
        self.transform(cos, sin, -sin, cos, 0.0, 0.0);
    }

    /// Intersect the active clip region with the current path.
    pub fn clip(&mut self) {
        if self.current_path.elements().is_empty() {
            return;
        }
        let transformed = self.apply_transform(&self.current_path);
        if let Some(rect) = as_axis_aligned_rect(&transformed) {
            self.state.clip_rect = self.state.clip_rect.intersect(rect);
            return;
        }
        if let Some(bounds) = path_bounds(&transformed) {
            self.state.clip_rect = self.state.clip_rect.intersect(bounds);
        }
        if self.state.clip_paths.len() < MAX_CLIP_PATHS {
            self.state.clip_paths.push(transformed);
        }
    }

    /// Return the active clip bounding rectangle in device coordinates.
    #[must_use]
    pub fn clip_rect(&self) -> ClipRect {
        self.state.clip_rect
    }
    /// Current CSS color string for `fillStyle`.
    #[must_use]
    pub fn fill_style(&self) -> &str {
        &self.state.fill_style_str
    }

    /// Update `fillStyle` from a CSS color string. Ignores invalid values per spec.
    pub fn set_fill_style(&mut self, css: &str) -> bool {
        let Some(rgba) = resolve_css_color(css) else {
            return false;
        };
        self.state.fill_paint = CanvasPaintStyle::Solid(rgba);
        self.state.fill_style_str = format_css_color(rgba);
        true
    }

    /// Set a gradient or pattern as the active `fillStyle`.
    pub fn set_fill_paint_style(&mut self, style: CanvasPaintStyle) {
        self.state.fill_style_str = format_css_color(style.representative_color());
        self.state.fill_paint = style;
    }

    /// Return the active fill paint style.
    #[must_use]
    pub fn fill_paint_style(&self) -> &CanvasPaintStyle {
        &self.state.fill_paint
    }
    /// Current CSS color string for `strokeStyle`.
    #[must_use]
    pub fn stroke_style(&self) -> &str {
        &self.state.stroke_style_str
    }

    /// Update `strokeStyle` from a CSS color string. Ignores invalid values per spec.
    pub fn set_stroke_style(&mut self, css: &str) -> bool {
        let Some(rgba) = resolve_css_color(css) else {
            return false;
        };
        self.state.stroke_paint = CanvasPaintStyle::Solid(rgba);
        self.state.stroke_style_str = format_css_color(rgba);
        true
    }

    /// Set a gradient or pattern as the active `strokeStyle`.
    pub fn set_stroke_paint_style(&mut self, style: CanvasPaintStyle) {
        self.state.stroke_style_str = format_css_color(style.representative_color());
        self.state.stroke_paint = style;
    }

    /// Return the active stroke paint style.
    #[must_use]
    pub fn stroke_paint_style(&self) -> &CanvasPaintStyle {
        &self.state.stroke_paint
    }

    /// Create a linear gradient between `(x0, y0)` and `(x1, y1)`.
    #[must_use]
    pub fn create_linear_gradient(&self, x0: f64, y0: f64, x1: f64, y1: f64) -> CanvasGradient {
        CanvasGradient::linear(x0, y0, x1, y1)
    }

    /// Create a radial gradient between `(x0, y0, r0)` and `(x1, y1, r1)`.
    #[must_use]
    pub fn create_radial_gradient(
        &self,
        x0: f64,
        y0: f64,
        r0: f64,
        x1: f64,
        y1: f64,
        r1: f64,
    ) -> CanvasGradient {
        CanvasGradient::radial(x0, y0, r0, x1, y1, r1)
    }

    /// Create a repeating RGBA8 image pattern.
    pub fn create_pattern(
        &self,
        width: u32,
        height: u32,
        data: Vec<u8>,
        repeat: CanvasPatternRepeat,
    ) -> Result<CanvasPattern, CoreEngineError> {
        CanvasPattern::new(width, height, data, repeat)
    }

    /// Current stroke line width in CSS pixels.
    #[must_use]
    pub fn line_width(&self) -> f64 {
        self.state.line_width
    }
    /// Update `lineWidth`. Ignores non-finite or non-positive values per spec.
    pub fn set_line_width(&mut self, width: f64) {
        if width.is_finite() && width > 0.0 {
            self.state.line_width = width.min(f64::from(MAX_CANVAS_DIM));
        }
    }
    /// Return the active dash pattern segments.
    #[must_use]
    pub fn line_dash(&self) -> &[f64] {
        &self.state.line_dash
    }

    /// Set the stroke dash pattern. Ignores non-finite or negative segments per spec.
    pub fn set_line_dash(&mut self, segments: Vec<f64>) {
        if segments.len() > MAX_LINE_DASH_LEN {
            return;
        }
        if segments.iter().any(|s| !s.is_finite() || *s < 0.0) {
            return;
        }
        self.state.line_dash = segments;
    }

    /// Return the current stroke dash offset.
    #[must_use]
    pub fn line_dash_offset(&self) -> f64 {
        self.state.line_dash_offset
    }
    /// Update `lineDashOffset` when finite.
    pub fn set_line_dash_offset(&mut self, offset: f64) {
        if offset.is_finite() {
            self.state.line_dash_offset = offset;
        }
    }
    /// Current `globalAlpha` multiplier (`0.0..=1.0`).
    #[must_use]
    pub fn global_alpha(&self) -> f64 {
        self.state.global_alpha
    }
    /// Update `globalAlpha`. Ignores non-finite or out-of-range values per spec.
    pub fn set_global_alpha(&mut self, alpha: f64) {
        if alpha.is_finite() && (0.0..=1.0).contains(&alpha) {
            self.state.global_alpha = alpha;
        }
    }
    /// Return the current `globalCompositeOperation`.
    #[must_use]
    pub fn global_composite_operation(&self) -> CanvasCompositeOp {
        self.state.composite_op
    }
    /// Set the active `globalCompositeOperation`.
    pub fn set_global_composite_operation(&mut self, op: CanvasCompositeOp) {
        self.state.composite_op = op;
    }
    /// Return the current CSS `font` string.
    #[must_use]
    pub fn font(&self) -> &str {
        &self.state.font
    }

    /// Update the active CSS `font` string if non-empty.
    pub fn set_font(&mut self, css: &str) {
        let trimmed = css.trim();
        if !trimmed.is_empty() && trimmed.len() <= 256 {
            self.state.font = trimmed.to_owned();
        }
    }

    /// Return the current `shadowColor` CSS string.
    #[must_use]
    pub fn shadow_color(&self) -> &str {
        &self.state.shadow_color_str
    }

    /// Update `shadowColor` from a CSS color string.
    pub fn set_shadow_color(&mut self, css: &str) -> bool {
        let Some(rgba) = resolve_css_color(css) else {
            return false;
        };
        self.state.shadow_color = rgba;
        self.state.shadow_color_str = format_css_color(rgba);
        true
    }

    /// Return the current `shadowBlur` radius.
    #[must_use]
    pub fn shadow_blur(&self) -> f64 {
        self.state.shadow_blur
    }
    /// Update `shadowBlur`, ignoring non-finite or negative values.
    pub fn set_shadow_blur(&mut self, blur: f64) {
        if blur.is_finite() && blur >= 0.0 {
            self.state.shadow_blur = blur.min(MAX_SHADOW_BLUR);
        }
    }
    /// Return the current `shadowOffsetX`.
    #[must_use]
    pub fn shadow_offset_x(&self) -> f64 {
        self.state.shadow_offset_x
    }
    /// Update `shadowOffsetX` when finite.
    pub fn set_shadow_offset_x(&mut self, offset_x: f64) {
        if offset_x.is_finite() {
            self.state.shadow_offset_x = offset_x;
        }
    }
    /// Return the current `shadowOffsetY`.
    #[must_use]
    pub fn shadow_offset_y(&self) -> f64 {
        self.state.shadow_offset_y
    }
    /// Update `shadowOffsetY` when finite.
    pub fn set_shadow_offset_y(&mut self, offset_y: f64) {
        if offset_y.is_finite() {
            self.state.shadow_offset_y = offset_y;
        }
    }

    /// Measure `text` using shaping metrics for the active `font`.
    #[must_use]
    pub fn measure_text(&self, text: &str) -> CanvasTextMetrics {
        measure_canvas_text(text, &self.state.font)
    }

    /// Fill `text` at baseline `(x, y)` with optional horizontal `max_width` compression.
    pub fn fill_text(&mut self, text: &str, x: f64, y: f64, max_width: Option<f64>) {
        let raw_path = build_text_path(text, &self.state.font, x, y, max_width);
        if raw_path.elements().is_empty() {
            return;
        }
        let path = self.apply_transform(&raw_path);
        let op = self.build_draw_op(DrawGeometry::FillPath(path), self.state.fill_paint.clone());
        self.push_draw_op(op);
    }

    /// Stroke `text` at baseline `(x, y)` with optional horizontal `max_width` compression.
    pub fn stroke_text(&mut self, text: &str, x: f64, y: f64, max_width: Option<f64>) {
        let raw_path = build_text_path(text, &self.state.font, x, y, max_width);
        if raw_path.elements().is_empty() {
            return;
        }
        let path = self.prepare_stroke_path(&raw_path);
        let op = self.build_draw_op(
            DrawGeometry::StrokePath {
                path,
                line_width: self.state.line_width,
            },
            self.state.stroke_paint.clone(),
        );
        self.push_draw_op(op);
    }

    /// Fill a rectangle with the current `fillStyle`.
    pub fn fill_rect(&mut self, x: f64, y: f64, width: f64, height: f64) {
        let Some(rect) = normalize_rect(x, y, width, height) else {
            return;
        };
        let geom = if self.state.transform == IDENTITY_TRANSFORM {
            DrawGeometry::FillRect(rect)
        } else {
            DrawGeometry::FillPath(transform_path(&rect_to_path(rect), self.state.transform))
        };
        let op = self.build_draw_op(geom, self.state.fill_paint.clone());
        self.push_draw_op(op);
    }

    /// Stroke a rectangle outline with the current `strokeStyle` and `lineWidth`.
    pub fn stroke_rect(&mut self, x: f64, y: f64, width: f64, height: f64) {
        let Some(rect) = normalize_rect(x, y, width, height) else {
            return;
        };
        let geom = if self.state.transform == IDENTITY_TRANSFORM && self.state.line_dash.is_empty()
        {
            DrawGeometry::StrokeRect {
                rect,
                line_width: self.state.line_width,
            }
        } else {
            let transformed = transform_path(&rect_to_path(rect), self.state.transform);
            let dashed = apply_line_dash(
                &transformed,
                &self.state.line_dash,
                self.state.line_dash_offset,
            );
            DrawGeometry::StrokePath {
                path: dashed,
                line_width: self.state.line_width,
            }
        };
        let op = self.build_draw_op(geom, self.state.stroke_paint.clone());
        self.push_draw_op(op);
    }

    /// Clear a rectangle to transparent black (`rgba(0, 0, 0, 0)`).
    pub fn clear_rect(&mut self, x: f64, y: f64, width: f64, height: f64) {
        if self.width == 0 || self.height == 0 {
            return;
        }
        let Some(rect) = normalize_rect(x, y, width, height) else {
            return;
        };
        let clip = self.state.clip_rect;
        let has_clip = !self.state.clip_paths.is_empty()
            || clip.x0 > 0.0
            || clip.y0 > 0.0
            || clip.x1 < f64::from(self.width)
            || clip.y1 < f64::from(self.height);
        let full_clear = rect.x0 <= 0.0
            && rect.y0 <= 0.0
            && rect.x1 >= f64::from(self.width)
            && rect.y1 >= f64::from(self.height)
            && self.state.transform == IDENTITY_TRANSFORM
            && !has_clip;
        if full_clear {
            self.pending_ops.clear();
            if let Some(pixels) = self.pixels.as_mut() {
                pixels.fill(0);
                self.dirty_since_snapshot = true;
            }
            return;
        }
        self.flush_pending();
        let Some(pixels) = self.pixels.as_mut() else {
            return;
        };
        let geom = if self.state.transform == IDENTITY_TRANSFORM {
            DrawGeometry::FillRect(rect)
        } else {
            DrawGeometry::FillPath(transform_path(&rect_to_path(rect), self.state.transform))
        };
        clear_with_clip(
            pixels,
            self.width,
            self.height,
            &geom,
            clip,
            &self.state.clip_paths,
            &mut self.scratch,
        );
        self.dirty_since_snapshot = true;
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
        append_arc_subpath(
            &mut self.current_path,
            x,
            y,
            radius,
            start_angle,
            end_angle,
            anticlockwise,
        );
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
        let path = self.apply_transform(&self.current_path);
        let op = self.build_draw_op(DrawGeometry::FillPath(path), self.state.fill_paint.clone());
        self.push_draw_op(op);
    }

    /// Stroke the current path using `strokeStyle` and `lineWidth`.
    pub fn stroke(&mut self) {
        if self.current_path.elements().is_empty() {
            return;
        }
        let path = self.prepare_stroke_path(&self.current_path);
        let op = self.build_draw_op(
            DrawGeometry::StrokePath {
                path,
                line_width: self.state.line_width,
            },
            self.state.stroke_paint.clone(),
        );
        self.push_draw_op(op);
    }

    /// Write raw RGBA8 pixel bytes into the canvas buffer at `(dx, dy)`.
    pub fn put_image_data(&mut self, img_w: u32, img_h: u32, data: &[u8], dx: i32, dy: i32) {
        if self.width == 0 || self.height == 0 || img_w == 0 || img_h == 0 {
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
        if blit_region_rgba(data, img_w, img_h, dst, self.width, self.height, dx, dy) {
            self.dirty_since_snapshot = true;
        }
    }

    /// Flush pending draw ops and clone the allocated RGBA8 backing buffer for compositing.
    pub fn snapshot_rgba(&mut self) -> Option<(u32, u32, Vec<u8>)> {
        self.flush_pending();
        self.pixels
            .as_ref()
            .map(|px| (self.width, self.height, px.clone()))
    }

    /// Flush and clone the RGBA8 buffer only if modified since the last snapshot.
    pub fn take_snapshot_if_dirty(&mut self) -> Option<(u32, u32, Vec<u8>)> {
        if !self.dirty_since_snapshot {
            return None;
        }
        self.dirty_since_snapshot = false;
        self.snapshot_rgba()
    }

    fn clean_pixels(&mut self) -> Result<&[u8], CoreEngineError> {
        self.require_origin_clean()?;
        self.flush_pending();
        self.ensure_pixel_buffer();
        self.pixels
            .as_deref()
            .ok_or_else(|| CoreEngineError::Paint("canvas backing buffer unavailable".into()))
    }

    /// Encode canvas RGBA8 pixels to PNG or JPEG bytes with optional quality.
    pub fn to_encoded_bytes(
        &mut self,
        mime: &str,
        quality: Option<f64>,
    ) -> Result<(Vec<u8>, &'static str), CoreEngineError> {
        let (w, h) = (self.width, self.height);
        encode_rgba_bytes(self.clean_pixels()?, w, h, mime, quality)
    }

    /// Encode canvas RGBA8 pixels to a PNG or JPEG data URL.
    pub fn to_data_url(&mut self, mime: &str) -> Result<String, CoreEngineError> {
        self.require_origin_clean()?;
        if self.width == 0 || self.height == 0 {
            return Ok("data:,".to_owned());
        }
        let (w, h) = (self.width, self.height);
        encode_rgba_png_data_url(self.clean_pixels()?, w, h, mime)
    }

    /// Read back an RGBA8 pixel rectangle, failing closed if the canvas is origin-tainted.
    pub fn get_image_data(
        &mut self,
        sx: i32,
        sy: i32,
        sw: i32,
        sh: i32,
    ) -> Result<CanvasImageData, CoreEngineError> {
        self.require_origin_clean()?;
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

    fn build_draw_op(&self, geometry: DrawGeometry, paint: CanvasPaintStyle) -> DrawOp {
        let has_shadow = self.state.shadow_color[3] > 0
            && (self.state.shadow_blur > 0.0
                || self.state.shadow_offset_x != 0.0
                || self.state.shadow_offset_y != 0.0);
        let shadow = has_shadow.then_some(ShadowSpec {
            color: self.state.shadow_color,
            blur: self.state.shadow_blur,
            offset_x: self.state.shadow_offset_x,
            offset_y: self.state.shadow_offset_y,
        });
        DrawOp {
            geometry,
            paint,
            global_alpha: self.state.global_alpha,
            composite_op: self.state.composite_op,
            clip_rect: self.state.clip_rect,
            clip_paths: self.state.clip_paths.clone(),
            shadow,
        }
    }

    fn apply_transform(&self, path: &BezPath) -> BezPath {
        if self.state.transform == IDENTITY_TRANSFORM {
            path.clone()
        } else {
            transform_path(path, self.state.transform)
        }
    }

    fn prepare_stroke_path(&self, raw: &BezPath) -> BezPath {
        let transformed = self.apply_transform(raw);
        if self.state.line_dash.is_empty() {
            transformed
        } else {
            apply_line_dash(
                &transformed,
                &self.state.line_dash,
                self.state.line_dash_offset,
            )
        }
    }

    fn require_origin_clean(&self) -> Result<(), CoreEngineError> {
        if self.origin_clean {
            Ok(())
        } else {
            Err(CoreEngineError::ActionRejected(
                "SecurityError: canvas is tainted by cross-origin data".to_owned(),
            ))
        }
    }

    fn push_draw_op(&mut self, op: DrawOp) {
        if self.width == 0 || self.height == 0 {
            return;
        }
        self.dirty_since_snapshot = true;
        self.pending_ops.push(op);
        if self.pending_ops.len() >= MAX_PENDING_OPS {
            self.flush_pending();
        }
    }

    fn ensure_pixel_buffer(&mut self) {
        if self.width > 0
            && self.height > 0
            && self.pixels.is_none()
            && let Ok(byte_len) = checked_canvas_bytes(self.width, self.height)
        {
            self.pixels = Some(vec![0u8; byte_len]);
        }
    }

    fn flush_pending(&mut self) {
        if self.pending_ops.is_empty() {
            return;
        }
        self.ensure_pixel_buffer();
        let Some(dst) = self.pixels.as_mut() else {
            self.pending_ops.clear();
            return;
        };
        render_draw_ops(
            dst,
            self.width,
            self.height,
            &self.pending_ops,
            &mut self.scratch,
        );
        self.pending_ops.clear();
        self.scratch.release_large_buffers();
    }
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
        let Ok(mut empty) = Canvas2D::new(0, 10) else {
            panic!("zero-sized canvas must succeed");
        };
        assert!(!empty.is_allocated());
        assert_eq!(empty.byte_len(), 0);
        empty.fill_rect(0.0, 0.0, 10.0, 10.0);
        empty.clear_rect(0.0, 0.0, 10.0, 10.0);
        assert_eq!(
            empty.to_data_url("image/png").ok().as_deref(),
            Some("data:,")
        );
        assert!(Canvas2D::new(1280, 0).is_ok());
        assert!(Canvas2D::new(MAX_CANVAS_DIM + 1, 10).is_err());
    }

    #[test]
    fn canvas_fill_clear_path_and_taint() {
        let Ok(mut canvas) = Canvas2D::new(32, 32) else {
            return;
        };
        assert!(canvas.set_fill_style("#ff0000"));
        canvas.fill_rect(0.0, 0.0, 16.0, 16.0);
        assert!(!canvas.is_allocated());
        canvas.clear_rect(4.0, 4.0, 4.0, 4.0);
        assert!(canvas.is_allocated());

        let Ok(img) = canvas.get_image_data(0, 0, 16, 16) else {
            return;
        };
        assert_eq!(&img.data[0..4], &[255, 0, 0, 255]);
        let cleared_idx = ((5 * 16 + 5) * 4) as usize;
        assert_eq!(&img.data[cleared_idx..cleared_idx + 4], &[0, 0, 0, 0]);

        canvas.mark_tainted();
        assert!(canvas.get_image_data(0, 0, 1, 1).is_err());
        assert!(canvas.to_data_url("image/png").is_err());
    }

    #[test]
    fn save_restore_preserves_state_stack() {
        let Ok(mut canvas) = Canvas2D::new(32, 32) else {
            return;
        };
        canvas.set_fill_style("#112233");
        canvas.set_global_alpha(0.5);
        canvas.set_global_composite_operation(CanvasCompositeOp::Multiply);
        canvas.set_font("bold 18px sans-serif");
        canvas.set_line_dash(vec![4.0, 2.0]);
        canvas.set_line_dash_offset(1.5);
        canvas.set_shadow_color("#0000ff");
        canvas.set_shadow_blur(6.0);
        canvas.set_shadow_offset_x(2.0);
        canvas.set_shadow_offset_y(3.0);
        canvas.translate(5.0, 7.0);
        canvas.save();
        assert_eq!(canvas.state_stack_depth(), 1);

        canvas.set_fill_style("#ff0000");
        canvas.set_global_alpha(1.0);
        canvas.set_global_composite_operation(CanvasCompositeOp::Screen);
        canvas.set_font("12px monospace");
        canvas.set_line_dash(vec![]);
        canvas.set_shadow_blur(0.0);
        canvas.scale(2.0, 3.0);

        canvas.restore();
        assert_eq!(canvas.state_stack_depth(), 0);
        assert_eq!(canvas.fill_style(), "#112233");
        assert_eq!(canvas.global_alpha(), 0.5);
        assert_eq!(
            canvas.global_composite_operation(),
            CanvasCompositeOp::Multiply
        );
        assert_eq!(canvas.font(), "bold 18px sans-serif");
        assert_eq!(canvas.line_dash(), &[4.0, 2.0]);
        assert_eq!(canvas.line_dash_offset(), 1.5);
        assert_eq!(canvas.shadow_color(), "#0000ff");
        assert_eq!(canvas.shadow_blur(), 6.0);
        assert_eq!(canvas.shadow_offset_x(), 2.0);
        assert_eq!(canvas.shadow_offset_y(), 3.0);
        assert_eq!(canvas.get_transform(), [1.0, 0.0, 0.0, 1.0, 5.0, 7.0]);
    }

    #[test]
    fn linear_and_radial_gradients_and_patterns_render() {
        let Ok(mut canvas) = Canvas2D::new(16, 8) else {
            return;
        };
        let mut grad = canvas.create_linear_gradient(0.0, 0.0, 16.0, 0.0);
        assert!(grad.add_color_stop(0.0, "#ff0000"));
        assert!(grad.add_color_stop(1.0, "#0000ff"));
        canvas.set_fill_paint_style(CanvasPaintStyle::LinearGradient(grad));
        canvas.fill_rect(0.0, 0.0, 16.0, 8.0);

        let Ok(img) = canvas.get_image_data(0, 0, 16, 8) else {
            return;
        };
        assert!(img.data[0] > img.data[2]);
        let right_idx = (15 * 4) as usize;
        assert!(img.data[right_idx + 2] > img.data[right_idx]);

        let mut rad = canvas.create_radial_gradient(4.0, 4.0, 0.0, 4.0, 4.0, 4.0);
        assert!(rad.add_color_stop(0.0, "#ffffff"));
        assert!(rad.add_color_stop(1.0, "#000000"));
        canvas.set_fill_paint_style(CanvasPaintStyle::RadialGradient(rad));
        canvas.fill_rect(0.0, 0.0, 8.0, 8.0);

        let tile = vec![0, 255, 0, 255, 255, 255, 0, 255];
        let pat = canvas.create_pattern(2, 1, tile, CanvasPatternRepeat::Repeat);
        assert!(pat.is_ok());
        if let Ok(p) = pat {
            assert_eq!(p.sample_pixel(2, 5), [0, 255, 0, 255]);
            assert_eq!(p.sample_pixel(3, 5), [255, 255, 0, 255]);
            canvas.set_fill_paint_style(CanvasPaintStyle::Pattern(p));
            canvas.fill_rect(0.0, 0.0, 4.0, 4.0);
        }
        let no_repeat =
            canvas.create_pattern(1, 1, vec![10, 20, 30, 255], CanvasPatternRepeat::NoRepeat);
        assert!(no_repeat.is_ok());
        if let Ok(p) = no_repeat {
            assert_eq!(p.sample_pixel(1, 0), [0, 0, 0, 0]);
        }
    }

    #[test]
    fn clip_intersects_active_region() {
        let Ok(mut canvas) = Canvas2D::new(16, 16) else {
            return;
        };
        canvas.begin_path();
        canvas.move_to(4.0, 4.0);
        canvas.line_to(10.0, 4.0);
        canvas.line_to(10.0, 10.0);
        canvas.line_to(4.0, 10.0);
        canvas.close_path();
        canvas.clip();

        canvas.set_fill_style("#00ff00");
        canvas.fill_rect(0.0, 0.0, 16.0, 16.0);
        let Ok(img) = canvas.get_image_data(0, 0, 16, 16) else {
            return;
        };
        assert_eq!(&img.data[0..4], &[0, 0, 0, 0]);
        let inside = ((6 * 16 + 6) * 4) as usize;
        assert_eq!(&img.data[inside..inside + 4], &[0, 255, 0, 255]);
    }

    #[test]
    fn composite_ops_and_text_metrics_and_data_url() {
        let Ok(mut canvas) = Canvas2D::new(32, 16) else {
            return;
        };
        canvas.set_font("16px sans-serif");
        let metrics = canvas.measure_text("office");
        assert!(metrics.width > 0.0);
        assert!(metrics.actual_bounding_box_ascent > 0.0);

        canvas.set_fill_style("#ff0000");
        canvas.fill_text("Hi", 2.0, 14.0, Some(28.0));

        canvas.set_global_composite_operation(CanvasCompositeOp::Copy);
        canvas.set_fill_style("#0000ff");
        canvas.fill_rect(0.0, 0.0, 4.0, 4.0);
        let Ok(img) = canvas.get_image_data(0, 0, 4, 4) else {
            return;
        };
        assert_eq!(&img.data[0..4], &[0, 0, 255, 255]);

        assert_eq!(
            CanvasCompositeOp::parse("multiply"),
            Some(CanvasCompositeOp::Multiply)
        );
        assert_eq!(CanvasCompositeOp::Screen.as_str(), "screen");

        let url = canvas.to_data_url("image/png");
        assert!(url.is_ok());
        if let Ok(s) = url {
            assert!(s.starts_with("data:image/png;base64,"));
        }
        assert!(canvas.to_data_url("image/unsupported").is_err());
    }

    #[test]
    fn dirty_snapshot_and_fast_color_parsing() {
        let Ok(mut canvas) = Canvas2D::new(16, 16) else {
            return;
        };
        assert!(canvas.take_snapshot_if_dirty().is_none());
        assert!(canvas.set_fill_style("#0f8"));
        assert_eq!(canvas.fill_style(), "#00ff88");
        assert!(canvas.set_fill_style("RGB(10, 20, 30)"));
        assert_eq!(canvas.fill_style(), "#0a141e");
        assert!(canvas.set_fill_style("rgba(255, 0, 128, 0.5)"));
        assert!(canvas.set_fill_style("red"));
        assert_eq!(canvas.fill_style(), "#ff0000");
        assert!(!canvas.set_fill_style("#12"));
        assert!(canvas.take_snapshot_if_dirty().is_none());

        canvas.fill_rect(0.0, 0.0, 4.0, 4.0);
        assert!(canvas.take_snapshot_if_dirty().is_some());
        assert!(canvas.take_snapshot_if_dirty().is_none());

        canvas.clear_rect(0.0, 0.0, 16.0, 16.0);
        let cleared = canvas.take_snapshot_if_dirty();
        assert!(cleared.is_some());
        if let Some((_, _, px)) = cleared {
            assert!(px.iter().all(|&b| b == 0));
        }
        assert!(canvas.take_snapshot_if_dirty().is_none());

        canvas.put_image_data(1, 1, &[1, 2, 3, 255], 0, 0);
        assert!(canvas.take_snapshot_if_dirty().is_some());
        assert!(canvas.take_snapshot_if_dirty().is_none());
    }
}
