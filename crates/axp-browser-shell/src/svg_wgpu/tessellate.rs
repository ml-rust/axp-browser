//! Tessellation, ear-clipping triangulation, clip-rect handling, and per-vertex gradient sampling
//! for [`SvgDisplayList`] commands.

use std::f32::consts::PI;

use axp_browser_proto::{
    SvgClipRect, SvgDisplayList, SvgDrawCmd, SvgPaint, SvgPathSegment, SvgStyle, SvgTransform,
    sample_gradient_stops,
};

/// Maximum tessellated vertex count accepted per SVG render submission.
pub const MAX_SVG_VERTICES: usize = 262_144;

const CURVE_STEPS: usize = 12;
const ARC_STEPS: usize = 28;

/// Interleaved NDC position and linear/sRGB RGBA vertex emitted by SVG tessellation.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SvgVertex {
    /// Normalized device coordinates `[x, y]` in `-1.0..=1.0`.
    pub position: [f32; 2],
    /// Vertex RGBA color components in `0.0..=1.0`.
    pub color: [f32; 4],
}

impl SvgVertex {
    /// Serialize this vertex to 24 little-endian bytes without `unsafe`.
    #[must_use]
    pub fn to_le_bytes(&self) -> [u8; 24] {
        let mut out = [0u8; 24];
        out[0..4].copy_from_slice(&self.position[0].to_le_bytes());
        out[4..8].copy_from_slice(&self.position[1].to_le_bytes());
        out[8..12].copy_from_slice(&self.color[0].to_le_bytes());
        out[12..16].copy_from_slice(&self.color[1].to_le_bytes());
        out[16..20].copy_from_slice(&self.color[2].to_le_bytes());
        out[20..24].copy_from_slice(&self.color[3].to_le_bytes());
        out
    }
}

struct GroupState {
    ctm: SvgTransform,
    opacity: f32,
    clip: Option<SvgClipRect>,
}

/// Tessellate an [`SvgDisplayList`] into a triangle list of [`SvgVertex`] in NDC coordinates.
#[must_use]
pub fn tessellate_svg_display_list(
    list: &SvgDisplayList,
    target_w: u32,
    target_h: u32,
) -> Vec<SvgVertex> {
    if target_w == 0 || target_h == 0 {
        return Vec::new();
    }
    let sx = if list.width > 0.0 {
        (target_w as f32) / list.width
    } else {
        1.0
    };
    let sy = if list.height > 0.0 {
        (target_h as f32) / list.height
    } else {
        1.0
    };
    let base_ctm = SvgTransform::scale(sx, sy).multiply(&list.root_transform);
    let mut stack = vec![GroupState {
        ctm: base_ctm,
        opacity: 1.0,
        clip: None,
    }];
    let mut out = Vec::new();
    let vp = (target_w as f32, target_h as f32);

    for cmd in &list.commands {
        if out.len() + 3 > MAX_SVG_VERTICES {
            break;
        }
        let Some(state) = stack.last() else {
            break;
        };
        match cmd {
            SvgDrawCmd::PushGroup {
                opacity,
                transform,
                clip,
            } => {
                let next_clip = match (
                    state.clip,
                    clip.and_then(|c| transform_clip_rect(c, &state.ctm)),
                ) {
                    (Some(parent), Some(child)) => Some(intersect_clip_rects(parent, child)),
                    (None, Some(child)) => Some(child),
                    (parent, None) => parent,
                };
                stack.push(GroupState {
                    ctm: state.ctm.multiply(transform),
                    opacity: (state.opacity * *opacity).clamp(0.0, 1.0),
                    clip: next_clip,
                });
            }
            SvgDrawCmd::PopGroup => {
                if stack.len() > 1 {
                    stack.pop();
                }
            }
            other => tessellate_cmd(other, state, vp, &mut out),
        }
    }
    out
}

