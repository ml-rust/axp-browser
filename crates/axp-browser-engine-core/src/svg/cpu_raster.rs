//! Pure-Rust headless CPU fallback rasterizer for [`SvgDisplayList`].

use std::f32::consts::PI;

use axp_browser_proto::{
    SvgClipRect, SvgDisplayList, SvgDrawCmd, SvgFillRule, SvgPaint, SvgPathSegment, SvgStyle,
    SvgTransform, sample_gradient_stops,
};

const MAX_RASTER_DIM: u32 = 4096;
const CURVE_STEPS: usize = 16;
const ARC_STEPS: usize = 32;

struct GroupState {
    ctm: SvgTransform,
    opacity: f32,
    clip: Option<SvgClipRect>,
}

/// Rasterize an [`SvgDisplayList`] into a `target_w * target_h * 4` unpremultiplied RGBA8 buffer.
#[must_use]
pub fn rasterize_svg_display_list_cpu(
    list: &SvgDisplayList,
    target_w: u32,
    target_h: u32,
) -> Vec<u8> {
    let w = target_w.min(MAX_RASTER_DIM);
    let h = target_h.min(MAX_RASTER_DIM);
    let Some(byte_len) = (w as usize)
        .checked_mul(h as usize)
        .and_then(|px| px.checked_mul(4))
    else {
        return Vec::new();
    };
    let mut buf = vec![0u8; byte_len];
    if w == 0 || h == 0 {
        return buf;
    }

    let sx = if list.width > 0.0 {
        (w as f32) / list.width
    } else {
        1.0
    };
    let sy = if list.height > 0.0 {
        (h as f32) / list.height
    } else {
        1.0
    };
    let base_ctm = SvgTransform::scale(sx, sy).multiply(&list.root_transform);
    let mut stack = vec![GroupState {
        ctm: base_ctm,
        opacity: 1.0,
        clip: None,
    }];

    let mut ctx = RasterTarget {
        buf: &mut buf,
        w,
        h,
    };

    for cmd in &list.commands {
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
            other => draw_cmd(&mut ctx, other, state),
        }
    }
    buf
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

struct RasterTarget<'a> {
    buf: &'a mut [u8],
    w: u32,
    h: u32,
}

impl RasterTarget<'_> {
    fn blend_pixel(&mut self, x: i32, y: i32, rgba: [u8; 4], clip: Option<SvgClipRect>) {
        if x < 0 || y < 0 || x >= self.w as i32 || y >= self.h as i32 || rgba[3] == 0 {
            return;
        }
        if let Some(c) = clip
            && ((x as f32) < c.x
                || (y as f32) < c.y
                || (x as f32) >= c.x + c.width
                || (y as f32) >= c.y + c.height)
        {
            return;
        }
        let idx = ((y as usize) * (self.w as usize) + (x as usize)) * 4;
        let Some(dst) = self.buf.get_mut(idx..idx + 4) else {
            return;
        };
        let sa = f32::from(rgba[3]) / 255.0;
        let da = f32::from(dst[3]) / 255.0;
        let out_a = sa + da * (1.0 - sa);
        if out_a <= 1e-6 {
            return;
        }
        for c in 0..3 {
            let sc = f32::from(rgba[c]) / 255.0;
            let dc = f32::from(dst[c]) / 255.0;
            let out_c = (sc * sa + dc * da * (1.0 - sa)) / out_a;
            dst[c] = (out_c * 255.0).round().clamp(0.0, 255.0) as u8;
        }
        dst[3] = (out_a * 255.0).round().clamp(0.0, 255.0) as u8;
    }
}

fn draw_cmd(target: &mut RasterTarget<'_>, cmd: &SvgDrawCmd, state: &GroupState) {
    match cmd {
        SvgDrawCmd::Path { segments, style } => {
            let polys = flatten_path(segments, &state.ctm);
            render_polys(target, &polys, style, state, true);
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
            let pts = rect_points(*x, *y, *width, *height, *rx, *ry, &state.ctm);
            render_polys(target, &[pts], style, state, true);
        }
        SvgDrawCmd::Circle { cx, cy, r, style } => {
            let pts = ellipse_points(*cx, *cy, *r, *r, &state.ctm);
            render_polys(target, &[pts], style, state, true);
        }
        SvgDrawCmd::Ellipse {
            cx,
            cy,
            rx,
            ry,
            style,
        } => {
            let pts = ellipse_points(*cx, *cy, *rx, *ry, &state.ctm);
            render_polys(target, &[pts], style, state, true);
        }
        SvgDrawCmd::Line {
            x1,
            y1,
            x2,
            y2,
            style,
        } => {
            let a = state.ctm.apply_point(*x1, *y1);
            let b = state.ctm.apply_point(*x2, *y2);
            render_polys(target, &[vec![a, b]], style, state, false);
        }
        SvgDrawCmd::Polyline { points, style } => {
            let pts: Vec<(f32, f32)> = points
                .iter()
                .map(|p| state.ctm.apply_point(p[0], p[1]))
                .collect();
            render_polys(target, &[pts], style, state, false);
        }
        SvgDrawCmd::Polygon { points, style } => {
            let pts: Vec<(f32, f32)> = points
                .iter()
                .map(|p| state.ctm.apply_point(p[0], p[1]))
                .collect();
            render_polys(target, &[pts], style, state, true);
        }
        SvgDrawCmd::Text {
            x,
            y,
            text,
            font_size,
            style,
        } => {
            let w = (text.chars().count() as f32) * (*font_size) * 0.6;
            let pts = rect_points(
                *x,
                *y - *font_size * 0.8,
                w,
                *font_size * 0.8,
                0.0,
                0.0,
                &state.ctm,
            );
            render_polys(target, &[pts], style, state, true);
        }
        SvgDrawCmd::PushGroup { .. } | SvgDrawCmd::PopGroup => {}
    }
}

