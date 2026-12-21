//! Affine transforms, clipping, dash subdivision, paint sampling, shadows, and compositing.

use vello_cpu::color::{AlphaColor, Srgb};
use vello_cpu::kurbo::{BezPath, PathEl, Point, Rect as KRect, Stroke};
use vello_cpu::peniko::ImageAlphaType;
use vello_cpu::{Pixmap, RasterizerSettings, RenderContext, Resources, TargetInit};

use super::color::rgba_to_alpha_color_with_alpha;
use super::types::{
    CanvasCompositeOp, CanvasGradient, CanvasPaintStyle, CanvasPattern, ClipRect, MAX_PATH_ELEMENTS,
};

#[derive(Debug, Clone)]
pub(crate) struct ShadowSpec {
    pub(crate) color: [u8; 4],
    pub(crate) blur: f64,
    pub(crate) offset_x: f64,
    pub(crate) offset_y: f64,
}

#[derive(Debug, Clone)]
pub(crate) enum DrawGeometry {
    FillRect(KRect),
    StrokeRect { rect: KRect, line_width: f64 },
    FillPath(BezPath),
    StrokePath { path: BezPath, line_width: f64 },
}

#[derive(Debug, Clone)]
pub(crate) struct DrawOp {
    pub(crate) geometry: DrawGeometry,
    pub(crate) paint: CanvasPaintStyle,
    pub(crate) global_alpha: f64,
    pub(crate) composite_op: CanvasCompositeOp,
    pub(crate) clip_rect: ClipRect,
    pub(crate) clip_paths: Vec<BezPath>,
    pub(crate) shadow: Option<ShadowSpec>,
}

/// Multiply two 2D affine matrices `a * b` in `[a, b, c, d, e, f]` column-major layout.
#[must_use]
pub(crate) fn multiply_affine(lhs: [f32; 6], rhs: [f32; 6]) -> [f32; 6] {
    [
        lhs[0] * rhs[0] + lhs[2] * rhs[1],
        lhs[1] * rhs[0] + lhs[3] * rhs[1],
        lhs[0] * rhs[2] + lhs[2] * rhs[3],
        lhs[1] * rhs[2] + lhs[3] * rhs[3],
        lhs[0] * rhs[4] + lhs[2] * rhs[5] + lhs[4],
        lhs[1] * rhs[4] + lhs[3] * rhs[5] + lhs[5],
    ]
}

/// Apply a 2D affine transform to point `(x, y)`.
#[must_use]
pub(crate) fn transform_point(m: [f32; 6], x: f64, y: f64) -> Point {
    let a = f64::from(m[0]);
    let b = f64::from(m[1]);
    let c = f64::from(m[2]);
    let d = f64::from(m[3]);
    let e = f64::from(m[4]);
    let f = f64::from(m[5]);
    Point::new(a * x + c * y + e, b * x + d * y + f)
}

/// Apply a 2D affine transform to every point of `path`.
#[must_use]
pub(crate) fn transform_path(path: &BezPath, m: [f32; 6]) -> BezPath {
    let mut out = BezPath::new();
    for el in path.elements() {
        match *el {
            PathEl::MoveTo(p) => out.move_to(transform_point(m, p.x, p.y)),
            PathEl::LineTo(p) => out.line_to(transform_point(m, p.x, p.y)),
            PathEl::QuadTo(p1, p2) => out.quad_to(
                transform_point(m, p1.x, p1.y),
                transform_point(m, p2.x, p2.y),
            ),
            PathEl::CurveTo(p1, p2, p3) => out.curve_to(
                transform_point(m, p1.x, p1.y),
                transform_point(m, p2.x, p2.y),
                transform_point(m, p3.x, p3.y),
            ),
            PathEl::ClosePath => out.close_path(),
        }
    }
    out
}