fn transform_clip_rect(clip: SvgClipRect, ctm: &SvgTransform) -> Option<SvgClipRect> {
    let corners = [
        ctm.apply_point(clip.x, clip.y),
        ctm.apply_point(clip.x + clip.width, clip.y),
        ctm.apply_point(clip.x + clip.width, clip.y + clip.height),
        ctm.apply_point(clip.x, clip.y + clip.height),
    ];
    let (mut min_x, mut min_y) = (f32::INFINITY, f32::INFINITY);
    let (mut max_x, mut max_y) = (f32::NEG_INFINITY, f32::NEG_INFINITY);
    for (x, y) in corners {
        if !x.is_finite() || !y.is_finite() {
            return None;
        }
        min_x = min_x.min(x);
        min_y = min_y.min(y);
        max_x = max_x.max(x);
        max_y = max_y.max(y);
    }
    Some(SvgClipRect {
        x: min_x,
        y: min_y,
        width: (max_x - min_x).max(0.0),
        height: (max_y - min_y).max(0.0),
    })
}

fn intersect_clip_rects(a: SvgClipRect, b: SvgClipRect) -> SvgClipRect {
    let x0 = a.x.max(b.x);
    let y0 = a.y.max(b.y);
    let x1 = (a.x + a.width).min(b.x + b.width);
    let y1 = (a.y + a.height).min(b.y + b.height);
    SvgClipRect {
        x: x0,
        y: y0,
        width: (x1 - x0).max(0.0),
        height: (y1 - y0).max(0.0),
    }
}

fn to_ndc(px: f32, py: f32, vp: (f32, f32)) -> [f32; 2] {
    [(px / vp.0) * 2.0 - 1.0, 1.0 - (py / vp.1) * 2.0]
}

fn poly_bbox(poly: &[(f32, f32)]) -> Option<(f32, f32, f32, f32)> {
    let (mut min_x, mut min_y) = (f32::INFINITY, f32::INFINITY);
    let (mut max_x, mut max_y) = (f32::NEG_INFINITY, f32::NEG_INFINITY);
    for &(px, py) in poly {
        min_x = min_x.min(px);
        min_y = min_y.min(py);
        max_x = max_x.max(px);
        max_y = max_y.max(py);
    }
    if !min_x.is_finite() || !min_y.is_finite() || !max_x.is_finite() || !max_y.is_finite() {
        return None;
    }
    Some((
        min_x,
        min_y,
        (max_x - min_x).max(1.0),
        (max_y - min_y).max(1.0),
    ))
}

fn sample_color_at(
    paint: &SvgPaint,
    x: f32,
    y: f32,
    bbox: (f32, f32, f32, f32),
    opacity: f32,
) -> [f32; 4] {
    let raw = match paint {
        SvgPaint::None => return [0.0, 0.0, 0.0, 0.0],
        SvgPaint::Solid(c) => *c,
        SvgPaint::LinearGradient(g) => {
            let nx = (x - bbox.0) / bbox.2;
            let ny = (y - bbox.1) / bbox.3;
            let dx = g.x2 - g.x1;
            let dy = g.y2 - g.y1;
            let den = (dx * dx + dy * dy).max(1e-6);
            let t = ((nx - g.x1) * dx + (ny - g.y1) * dy) / den;
            sample_gradient_stops(&g.stops, t)
        }
        SvgPaint::RadialGradient(g) => {
            let nx = (x - bbox.0) / bbox.2;
            let ny = (y - bbox.1) / bbox.3;
            let dx = nx - g.cx;
            let dy = ny - g.cy;
            let t = (dx * dx + dy * dy).sqrt() / g.r.max(1e-6);
            sample_gradient_stops(&g.stops, t)
        }
    };
    [
        f32::from(raw[0]) / 255.0,
        f32::from(raw[1]) / 255.0,
        f32::from(raw[2]) / 255.0,
        (f32::from(raw[3]) / 255.0) * opacity.clamp(0.0, 1.0),
    ]
}

