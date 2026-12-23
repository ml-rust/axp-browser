//! Software triangle rasterizer and vertex decoding helpers for [`super::webgl2::WebGl2Context`].

use std::collections::HashMap;

#[derive(Debug, Clone, Copy)]
pub(crate) struct AttribPointer {
    pub(crate) size: usize,
    pub(crate) stride_floats: usize,
    pub(crate) offset_floats: usize,
    pub(crate) enabled: bool,
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct Vertex {
    pub(crate) x: f32,
    pub(crate) y: f32,
    pub(crate) r: f32,
    pub(crate) g: f32,
    pub(crate) b: f32,
    pub(crate) a: f32,
}

pub(crate) fn clamp01(v: f32) -> f32 {
    if v.is_finite() {
        v.clamp(0.0, 1.0)
    } else {
        0.0
    }
}

pub(crate) fn to_u8(v: f32) -> u8 {
    (clamp01(v) * 255.0).round() as u8
}

pub(crate) fn rasterize_triangle(
    rgba: &mut [u8],
    width: u32,
    height: u32,
    viewport: (i32, i32, i32, i32),
    v0: Vertex,
    v1: Vertex,
    v2: Vertex,
) {
    let (vp_x, vp_y, vp_w, vp_h) = viewport;
    if vp_w <= 0 || vp_h <= 0 || width == 0 || height == 0 {
        return;
    }
    let p0 = ndc_to_screen(v0.x, v0.y, vp_x, vp_y, vp_w, vp_h);
    let p1 = ndc_to_screen(v1.x, v1.y, vp_x, vp_y, vp_w, vp_h);
    let p2 = ndc_to_screen(v2.x, v2.y, vp_x, vp_y, vp_w, vp_h);
    if !all_finite(p0, p1, p2) {
        return;
    }

    let area = edge_fn(p0, p1, p2);
    if !area.is_finite() || area.abs() < 1e-6 {
        return;
    }
    let min_x = p0.0.min(p1.0).min(p2.0).floor().max(0.0) as i32;
    let max_x = p0.0.max(p1.0).max(p2.0).ceil().min(width as f32) as i32;
    let min_y = p0.1.min(p1.1).min(p2.1).floor().max(0.0) as i32;
    let max_y = p0.1.max(p1.1).max(p2.1).ceil().min(height as f32) as i32;
    if min_x >= max_x || min_y >= max_y {
        return;
    }

    let inv_area = 1.0 / area;
    let dx = [
        (p2.1 - p1.1) * inv_area,
        (p0.1 - p2.1) * inv_area,
        (p1.1 - p0.1) * inv_area,
    ];
    let dy = [
        (p1.0 - p2.0) * inv_area,
        (p2.0 - p0.0) * inv_area,
        (p0.0 - p1.0) * inv_area,
    ];
    let start = (min_x as f32 + 0.5, min_y as f32 + 0.5);
    let mut w_row = [
        edge_fn(p1, p2, start) * inv_area,
        edge_fn(p2, p0, start) * inv_area,
        edge_fn(p0, p1, start) * inv_area,
    ];
    let flat_px = flat_opaque_pixel(v0, v1, v2);
    let max_t = (max_x - min_x - 1) as f32;
    let w_usize = width as usize;

    for y in min_y..max_y {
        if let Some((t_lo, t_hi)) = scanline_span(w_row, dx, max_t) {
            let x0 = (min_x + t_lo) as usize;
            let x1 = (min_x + t_hi) as usize;
            let row_base = (y as usize) * w_usize;
            if let Some(px) = flat_px {
                let start_byte = (row_base + x0) * 4;
                let end_byte = (row_base + x1 + 1) * 4;
                if let Some(slice) = rgba.get_mut(start_byte..end_byte) {
                    slice.as_chunks_mut::<4>().0.fill(px);
                }
            } else {
                shade_scanline_span(rgba, row_base, x0, x1, min_x, w_row, dx, v0, v1, v2);
            }
        }
        w_row[0] += dy[0];
        w_row[1] += dy[1];
        w_row[2] += dy[2];
    }
}

#[inline]
fn all_finite(p0: (f32, f32), p1: (f32, f32), p2: (f32, f32)) -> bool {
    p0.0.is_finite()
        && p0.1.is_finite()
        && p1.0.is_finite()
        && p1.1.is_finite()
        && p2.0.is_finite()
        && p2.1.is_finite()
}

#[inline]
fn flat_opaque_pixel(v0: Vertex, v1: Vertex, v2: Vertex) -> Option<[u8; 4]> {
    if v0.a >= 1.0
        && v1.a >= 1.0
        && v2.a >= 1.0
        && v0.r == v1.r
        && v0.r == v2.r
        && v0.g == v1.g
        && v0.g == v2.g
        && v0.b == v1.b
        && v0.b == v2.b
    {
        Some([to_u8(v0.r), to_u8(v0.g), to_u8(v0.b), 255])
    } else {
        None
    }
}

#[inline]
fn scanline_span(w: [f32; 3], dx: [f32; 3], max_t: f32) -> Option<(i32, i32)> {
    const EPS: f32 = -1e-5;
    let mut lo = 0.0f32;
    let mut hi = max_t;
    for i in 0..3 {
        let d = dx[i];
        if d > 0.0 {
            lo = lo.max((EPS - w[i]) / d);
        } else if d < 0.0 {
            hi = hi.min((EPS - w[i]) / d);
        } else if w[i] < EPS {
            return None;
        }
    }
    let t_lo = lo.ceil() as i32;
    let t_hi = hi.floor() as i32;
    (t_lo <= t_hi).then_some((t_lo, t_hi))
}

#[allow(clippy::too_many_arguments)]
fn shade_scanline_span(
    rgba: &mut [u8],
    row_base: usize,
    x0: usize,
    x1: usize,
    min_x: i32,
    w_row: [f32; 3],
    dx: [f32; 3],
    v0: Vertex,
    v1: Vertex,
    v2: Vertex,
) {
    let t0 = (x0 as i32 - min_x) as f32;
    let mut w0 = w_row[0] + t0 * dx[0];
    let mut w1 = w_row[1] + t0 * dx[1];
    let mut w2 = w_row[2] + t0 * dx[2];
    for x in x0..=x1 {
        let r = clamp01(w0 * v0.r + w1 * v1.r + w2 * v2.r);
        let g = clamp01(w0 * v0.g + w1 * v1.g + w2 * v2.g);
        let b = clamp01(w0 * v0.b + w1 * v1.b + w2 * v2.b);
        let a = clamp01(w0 * v0.a + w1 * v1.a + w2 * v2.a);
        let idx = (row_base + x) * 4;
        if let Some(dst) = rgba.get_mut(idx..idx + 4) {
            if a >= 1.0 {
                dst[0] = to_u8(r);
                dst[1] = to_u8(g);
                dst[2] = to_u8(b);
                dst[3] = 255;
            } else {
                let inv_a = 1.0 - a;
                dst[0] = to_u8(r * a + (dst[0] as f32 / 255.0) * inv_a);
                dst[1] = to_u8(g * a + (dst[1] as f32 / 255.0) * inv_a);
                dst[2] = to_u8(b * a + (dst[2] as f32 / 255.0) * inv_a);
                dst[3] = to_u8(a + (dst[3] as f32 / 255.0) * inv_a);
            }
        }
        w0 += dx[0];
        w1 += dx[1];
        w2 += dx[2];
    }
}

fn ndc_to_screen(x: f32, y: f32, vp_x: i32, vp_y: i32, vp_w: i32, vp_h: i32) -> (f32, f32) {
    let sx = vp_x as f32 + (x * 0.5 + 0.5) * vp_w as f32;
    let sy = vp_y as f32 + (0.5 - y * 0.5) * vp_h as f32;
    (sx, sy)
}

fn edge_fn(a: (f32, f32), b: (f32, f32), p: (f32, f32)) -> f32 {
    (p.0 - a.0) * (b.1 - a.1) - (p.1 - a.1) * (b.0 - a.0)
}

pub(crate) fn parse_fragment_vec4_color(source: &str) -> Option<[f32; 4]> {
    let idx = source.find("vec4(")?;
    let rest = &source[idx + 5..];
    let end = rest.find(')')?;
    let mut parts = rest[..end].split(',');
    let r = parts.next()?.trim().parse::<f32>().ok()?;
    let g = parts.next()?.trim().parse::<f32>().ok()?;
    let b = parts.next()?.trim().parse::<f32>().ok()?;
    let a = parts.next()?.trim().parse::<f32>().ok()?;
    Some([clamp01(r), clamp01(g), clamp01(b), clamp01(a)])
}

pub(crate) fn decode_vertices(
    data: &[f32],
    attribs: &HashMap<u32, AttribPointer>,
    default_color: [f32; 4],
    first: usize,
    count: usize,
) -> Vec<Vertex> {
    if let Some(pos) = attribs.get(&0).filter(|a| a.enabled) {
        let col = attribs.get(&1).filter(|a| a.enabled);
        return decode_attrib_vertices(data, pos, col, default_color, first, count);
    }
    let floats_per_vertex = infer_stride(data.len());
    let mut out = Vec::with_capacity(count);
    for i in 0..count {
        let base = first.saturating_add(i).saturating_mul(floats_per_vertex);
        let Some(end) = base.checked_add(floats_per_vertex) else {
            break;
        };
        if end > data.len() {
            break;
        }
        let c = match floats_per_vertex {
            6 => [
                data[base + 2],
                data[base + 3],
                data[base + 4],
                data[base + 5],
            ],
            5 => [data[base + 2], data[base + 3], data[base + 4], 1.0],
            _ => default_color,
        };
        out.push(make_vertex(data[base], data[base + 1], c));
    }
    out
}

fn decode_attrib_vertices(
    data: &[f32],
    pos: &AttribPointer,
    col: Option<&AttribPointer>,
    default_color: [f32; 4],
    first: usize,
    count: usize,
) -> Vec<Vertex> {
    let stride = pos.stride_floats.max(pos.size);
    let mut out = Vec::with_capacity(count);
    for i in 0..count {
        let vi = first.saturating_add(i);
        let p_base = pos.offset_floats.saturating_add(vi.saturating_mul(stride));
        let Some(y_idx) = p_base.checked_add(1) else {
            break;
        };
        if y_idx >= data.len() {
            break;
        }
        let c = col
            .and_then(|ca| read_color_attrib(data, ca, vi))
            .unwrap_or(default_color);
        out.push(make_vertex(data[p_base], data[y_idx], c));
    }
    out
}

fn read_color_attrib(data: &[f32], ca: &AttribPointer, vi: usize) -> Option<[f32; 4]> {
    let cs = ca.stride_floats.max(ca.size);
    let cb = ca.offset_floats.saturating_add(vi.saturating_mul(cs));
    let cb_2 = cb.checked_add(2)?;
    if cb_2 >= data.len() {
        return None;
    }
    let a = if ca.size >= 4
        && let Some(cb_3) = cb.checked_add(3)
        && cb_3 < data.len()
    {
        data[cb_3]
    } else {
        1.0
    };
    Some([data[cb], data[cb + 1], data[cb_2], a])
}

fn make_vertex(x: f32, y: f32, c: [f32; 4]) -> Vertex {
    Vertex {
        x,
        y,
        r: clamp01(c[0]),
        g: clamp01(c[1]),
        b: clamp01(c[2]),
        a: clamp01(c[3]),
    }
}

fn infer_stride(len: usize) -> usize {
    if len >= 18 && len.is_multiple_of(6) {
        6
    } else if len >= 15 && len.is_multiple_of(5) {
        5
    } else if len >= 9 && len.is_multiple_of(3) {
        3
    } else {
        2
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn copy_rgba_rect(
    src: &[u8],
    src_w: u32,
    src_h: u32,
    x: i32,
    y: i32,
    width: i32,
    height: i32,
    out: &mut [u8],
) {
    for row in 0..height {
        let sy = y.saturating_add(row);
        if sy < 0 || sy >= src_h as i32 {
            continue;
        }
        for col in 0..width {
            let sx = x.saturating_add(col);
            if sx < 0 || sx >= src_w as i32 {
                continue;
            }
            let s_idx = ((sy as usize) * (src_w as usize) + (sx as usize)) * 4;
            let d_idx = ((row as usize) * (width as usize) + (col as usize)) * 4;
            out[d_idx..d_idx + 4].copy_from_slice(&src[s_idx..s_idx + 4]);
        }
    }
}

pub(crate) fn checked_webgl_bytes(
    width: u32,
    height: u32,
    max_dim: u32,
    max_bytes: usize,
) -> Result<usize, crate::error::CoreEngineError> {
    if width == 0 || height == 0 {
        return Err(crate::error::CoreEngineError::Paint(
            "WebGL2 dimensions must be non-zero".to_owned(),
        ));
    }
    if width > max_dim || height > max_dim {
        return Err(crate::error::CoreEngineError::Paint(format!(
            "WebGL2 dimensions {width}x{height} exceed MAX_WEBGL_DIM ({max_dim})"
        )));
    }
    let byte_len = (width as usize)
        .checked_mul(height as usize)
        .and_then(|px| px.checked_mul(4))
        .ok_or_else(|| {
            crate::error::CoreEngineError::Paint("WebGL2 buffer size overflow".to_owned())
        })?;
    if byte_len > max_bytes {
        return Err(crate::error::CoreEngineError::Paint(format!(
            "WebGL2 buffer {byte_len} bytes exceeds MAX_WEBGL_BYTES ({max_bytes})"
        )));
    }
    Ok(byte_len)
}

pub(crate) fn index_element_stride(index_type: u32) -> Option<usize> {
    match index_type {
        0x1401 => Some(1), // UNSIGNED_BYTE
        0x1403 => Some(2), // UNSIGNED_SHORT
        0x1405 => Some(4), // UNSIGNED_INT
        _ => None,
    }
}

pub(crate) fn validate_tex_image_2d(
    width: u32,
    height: u32,
    data_len: usize,
    max_dim: u32,
    max_bytes: usize,
) -> Result<(), crate::error::CoreEngineError> {
    if width == 0 || height == 0 || width > max_dim || height > max_dim {
        return Err(crate::error::CoreEngineError::Paint(format!(
            "WebGL2 texImage2D dimensions {width}x{height} out of bounds"
        )));
    }
    let expected = (width as usize)
        .checked_mul(height as usize)
        .and_then(|px| px.checked_mul(4))
        .ok_or_else(|| {
            crate::error::CoreEngineError::Paint("WebGL2 texImage2D size overflow".to_owned())
        })?;
    if expected > max_bytes || data_len > max_bytes {
        return Err(crate::error::CoreEngineError::Paint(format!(
            "WebGL2 texImage2D payload {data_len} bytes exceeds maximum ({max_bytes})"
        )));
    }
    if data_len != expected {
        return Err(crate::error::CoreEngineError::Paint(format!(
            "WebGL2 texImage2D payload length {data_len} does not match expected {expected}"
        )));
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn rasterize_indexed_triangles(
    rgba: &mut [u8],
    width: u32,
    height: u32,
    viewport: (i32, i32, i32, i32),
    vdata: &[f32],
    edata: &[f32],
    attribs: &HashMap<u32, AttribPointer>,
    default_color: [f32; 4],
    count: usize,
    index_type: u32,
    offset: usize,
    max_vertices: usize,
) -> bool {
    let Some(stride) = index_element_stride(index_type) else {
        return false;
    };
    if !offset.is_multiple_of(stride) {
        return false;
    }
    let vertices = decode_vertices(vdata, attribs, default_color, 0, max_vertices);
    let start = (offset / stride).min(edata.len());
    let indices: Vec<Option<usize>> = edata[start..]
        .iter()
        .take(count)
        .map(|&idx| (idx.is_finite() && idx >= 0.0).then_some(idx as usize))
        .collect();
    let mut drew = false;
    for tri in indices.as_chunks::<3>().0 {
        let [Some(i0), Some(i1), Some(i2)] = *tri else {
            continue;
        };
        if let (Some(&v0), Some(&v1), Some(&v2)) =
            (vertices.get(i0), vertices.get(i1), vertices.get(i2))
        {
            rasterize_triangle(rgba, width, height, viewport, v0, v1, v2);
            drew = true;
        }
    }
    drew
}