/// Convert a rectangle into a closed [`BezPath`].
#[must_use]
pub(crate) fn rect_to_path(rect: KRect) -> BezPath {
    let mut p = BezPath::new();
    p.move_to((rect.x0, rect.y0));
    p.line_to((rect.x1, rect.y0));
    p.line_to((rect.x1, rect.y1));
    p.line_to((rect.x0, rect.y1));
    p.close_path();
    p
}

/// Compute axis-aligned bounding box for a [`BezPath`].
#[must_use]
pub(crate) fn path_bounds(path: &BezPath) -> Option<ClipRect> {
    let mut min_x = f64::INFINITY;
    let mut min_y = f64::INFINITY;
    let mut max_x = f64::NEG_INFINITY;
    let mut max_y = f64::NEG_INFINITY;
    let mut saw_point = false;

    let mut include = |p: Point| {
        if p.x.is_finite() && p.y.is_finite() {
            min_x = min_x.min(p.x);
            min_y = min_y.min(p.y);
            max_x = max_x.max(p.x);
            max_y = max_y.max(p.y);
            saw_point = true;
        }
    };

    for el in path.elements() {
        match *el {
            PathEl::MoveTo(p) | PathEl::LineTo(p) => include(p),
            PathEl::QuadTo(p1, p2) => {
                include(p1);
                include(p2);
            }
            PathEl::CurveTo(p1, p2, p3) => {
                include(p1);
                include(p2);
                include(p3);
            }
            PathEl::ClosePath => {}
        }
    }
    saw_point.then_some(ClipRect {
        x0: min_x,
        y0: min_y,
        x1: max_x,
        y1: max_y,
    })
}

/// Subdivide line segments in `path` according to `dashes` and `dash_offset`.
#[must_use]
pub(crate) fn apply_line_dash(path: &BezPath, dashes: &[f64], dash_offset: f64) -> BezPath {
    if dashes.is_empty() {
        return path.clone();
    }
    let pattern: Vec<f64> = if dashes.len().is_multiple_of(2) {
        dashes.to_vec()
    } else {
        let mut doubled = dashes.to_vec();
        doubled.extend_from_slice(dashes);
        doubled
    };
    let total_len: f64 = pattern.iter().sum();
    if !total_len.is_finite() || total_len <= 1e-6 {
        return path.clone();
    }
    let mut out = BezPath::new();
    let mut cursor = Point::ZERO;
    let mut subpath_start = Point::ZERO;
    let start_offset = dash_offset.rem_euclid(total_len);
    let mut state = DashCursor::new(&pattern, start_offset);

    for el in path.elements() {
        if out.elements().len() >= MAX_PATH_ELEMENTS {
            break;
        }
        match *el {
            PathEl::MoveTo(p) => {
                cursor = p;
                subpath_start = p;
                state = DashCursor::new(&pattern, start_offset);
            }
            PathEl::LineTo(p) => {
                emit_dashed_segment(cursor, p, &pattern, &mut state, &mut out);
                cursor = p;
            }
            PathEl::ClosePath => {
                emit_dashed_segment(cursor, subpath_start, &pattern, &mut state, &mut out);
                cursor = subpath_start;
            }
            PathEl::QuadTo(_, p2) => {
                emit_dashed_segment(cursor, p2, &pattern, &mut state, &mut out);
                cursor = p2;
            }
            PathEl::CurveTo(_, _, p3) => {
                emit_dashed_segment(cursor, p3, &pattern, &mut state, &mut out);
                cursor = p3;
            }
        }
    }
    out
}

struct DashCursor {
    idx: usize,
    remaining: f64,
    drawing: bool,
}

impl DashCursor {
    fn new(pattern: &[f64], mut offset: f64) -> Self {
        let mut idx = 0usize;
        let mut drawing = true;
        while idx < pattern.len() && offset >= pattern[idx] {
            offset -= pattern[idx];
            drawing = !drawing;
            idx += 1;
        }
        let safe_idx = idx % pattern.len();
        Self {
            idx: safe_idx,
            remaining: (pattern[safe_idx] - offset).max(0.0),
            drawing,
        }
    }