fn tessellate_cmd(cmd: &SvgDrawCmd, state: &GroupState, vp: (f32, f32), out: &mut Vec<SvgVertex>) {
    match cmd {
        SvgDrawCmd::Path { segments, style } => {
            let polys = flatten_path(segments, &state.ctm);
            for poly in &polys {
                if out.len() + 3 > MAX_SVG_VERTICES {
                    break;
                }
                emit_poly(poly, style, state, true, vp, out);
            }
        }
        SvgDrawCmd::Rect {
            x,
            y,
            width,
            height,
            rx,
            ry,
            style,
        } => {
            let poly = rect_points(*x, *y, *width, *height, *rx, *ry, &state.ctm);
            emit_poly(&poly, style, state, true, vp, out);
        }
        SvgDrawCmd::Circle { cx, cy, r, style } => {
            let poly = ellipse_points(*cx, *cy, *r, *r, &state.ctm);
            emit_poly(&poly, style, state, true, vp, out);
        }
        SvgDrawCmd::Ellipse {
            cx,
            cy,
            rx,
            ry,
            style,
        } => {
            let poly = ellipse_points(*cx, *cy, *rx, *ry, &state.ctm);
            emit_poly(&poly, style, state, true, vp, out);
        }
        SvgDrawCmd::Line {
            x1,
            y1,
            x2,
            y2,
            style,
        } => {
            let pts = [
                state.ctm.apply_point(*x1, *y1),
                state.ctm.apply_point(*x2, *y2),
            ];
            emit_poly(&pts, style, state, false, vp, out);
        }
        SvgDrawCmd::Polyline { points, style } => {
            let pts: Vec<(f32, f32)> = points
                .iter()
                .map(|p| state.ctm.apply_point(p[0], p[1]))
                .collect();
            emit_poly(&pts, style, state, false, vp, out);
        }
        SvgDrawCmd::Polygon { points, style } => {
            let pts: Vec<(f32, f32)> = points
                .iter()
                .map(|p| state.ctm.apply_point(p[0], p[1]))
                .collect();
            emit_poly(&pts, style, state, true, vp, out);
        }
        SvgDrawCmd::Text {
            x,
            y,
            text,
            font_size,
            style,
        } => {
            let w = (text.chars().count() as f32) * (*font_size) * 0.6;
            let poly = rect_points(
                *x,
                *y - *font_size * 0.8,
                w,
                *font_size * 0.8,
                0.0,
                0.0,
                &state.ctm,
            );
            emit_poly(&poly, style, state, true, vp, out);
        }
        SvgDrawCmd::PushGroup { .. } | SvgDrawCmd::PopGroup => {}
    }
}

struct TriEmitCtx<'a> {
    paint: &'a SvgPaint,
    bbox: (f32, f32, f32, f32),
    opacity: f32,
    clip: Option<SvgClipRect>,
    vp: (f32, f32),
}

fn push_tri(
    out: &mut Vec<SvgVertex>,
    a: (f32, f32),
    b: (f32, f32),
    c: (f32, f32),
    ctx: &TriEmitCtx<'_>,
) -> bool {
    let Some(clip_rect) = ctx.clip else {
        if out.len() + 3 > MAX_SVG_VERTICES {
            return false;
        }
        for pt in [a, b, c] {
            out.push(SvgVertex {
                position: to_ndc(pt.0, pt.1, ctx.vp),
                color: sample_color_at(ctx.paint, pt.0, pt.1, ctx.bbox, ctx.opacity),
            });
        }
        return true;
    };
    let clipped = clip_poly_to_rect(&[a, b, c], clip_rect);
    if clipped.len() < 3 {
        return true;
    }
    let p0 = clipped[0];
    for i in 1..clipped.len() - 1 {
        if out.len() + 3 > MAX_SVG_VERTICES {
            return false;
        }
        for pt in [p0, clipped[i], clipped[i + 1]] {
            out.push(SvgVertex {
                position: to_ndc(pt.0, pt.1, ctx.vp),
                color: sample_color_at(ctx.paint, pt.0, pt.1, ctx.bbox, ctx.opacity),
            });
        }
    }
    true
}

