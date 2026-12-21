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
    if vp_w <= 0 || vp_h <= 0 {
        return;
    }
    let p0 = ndc_to_screen(v0.x, v0.y, vp_x, vp_y, vp_w, vp_h);
    let p1 = ndc_to_screen(v1.x, v1.y, vp_x, vp_y, vp_w, vp_h);
    let p2 = ndc_to_screen(v2.x, v2.y, vp_x, vp_y, vp_w, vp_h);

    if !p0.0.is_finite()
        || !p0.1.is_finite()
        || !p1.0.is_finite()
        || !p1.1.is_finite()
        || !p2.0.is_finite()
        || !p2.1.is_finite()
    {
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

    let inv_area = 1.0 / area;
    for y in min_y..max_y {
        for x in min_x..max_x {
            let p = (x as f32 + 0.5, y as f32 + 0.5);
            let w0 = edge_fn(p1, p2, p) * inv_area;
            let w1 = edge_fn(p2, p0, p) * inv_area;
            let w2 = edge_fn(p0, p1, p) * inv_area;
            if w0 < -1e-5 || w1 < -1e-5 || w2 < -1e-5 {
                continue;
            }
            let r = clamp01(w0 * v0.r + w1 * v1.r + w2 * v2.r);
            let g = clamp01(w0 * v0.g + w1 * v1.g + w2 * v2.g);
            let b = clamp01(w0 * v0.b + w1 * v1.b + w2 * v2.b);
            let a = clamp01(w0 * v0.a + w1 * v1.a + w2 * v2.a);
            blend_pixel(rgba, width, height, x as u32, y as u32, [r, g, b, a]);
        }
    }
}

fn blend_pixel(rgba: &mut [u8], width: u32, height: u32, x: u32, y: u32, color: [f32; 4]) {
    let [r, g, b, a] = color;
    if x >= width || y >= height {
        return;
    }
    let idx = ((y as usize) * (width as usize) + (x as usize)) * 4;
    if idx + 4 > rgba.len() {
        return;
    }
    let inv_a = 1.0 - a;
    let dr = rgba[idx] as f32 / 255.0;
    let dg = rgba[idx + 1] as f32 / 255.0;
    let db = rgba[idx + 2] as f32 / 255.0;
    let da = rgba[idx + 3] as f32 / 255.0;
    rgba[idx] = to_u8(r * a + dr * inv_a);
    rgba[idx + 1] = to_u8(g * a + dg * inv_a);
    rgba[idx + 2] = to_u8(b * a + db * inv_a);
    rgba[idx + 3] = to_u8(a + da * inv_a);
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