    fn advance(&mut self, pattern: &[f64]) {
        self.idx = (self.idx + 1) % pattern.len();
        self.drawing = !self.drawing;
        self.remaining = pattern[self.idx];
    }
}

fn emit_dashed_segment(
    start: Point,
    end: Point,
    pattern: &[f64],
    state: &mut DashCursor,
    out: &mut BezPath,
) {
    let dx = end.x - start.x;
    let dy = end.y - start.y;
    let seg_len = dx.hypot(dy);
    if !seg_len.is_finite() || seg_len <= 1e-6 {
        return;
    }
    let mut dist = 0.0;
    while dist < seg_len && out.elements().len() < MAX_PATH_ELEMENTS {
        if state.remaining <= 1e-6 {
            state.advance(pattern);
            continue;
        }
        let step = state.remaining.min(seg_len - dist);
        let t0 = dist / seg_len;
        let t1 = (dist + step) / seg_len;
        if state.drawing {
            let p0 = Point::new(start.x + dx * t0, start.y + dy * t0);
            let p1 = Point::new(start.x + dx * t1, start.y + dy * t1);
            out.move_to(p0);
            out.line_to(p1);
        }
        dist += step;
        state.remaining -= step;
    }
}

/// Rasterize a single [`DrawOp`] and composite it into `dst` (RGBA8, `width x height`).
pub(crate) fn render_draw_op(dst: &mut [u8], width: u32, height: u32, op: &DrawOp) {
    let (Ok(w_u16), Ok(h_u16)) = (u16::try_from(width), u16::try_from(height)) else {
        return;
    };
    let clip_mask = build_clip_mask(w_u16, h_u16, &op.clip_paths);

    let mut layer = match &op.paint {
        CanvasPaintStyle::Solid(rgba) => {
            let color = rgba_to_alpha_color_with_alpha(*rgba, op.global_alpha);
            rasterize_geometry_solid(w_u16, h_u16, &op.geometry, color)
        }
        CanvasPaintStyle::LinearGradient(grad) | CanvasPaintStyle::RadialGradient(grad) => {
            let mask = rasterize_geometry_mask(w_u16, h_u16, &op.geometry);
            shade_gradient(&mask, width, height, grad, op.global_alpha)
        }
        CanvasPaintStyle::Pattern(pat) => {
            let mask = rasterize_geometry_mask(w_u16, h_u16, &op.geometry);
            shade_pattern(&mask, width, height, pat, op.global_alpha)
        }
    };

    apply_clip(
        &mut layer,
        width,
        height,
        op.clip_rect,
        clip_mask.as_deref(),
    );

    if let Some(shadow) = &op.shadow {
        let mut combined = build_shadow_layer(
            dst.len(),
            width,
            height,
            w_u16,
            h_u16,
            op,
            shadow,
            clip_mask.as_deref(),
        );
        composite_buffer(&layer, &mut combined, CanvasCompositeOp::SourceOver);
        composite_buffer(&combined, dst, op.composite_op);
    } else {
        composite_buffer(&layer, dst, op.composite_op);
    }
}