fn emit_poly(
    poly: &[(f32, f32)],
    style: &SvgStyle,
    state: &GroupState,
    closed: bool,
    vp: (f32, f32),
    out: &mut Vec<SvgVertex>,
) {
    let opacity = (state.opacity * style.opacity).clamp(0.0, 1.0);
    if opacity <= 1e-4 {
        return;
    }
    let Some(bbox) = poly_bbox(poly) else {
        return;
    };
    if closed && poly.len() >= 3 && !matches!(style.fill, SvgPaint::None) {
        let ctx = TriEmitCtx {
            paint: &style.fill,
            bbox,
            opacity,
            clip: state.clip,
            vp,
        };
        let tris = triangulate_ear_clip(poly);
        for [a, b, c] in tris {
            if !push_tri(out, a, b, c, &ctx) {
                return;
            }
        }
    }
    if poly.len() >= 2 && !matches!(style.stroke, SvgPaint::None) && style.stroke_width > 0.0 {
        let ctx = TriEmitCtx {
            paint: &style.stroke,
            bbox,
            opacity,
            clip: state.clip,
            vp,
        };
        let half = (style.stroke_width * state.ctm.approx_scale() * 0.5).max(0.5);
        emit_stroke(poly, closed, half, &ctx, out);
    }
}

fn emit_stroke(
    poly: &[(f32, f32)],
    closed: bool,
    half: f32,
    ctx: &TriEmitCtx<'_>,
    out: &mut Vec<SvgVertex>,
) {
    let count = if closed { poly.len() } else { poly.len() - 1 };
    for i in 0..count {
        let a = poly[i];
        let b = poly[(i + 1) % poly.len()];
        let dx = b.0 - a.0;
        let dy = b.1 - a.1;
        let len = (dx * dx + dy * dy).sqrt();
        if len < 1e-5 || !len.is_finite() {
            continue;
        }
        let nx = -dy / len * half;
        let ny = dx / len * half;
        let p0 = (a.0 + nx, a.1 + ny);
        let p1 = (a.0 - nx, a.1 - ny);
        let p2 = (b.0 - nx, b.1 - ny);
        let p3 = (b.0 + nx, b.1 + ny);
        if !push_tri(out, p0, p1, p2, ctx) || !push_tri(out, p0, p2, p3, ctx) {
            return;
        }
    }
}

fn cross2d(a: (f32, f32), b: (f32, f32), c: (f32, f32)) -> f32 {
    (b.0 - a.0) * (c.1 - a.1) - (b.1 - a.1) * (c.0 - a.0)
}

fn point_in_triangle(p: (f32, f32), a: (f32, f32), b: (f32, f32), c: (f32, f32)) -> bool {
    let d1 = cross2d(a, b, p);
    let d2 = cross2d(b, c, p);
    let d3 = cross2d(c, a, p);
    d1 >= -1e-6 && d2 >= -1e-6 && d3 >= -1e-6
}

fn dedup_polygon(poly: &[(f32, f32)]) -> Vec<(f32, f32)> {
    let mut clean: Vec<(f32, f32)> = Vec::with_capacity(poly.len());
    for &pt in poly {
        if !pt.0.is_finite() || !pt.1.is_finite() {
            continue;
        }
        if let Some(&prev) = clean.last()
            && (pt.0 - prev.0).abs() < 1e-5
            && (pt.1 - prev.1).abs() < 1e-5
        {
            continue;
        }
        clean.push(pt);
    }
    if clean.len() >= 2
        && let (Some(&first), Some(&last)) = (clean.first(), clean.last())
        && (first.0 - last.0).abs() < 1e-5
        && (first.1 - last.1).abs() < 1e-5
    {
        clean.pop();
    }
    clean
}

fn signed_area(pts: &[(f32, f32)]) -> f32 {
    let n = pts.len();
    let mut area = 0.0f32;
    for i in 0..n {
        let a = pts[i];
        let b = pts[(i + 1) % n];
        area += a.0 * b.1 - b.0 * a.1;
    }
    area * 0.5
}