fn render_polys(
    target: &mut RasterTarget<'_>,
    polys: &[Vec<(f32, f32)>],
    style: &SvgStyle,
    state: &GroupState,
    closed: bool,
) {
    let opacity = (state.opacity * style.opacity).clamp(0.0, 1.0);
    if opacity <= 1e-4 {
        return;
    }
    if closed && !matches!(style.fill, SvgPaint::None) {
        fill_polys(
            target,
            polys,
            &style.fill,
            style.fill_rule,
            opacity,
            state.clip,
        );
    }
    if !matches!(style.stroke, SvgPaint::None) && style.stroke_width > 0.0 {
        let width = (style.stroke_width * state.ctm.approx_scale()).max(1.0);
        for poly in polys {
            stroke_poly(
                target,
                poly,
                closed,
                width,
                &style.stroke,
                opacity,
                state.clip,
            );
        }
    }
}

fn fill_polys(
    target: &mut RasterTarget<'_>,
    polys: &[Vec<(f32, f32)>],
    paint: &SvgPaint,
    rule: SvgFillRule,
    opacity: f32,
    clip: Option<SvgClipRect>,
) {
    let (mut min_x, mut min_y) = (f32::INFINITY, f32::INFINITY);
    let (mut max_x, mut max_y) = (f32::NEG_INFINITY, f32::NEG_INFINITY);
    for poly in polys {
        for &(px, py) in poly {
            min_x = min_x.min(px);
            min_y = min_y.min(py);
            max_x = max_x.max(px);
            max_y = max_y.max(py);
        }
    }
    if !min_x.is_finite() || !min_y.is_finite() || !max_x.is_finite() || !max_y.is_finite() {
        return;
    }
    let y0 = (min_y.floor() as i32).max(0);
    let y1 = (max_y.ceil() as i32).min(target.h as i32 - 1);
    let x0 = (min_x.floor() as i32).max(0);
    let x1 = (max_x.ceil() as i32).min(target.w as i32 - 1);
    let bbox = (
        min_x,
        min_y,
        (max_x - min_x).max(1.0),
        (max_y - min_y).max(1.0),
    );

    for py in y0..=y1 {
        let sy = py as f32 + 0.5;
        for px in x0..=x1 {
            let sx = px as f32 + 0.5;
            let inside = match rule {
                SvgFillRule::EvenOdd => point_in_polys_evenodd(sx, sy, polys),
                SvgFillRule::NonZero => point_in_polys_nonzero(sx, sy, polys),
            };
            if inside {
                let mut color = sample_paint(paint, sx, sy, bbox);
                color[3] = (f32::from(color[3]) * opacity).round().clamp(0.0, 255.0) as u8;
                target.blend_pixel(px, py, color, clip);
            }
        }
    }
}