/// Clear pixels covered by `geom` while honoring `clip_rect` and nested `clip_paths`.
pub(crate) fn clear_with_clip(
    dst: &mut [u8],
    width: u32,
    height: u32,
    geom: &DrawGeometry,
    clip_rect: ClipRect,
    clip_paths: &[BezPath],
) {
    if let DrawGeometry::FillRect(rect) = *geom
        && clip_paths.is_empty()
    {
        let x0 = (rect.x0.max(clip_rect.x0).floor().max(0.0) as u32).min(width);
        let y0 = (rect.y0.max(clip_rect.y0).floor().max(0.0) as u32).min(height);
        let x1 = (rect.x1.min(clip_rect.x1).ceil().max(0.0) as u32).min(width);
        let y1 = (rect.y1.min(clip_rect.y1).ceil().max(0.0) as u32).min(height);
        for py in y0..y1 {
            let row_start = (py as usize)
                .saturating_mul(width as usize)
                .saturating_mul(4);
            let start = row_start.saturating_add((x0 as usize).saturating_mul(4));
            let end = row_start.saturating_add((x1 as usize).saturating_mul(4));
            if let Some(slice) = dst.get_mut(start..end) {
                slice.fill(0);
            }
        }
        return;
    }
    let (Ok(w_u16), Ok(h_u16)) = (u16::try_from(width), u16::try_from(height)) else {
        return;
    };
    let clip_mask = build_clip_mask(w_u16, h_u16, clip_paths);
    let mut clear_mask = rasterize_geometry_mask(w_u16, h_u16, geom);
    apply_clip(
        &mut clear_mask,
        width,
        height,
        clip_rect,
        clip_mask.as_deref(),
    );
    composite_buffer(&clear_mask, dst, CanvasCompositeOp::DestinationOut);
}

fn build_clip_mask(w_u16: u16, h_u16: u16, clip_paths: &[BezPath]) -> Option<Vec<u8>> {
    let first = clip_paths.first()?;
    let mut mask = rasterize_geometry_mask(w_u16, h_u16, &DrawGeometry::FillPath(first.clone()));
    for cp in &clip_paths[1..] {
        let next = rasterize_geometry_mask(w_u16, h_u16, &DrawGeometry::FillPath(cp.clone()));
        for (m_px, n_px) in mask
            .as_chunks_mut::<4>()
            .0
            .iter_mut()
            .zip(next.as_chunks::<4>().0.iter())
        {
            m_px[3] = ((u16::from(m_px[3]) * u16::from(n_px[3]) + 127) / 255) as u8;
        }
    }
    Some(mask)
}

#[allow(clippy::too_many_arguments)]
fn build_shadow_layer(
    buf_len: usize,
    width: u32,
    height: u32,
    w_u16: u16,
    h_u16: u16,
    op: &DrawOp,
    shadow: &ShadowSpec,
    clip_mask: Option<&[u8]>,
) -> Vec<u8> {
    let shifted = shift_geometry(&op.geometry, shadow.offset_x, shadow.offset_y);
    let mask = rasterize_geometry_mask(w_u16, h_u16, &shifted);
    let blurred = if shadow.blur > 0.5 {
        box_blur_alpha(&mask, width, height, (shadow.blur.round() as usize).min(16))
    } else {
        mask
    };
    let mut shadow_layer = vec![0u8; buf_len];
    let sa_mul = (f64::from(shadow.color[3]) / 255.0) * op.global_alpha.clamp(0.0, 1.0);
    for (m_px, s_px) in blurred
        .as_chunks::<4>()
        .0
        .iter()
        .zip(shadow_layer.as_chunks_mut::<4>().0.iter_mut())
    {
        let alpha = (f64::from(m_px[3]) * sa_mul).round().clamp(0.0, 255.0) as u8;
        if alpha > 0 {
            s_px[0] = shadow.color[0];
            s_px[1] = shadow.color[1];
            s_px[2] = shadow.color[2];
            s_px[3] = alpha;
        }
    }
    apply_clip(&mut shadow_layer, width, height, op.clip_rect, clip_mask);
    shadow_layer
}

fn shift_geometry(geom: &DrawGeometry, dx: f64, dy: f64) -> DrawGeometry {
    let m = [1.0, 0.0, 0.0, 1.0, dx as f32, dy as f32];
    match geom {
        DrawGeometry::FillRect(r) => {
            DrawGeometry::FillRect(KRect::new(r.x0 + dx, r.y0 + dy, r.x1 + dx, r.y1 + dy))
        }
        DrawGeometry::StrokeRect { rect, line_width } => DrawGeometry::StrokeRect {
            rect: KRect::new(rect.x0 + dx, rect.y0 + dy, rect.x1 + dx, rect.y1 + dy),
            line_width: *line_width,
        },
        DrawGeometry::FillPath(p) => DrawGeometry::FillPath(transform_path(p, m)),
        DrawGeometry::StrokePath { path, line_width } => DrawGeometry::StrokePath {
            path: transform_path(path, m),
            line_width: *line_width,
        },
    }
}