fn fan_fallback(pts: &[(f32, f32)], indices: &[usize], tris: &mut Vec<[(f32, f32); 3]>) {
    if indices.len() < 3 {
        return;
    }
    let p0 = pts[indices[0]];
    for i in 1..indices.len() - 1 {
        tris.push([p0, pts[indices[i]], pts[indices[i + 1]]]);
    }
}

fn triangulate_ear_clip(poly: &[(f32, f32)]) -> Vec<[(f32, f32); 3]> {
    let pts = dedup_polygon(poly);
    if pts.len() < 3 {
        return Vec::new();
    }
    let area = signed_area(&pts);
    let mut tris = Vec::with_capacity(pts.len() - 2);
    let mut rem: Vec<usize> = (0..pts.len()).collect();
    if area.abs() < 1e-6 {
        fan_fallback(&pts, &rem, &mut tris);
        return tris;
    }
    if area < 0.0 {
        rem.reverse();
    }
    while rem.len() > 3 {
        let n = rem.len();
        let mut clipped = false;
        for i in 0..n {
            let prev = rem[(i + n - 1) % n];
            let curr = rem[i];
            let next = rem[(i + 1) % n];
            let (a, b, c) = (pts[prev], pts[curr], pts[next]);
            if cross2d(a, b, c) <= 1e-6 {
                continue;
            }
            let has_inside = rem.iter().copied().any(|idx| {
                idx != prev && idx != curr && idx != next && point_in_triangle(pts[idx], a, b, c)
            });
            if !has_inside {
                tris.push([a, b, c]);
                rem.remove(i);
                clipped = true;
                break;
            }
        }
        if !clipped {
            fan_fallback(&pts, &rem, &mut tris);
            return tris;
        }
    }
    if rem.len() == 3 {
        tris.push([pts[rem[0]], pts[rem[1]], pts[rem[2]]]);
    }
    tris
}

fn clip_poly_to_rect(poly: &[(f32, f32)], rect: SvgClipRect) -> Vec<(f32, f32)> {
    let x0 = rect.x;
    let y0 = rect.y;
    let x1 = rect.x + rect.width;
    let y1 = rect.y + rect.height;
    let mut pts = poly.to_vec();
    pts = clip_edge(&pts, |p| p.0 >= x0, |a, b| intersect_x(a, b, x0));
    pts = clip_edge(&pts, |p| p.0 <= x1, |a, b| intersect_x(a, b, x1));
    pts = clip_edge(&pts, |p| p.1 >= y0, |a, b| intersect_y(a, b, y0));
    clip_edge(&pts, |p| p.1 <= y1, |a, b| intersect_y(a, b, y1))
}

fn clip_edge<I, F>(pts: &[(f32, f32)], inside: I, intersect: F) -> Vec<(f32, f32)>
where
    I: Fn((f32, f32)) -> bool,
    F: Fn((f32, f32), (f32, f32)) -> (f32, f32),
{
    if pts.is_empty() {
        return Vec::new();
    }
    let mut out = Vec::with_capacity(pts.len() + 1);
    let mut prev = pts[pts.len() - 1];
    let mut prev_in = inside(prev);
    for &curr in pts {
        let curr_in = inside(curr);
        if curr_in {
            if !prev_in {
                out.push(intersect(prev, curr));
            }
            out.push(curr);
        } else if prev_in {
            out.push(intersect(prev, curr));
        }
        prev = curr;
        prev_in = curr_in;
    }
    out
}

fn intersect_x(a: (f32, f32), b: (f32, f32), x: f32) -> (f32, f32) {
    let dx = b.0 - a.0;
    if dx.abs() < 1e-6 {
        return (x, a.1);
    }
    let t = ((x - a.0) / dx).clamp(0.0, 1.0);
    (x, a.1 + (b.1 - a.1) * t)
}

fn intersect_y(a: (f32, f32), b: (f32, f32), y: f32) -> (f32, f32) {
    let dy = b.1 - a.1;
    if dy.abs() < 1e-6 {
        return (a.0, y);
    }
    let t = ((y - a.1) / dy).clamp(0.0, 1.0);
    (a.0 + (b.0 - a.0) * t, y)
}