fn stroke_poly(
    target: &mut RasterTarget<'_>,
    poly: &[(f32, f32)],
    closed: bool,
    width: f32,
    paint: &SvgPaint,
    opacity: f32,
    clip: Option<SvgClipRect>,
) {
    if poly.len() < 2 {
        return;
    }
    let (mut p_min_x, mut p_min_y) = (f32::INFINITY, f32::INFINITY);
    let (mut p_max_x, mut p_max_y) = (f32::NEG_INFINITY, f32::NEG_INFINITY);
    for &(px, py) in poly {
        p_min_x = p_min_x.min(px);
        p_min_y = p_min_y.min(py);
        p_max_x = p_max_x.max(px);
        p_max_y = p_max_y.max(py);
    }
    if !p_min_x.is_finite() || !p_min_y.is_finite() || !p_max_x.is_finite() || !p_max_y.is_finite()
    {
        return;
    }
    let bbox = (
        p_min_x,
        p_min_y,
        (p_max_x - p_min_x).max(1.0),
        (p_max_y - p_min_y).max(1.0),
    );
    let half = width * 0.5;

    let count = if closed { poly.len() } else { poly.len() - 1 };
    for i in 0..count {
        let a = poly[i];
        let b = poly[(i + 1) % poly.len()];
        let min_x = ((a.0.min(b.0) - half).floor() as i32).max(0);
        let max_x = ((a.0.max(b.0) + half).ceil() as i32).min(target.w as i32 - 1);
        let min_y = ((a.1.min(b.1) - half).floor() as i32).max(0);
        let max_y = ((a.1.max(b.1) + half).ceil() as i32).min(target.h as i32 - 1);
        for py in min_y..=max_y {
            let sy = py as f32 + 0.5;
            for px in min_x..=max_x {
                let sx = px as f32 + 0.5;
                if dist_to_segment(sx, sy, a, b) <= half {
                    let mut color = sample_paint(paint, sx, sy, bbox);
                    color[3] = (f32::from(color[3]) * opacity).round().clamp(0.0, 255.0) as u8;
                    target.blend_pixel(px, py, color, clip);
                }
            }
        }
    }
}

fn dist_to_segment(px: f32, py: f32, a: (f32, f32), b: (f32, f32)) -> f32 {
    let dx = b.0 - a.0;
    let dy = b.1 - a.1;
    let len_sq = dx * dx + dy * dy;
    if len_sq < 1e-6 {
        return ((px - a.0).powi(2) + (py - a.1).powi(2)).sqrt();
    }
    let t = (((px - a.0) * dx + (py - a.1) * dy) / len_sq).clamp(0.0, 1.0);
    let qx = a.0 + dx * t;
    let qy = a.1 + dy * t;
    ((px - qx).powi(2) + (py - qy).powi(2)).sqrt()
}

fn sample_paint(paint: &SvgPaint, x: f32, y: f32, bbox: (f32, f32, f32, f32)) -> [u8; 4] {
    match paint {
        SvgPaint::None => [0, 0, 0, 0],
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
    }
}

fn point_in_polys_evenodd(x: f32, y: f32, polys: &[Vec<(f32, f32)>]) -> bool {
    let mut inside = false;
    for poly in polys {
        let n = poly.len();
        if n < 3 {
            continue;
        }
        let mut j = n - 1;
        for i in 0..n {
            let (xi, yi) = poly[i];
            let (xj, yj) = poly[j];
            if ((yi > y) != (yj > y)) && (x < (xj - xi) * (y - yi) / (yj - yi) + xi) {
                inside = !inside;
            }
            j = i;
        }
    }
    inside
}

fn point_in_polys_nonzero(x: f32, y: f32, polys: &[Vec<(f32, f32)>]) -> bool {
    let mut winding = 0i32;
    for poly in polys {
        let n = poly.len();
        if n < 3 {
            continue;
        }
        for i in 0..n {
            let (x1, y1) = poly[i];
            let (x2, y2) = poly[(i + 1) % n];
            if y1 <= y {
                if y2 > y && (x2 - x1) * (y - y1) - (x - x1) * (y2 - y1) > 0.0 {
                    winding += 1;
                }
            } else if y2 <= y && (x2 - x1) * (y - y1) - (x - x1) * (y2 - y1) < 0.0 {
                winding -= 1;
            }
        }
    }
    winding != 0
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dom::parse_html_chunked;
    use crate::svg::build_svg_display_list;

    #[test]
    fn cpu_rasterizer_paints_filled_rect_and_circle() {
        let html = r##"<!doctype html><html><body>
            <svg width="32" height="32" viewBox="0 0 32 32">
                <rect x="4" y="4" width="24" height="24" fill="#ff0000"/>
                <circle cx="16" cy="16" r="6" fill="#00ff00"/>
            </svg>
        </body></html>"##;
        let dom = parse_html_chunked(html);
        let svg_slot = (0..dom.len() as u32)
            .find(|&i| dom.get(i).and_then(|s| s.tag()) == Some("svg"))
            .expect("svg slot");
        let list = build_svg_display_list(&dom, svg_slot, 32.0, 32.0);
        let rgba = rasterize_svg_display_list_cpu(&list, 32, 32);
        assert_eq!(rgba.len(), 32 * 32 * 4);
        // Corner pixel outside rect is transparent.
        assert_eq!(&rgba[0..4], &[0, 0, 0, 0]);
        // Pixel inside rect but outside circle is red.
        let rect_idx = (6 * 32 + 6) * 4;
        assert_eq!(&rgba[rect_idx..rect_idx + 4], &[255, 0, 0, 255]);
        // Center pixel inside circle is green.
        let center_idx = (16 * 32 + 16) * 4;
        assert_eq!(&rgba[center_idx..center_idx + 4], &[0, 255, 0, 255]);
    }
}