fn rasterize_geometry_mask(w_u16: u16, h_u16: u16, geom: &DrawGeometry) -> Vec<u8> {
    let white = AlphaColor::<Srgb>::from_rgba8(255, 255, 255, 255);
    rasterize_geometry_solid(w_u16, h_u16, geom, white)
}

fn rasterize_geometry_solid(
    w_u16: u16,
    h_u16: u16,
    geom: &DrawGeometry,
    color: AlphaColor<Srgb>,
) -> Vec<u8> {
    let mut ctx = RenderContext::new(w_u16, h_u16);
    match geom {
        DrawGeometry::FillRect(rect) => {
            ctx.set_paint(color);
            ctx.fill_rect(rect);
        }
        DrawGeometry::StrokeRect { rect, line_width } => {
            ctx.set_stroke(Stroke::new(*line_width));
            ctx.set_paint(color);
            ctx.stroke_rect(rect);
        }
        DrawGeometry::FillPath(path) => {
            ctx.set_paint(color);
            ctx.fill_path(path);
        }
        DrawGeometry::StrokePath { path, line_width } => {
            ctx.set_stroke(Stroke::new(*line_width));
            ctx.set_paint(color);
            ctx.stroke_path(path);
        }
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
    target.take_rgba8(ImageAlphaType::Alpha)
}

fn shade_gradient(
    mask: &[u8],
    width: u32,
    height: u32,
    grad: &CanvasGradient,
    global_alpha: f64,
) -> Vec<u8> {
    let mut out = vec![0u8; mask.len()];
    let ga = global_alpha.clamp(0.0, 1.0) as f32;
    for py in 0..height {
        for px in 0..width {
            let idx = ((py as usize) * (width as usize) + (px as usize)) * 4;
            let ma = mask.get(idx + 3).copied().unwrap_or(0);
            if ma == 0 {
                continue;
            }
            let x = f64::from(px) + 0.5;
            let y = f64::from(py) + 0.5;
            let t = eval_gradient_t(grad, x, y);
            let c = grad.sample_at(t);
            let a = (f32::from(c[3]) * (f32::from(ma) / 255.0) * ga)
                .round()
                .clamp(0.0, 255.0) as u8;
            if let Some(dst) = out.get_mut(idx..idx + 4) {
                dst.copy_from_slice(&[c[0], c[1], c[2], a]);
            }
        }
    }
    out
}

fn eval_gradient_t(grad: &CanvasGradient, x: f64, y: f64) -> f32 {
    match *grad {
        CanvasGradient::Linear { x0, y0, x1, y1, .. } => {
            let dx = x1 - x0;
            let dy = y1 - y0;
            let len_sq = dx * dx + dy * dy;
            if len_sq <= 1e-9 {
                0.0
            } else {
                (((x - x0) * dx + (y - y0) * dy) / len_sq).clamp(0.0, 1.0) as f32
            }
        }
        CanvasGradient::Radial {
            x0,
            y0,
            r0,
            x1,
            y1,
            r1,
            ..
        } => {
            let dx = x1 - x0;
            let dy = y1 - y0;
            let dr = r1 - r0;
            let fx = x - x0;
            let fy = y - y0;
            let a = dx * dx + dy * dy - dr * dr;
            let b_half = dx * fx + dy * fy + r0 * dr;
            let c = fx * fx + fy * fy - r0 * r0;
            let t = if a.abs() <= 1e-12 {
                if b_half.abs() <= 1e-12 {
                    return 0.0;
                }
                let root = c / (2.0 * b_half);
                if r0 + root * dr >= 0.0 {
                    root
                } else {
                    return 0.0;
                }
            } else {
                let disc = b_half * b_half - a * c;
                if disc < 0.0 {
                    return 0.0;
                }
                let sqrt_disc = disc.sqrt();
                let r_a = (b_half + sqrt_disc) / a;
                let r_b = (b_half - sqrt_disc) / a;
                let (hi, lo) = if r_a >= r_b { (r_a, r_b) } else { (r_b, r_a) };
                if r0 + hi * dr >= 0.0 {
                    hi
                } else if r0 + lo * dr >= 0.0 {
                    lo
                } else {
                    return 0.0;
                }
            };
            t.clamp(0.0, 1.0) as f32
        }
    }
}

fn shade_pattern(
    mask: &[u8],
    width: u32,
    height: u32,
    pat: &CanvasPattern,
    global_alpha: f64,
) -> Vec<u8> {
    let mut out = vec![0u8; mask.len()];
    let ga = global_alpha.clamp(0.0, 1.0) as f32;
    for py in 0..height {
        for px in 0..width {
            let idx = ((py as usize) * (width as usize) + (px as usize)) * 4;
            let ma = mask.get(idx + 3).copied().unwrap_or(0);
            if ma == 0 {
                continue;
            }
            let c = pat.sample_pixel(px as i32, py as i32);
            let a = (f32::from(c[3]) * (f32::from(ma) / 255.0) * ga)
                .round()
                .clamp(0.0, 255.0) as u8;
            if let Some(dst) = out.get_mut(idx..idx + 4) {
                dst.copy_from_slice(&[c[0], c[1], c[2], a]);
            }
        }
    }
    out
}

fn apply_clip(
    layer: &mut [u8],
    width: u32,
    height: u32,
    clip_rect: ClipRect,
    clip_mask: Option<&[u8]>,
) {
    let cx0 = clip_rect.x0.floor().max(0.0) as u32;
    let cy0 = clip_rect.y0.floor().max(0.0) as u32;
    let cx1 = clip_rect.x1.ceil().max(0.0) as u32;
    let cy1 = clip_rect.y1.ceil().max(0.0) as u32;
    for py in 0..height {
        let inside_y = py >= cy0 && py < cy1;
        for px in 0..width {
            let idx = ((py as usize) * (width as usize) + (px as usize)) * 4;
            if !inside_y || px < cx0 || px >= cx1 {
                if let Some(p) = layer.get_mut(idx..idx + 4) {
                    p.fill(0);
                }
                continue;
            }
            if let Some(cm) = clip_mask {
                let ca = cm.get(idx + 3).copied().unwrap_or(0);
                if let Some(a) = layer.get_mut(idx + 3) {
                    *a = ((u16::from(*a) * u16::from(ca) + 127) / 255) as u8;
                    if *a == 0
                        && let Some(p) = layer.get_mut(idx..idx + 4)
                    {
                        p.fill(0);
                    }
                }
            }
        }
    }
}

fn box_blur_alpha(src: &[u8], width: u32, height: u32, radius: usize) -> Vec<u8> {
    if radius == 0 || width == 0 || height == 0 {
        return src.to_vec();
    }
    let w = width as usize;
    let h = height as usize;
    let r = radius as isize;
    let mut tmp = vec![0u8; src.len()];
    let mut out = vec![0u8; src.len()];

    for y in 0..h {
        for x in 0..w {
            let mut sum = 0u32;
            let mut count = 0u32;
            for dx in -r..=r {
                let sx = x as isize + dx;
                if sx >= 0 && sx < w as isize {
                    sum += u32::from(src[(y * w + sx as usize) * 4 + 3]);
                    count += 1;
                }
            }
            tmp[(y * w + x) * 4 + 3] = (sum / count.max(1)) as u8;
        }
    }

    for y in 0..h {
        for x in 0..w {
            let mut sum = 0u32;
            let mut count = 0u32;
            for dy in -r..=r {
                let sy = y as isize + dy;
                if sy >= 0 && sy < h as isize {
                    sum += u32::from(tmp[(sy as usize * w + x) * 4 + 3]);
                    count += 1;
                }
            }
            out[(y * w + x) * 4 + 3] = (sum / count.max(1)) as u8;
        }
    }
    out
}

/// Composite `src` RGBA8 layer into `dst` RGBA8 buffer using `op`.
pub(crate) fn composite_buffer(src: &[u8], dst: &mut [u8], op: CanvasCompositeOp) {
    if op == CanvasCompositeOp::Copy {
        let len = src.len().min(dst.len());
        dst[..len].copy_from_slice(&src[..len]);
        return;
    }
    for (s_px, d_px) in src
        .as_chunks::<4>()
        .0
        .iter()
        .zip(dst.as_chunks_mut::<4>().0.iter_mut())
    {
        let blended = blend_pixel(*s_px, *d_px, op);
        d_px.copy_from_slice(&blended);
    }
}

fn blend_pixel(src: [u8; 4], dst: [u8; 4], op: CanvasCompositeOp) -> [u8; 4] {
    let sa = f32::from(src[3]) / 255.0;
    let da = f32::from(dst[3]) / 255.0;
    let s = [
        f32::from(src[0]) / 255.0,
        f32::from(src[1]) / 255.0,
        f32::from(src[2]) / 255.0,
    ];
    let d = [
        f32::from(dst[0]) / 255.0,
        f32::from(dst[1]) / 255.0,
        f32::from(dst[2]) / 255.0,
    ];
    let (fa, fb) = porter_duff_factors(sa, da, op);
    let out_a = (sa * fa + da * fb).clamp(0.0, 1.0);
    if out_a <= 1e-6 {
        return [0, 0, 0, 0];
    }
    let mut out = [0u8; 4];
    for ch in 0..3 {
        let premul = match op {
            CanvasCompositeOp::Multiply => {
                sa * (1.0 - da) * s[ch] + da * (1.0 - sa) * d[ch] + sa * da * (s[ch] * d[ch])
            }
            CanvasCompositeOp::Screen => {
                let scr = s[ch] + d[ch] - s[ch] * d[ch];
                sa * (1.0 - da) * s[ch] + da * (1.0 - sa) * d[ch] + sa * da * scr
            }
            CanvasCompositeOp::Lighter => (sa * s[ch] + da * d[ch]).clamp(0.0, 1.0),
            _ => sa * fa * s[ch] + da * fb * d[ch],
        };
        let straight = (premul / out_a).clamp(0.0, 1.0);
        out[ch] = (straight * 255.0).round() as u8;
    }
    out[3] = (out_a * 255.0).round() as u8;
    out
}

fn porter_duff_factors(sa: f32, da: f32, op: CanvasCompositeOp) -> (f32, f32) {
    match op {
        CanvasCompositeOp::SourceOver | CanvasCompositeOp::Multiply | CanvasCompositeOp::Screen => {
            (1.0, 1.0 - sa)
        }
        CanvasCompositeOp::SourceIn => (da, 0.0),
        CanvasCompositeOp::SourceOut => (1.0 - da, 0.0),
        CanvasCompositeOp::SourceAtop => (da, 1.0 - sa),
        CanvasCompositeOp::DestinationOver => (1.0 - da, 1.0),
        CanvasCompositeOp::DestinationIn => (0.0, sa),
        CanvasCompositeOp::DestinationOut => (0.0, 1.0 - sa),
        CanvasCompositeOp::DestinationAtop => (1.0 - da, sa),
        CanvasCompositeOp::Lighter => (1.0, 1.0),
        CanvasCompositeOp::Copy => (1.0, 0.0),
        CanvasCompositeOp::Xor => (1.0 - da, 1.0 - sa),
    }
}