fn flatten_path(segments: &[SvgPathSegment], ctm: &SvgTransform) -> Vec<Vec<(f32, f32)>> {
    let mut polys: Vec<Vec<(f32, f32)>> = Vec::new();
    let mut cur: Vec<(f32, f32)> = Vec::new();
    let mut last = (0.0f32, 0.0f32);
    let mut subpath_start = (0.0f32, 0.0f32);
    for seg in segments {
        match *seg {
            SvgPathSegment::MoveTo { x, y } => {
                if !cur.is_empty() {
                    polys.push(std::mem::take(&mut cur));
                }
                last = (x, y);
                subpath_start = (x, y);
                cur.push(ctm.apply_point(x, y));
            }
            SvgPathSegment::LineTo { x, y } => {
                last = (x, y);
                cur.push(ctm.apply_point(x, y));
            }
            SvgPathSegment::QuadTo { x1, y1, x, y } => {
                for i in 1..=CURVE_STEPS {
                    let t = i as f32 / CURVE_STEPS as f32;
                    let mt = 1.0 - t;
                    let px = mt * mt * last.0 + 2.0 * mt * t * x1 + t * t * x;
                    let py = mt * mt * last.1 + 2.0 * mt * t * y1 + t * t * y;
                    cur.push(ctm.apply_point(px, py));
                }
                last = (x, y);
            }
            SvgPathSegment::CubicTo {
                x1,
                y1,
                x2,
                y2,
                x,
                y,
            } => {
                for i in 1..=CURVE_STEPS {
                    let t = i as f32 / CURVE_STEPS as f32;
                    let mt = 1.0 - t;
                    let px = mt.powi(3) * last.0
                        + 3.0 * mt.powi(2) * t * x1
                        + 3.0 * mt * t.powi(2) * x2
                        + t.powi(3) * x;
                    let py = mt.powi(3) * last.1
                        + 3.0 * mt.powi(2) * t * y1
                        + 3.0 * mt * t.powi(2) * y2
                        + t.powi(3) * y;
                    cur.push(ctm.apply_point(px, py));
                }
                last = (x, y);
            }
            SvgPathSegment::Close => {
                if !cur.is_empty() {
                    polys.push(std::mem::take(&mut cur));
                }
                last = subpath_start;
            }
        }
    }
    if !cur.is_empty() {
        polys.push(cur);
    }
    polys
}

fn rect_points(
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    rx: f32,
    ry: f32,
    ctm: &SvgTransform,
) -> Vec<(f32, f32)> {
    let rx = rx.min(w * 0.5).max(0.0);
    let ry = ry.min(h * 0.5).max(0.0);
    if rx < 1e-3 || ry < 1e-3 {
        return vec![
            ctm.apply_point(x, y),
            ctm.apply_point(x + w, y),
            ctm.apply_point(x + w, y + h),
            ctm.apply_point(x, y + h),
        ];
    }
    let mut pts = Vec::with_capacity(20);
    let corners = [
        (x + w - rx, y + ry, -PI * 0.5, 0.0),
        (x + w - rx, y + h - ry, 0.0, PI * 0.5),
        (x + rx, y + h - ry, PI * 0.5, PI),
        (x + rx, y + ry, PI, PI * 1.5),
    ];
    for (cx, cy, a0, a1) in corners {
        for i in 0..=4 {
            let a = a0 + (a1 - a0) * (i as f32 / 4.0);
            pts.push(ctm.apply_point(cx + a.cos() * rx, cy + a.sin() * ry));
        }
    }
    pts
}

fn ellipse_points(cx: f32, cy: f32, rx: f32, ry: f32, ctm: &SvgTransform) -> Vec<(f32, f32)> {
    (0..ARC_STEPS)
        .map(|i| {
            let a = (i as f32 / ARC_STEPS as f32) * 2.0 * PI;
            ctm.apply_point(cx + a.cos() * rx, cy + a.sin() * ry)
        })
        .collect()
}
