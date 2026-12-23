//! Alpha box-blur and Porter-Duff / separable blend-mode buffer compositing.

use super::types::{CanvasCompositeOp, ClipRect};

const fn build_unpremul_table() -> [u16; 256] {
    let mut table = [0u16; 256];
    let mut a = 1u32;
    while a < 256 {
        table[a as usize] = (((255u32 << 8) + (a / 2)) / a) as u16;
        a += 1;
    }
    table
}

/// Fixed-point reciprocal table mapping straight-alpha denominator `a` in `1..=255`
/// to `round(255 * 256 / a)`.
const UNPREMUL_TABLE: [u16; 256] = build_unpremul_table();

#[inline]
fn mul_div_255(x: u32) -> u32 {
    let t = x + 128;
    (t + (t >> 8)) >> 8
}

/// Copy premultiplied RGBA8 pixels from `src` into `dst`, converting to straight alpha.
pub(crate) fn unpremultiply_rgba_into(src: &[u8], dst: &mut Vec<u8>) {
    dst.resize(src.len(), 0);
    let (src_px, src_rem) = src.as_chunks::<4>();
    let (dst_px, dst_rem) = dst.as_chunks_mut::<4>();
    for (s, d) in src_px.iter().zip(dst_px.iter_mut()) {
        let a = s[3];
        if a == 0 || a == 255 {
            *d = *s;
            continue;
        }
        let inv = u32::from(UNPREMUL_TABLE[a as usize]);
        d[0] = ((u32::from(s[0]) * inv + 128) >> 8).min(255) as u8;
        d[1] = ((u32::from(s[1]) * inv + 128) >> 8).min(255) as u8;
        d[2] = ((u32::from(s[2]) * inv + 128) >> 8).min(255) as u8;
        d[3] = a;
    }
    dst_rem.copy_from_slice(src_rem);
}

#[inline]
fn div_with_recip(sum: u32, count: u32, window: u32, recip: Option<u32>) -> u8 {
    if let Some(r) = recip
        && count == window
    {
        ((sum * r) >> 16) as u8
    } else {
        (sum / count) as u8
    }
}

/// Apply a separable box blur to the alpha channel of an RGBA8 buffer in `O(w * h)`.
/// Returns a 1-byte-per-pixel alpha buffer of length `width * height`.
pub(crate) fn box_blur_alpha(src: &[u8], width: u32, height: u32, radius: usize) -> Vec<u8> {
    let w = width as usize;
    let h = height as usize;
    if w == 0 || h == 0 {
        return Vec::new();
    }
    if radius == 0 {
        return src.as_chunks::<4>().0.iter().map(|px| px[3]).collect();
    }
    let window = 2 * radius + 1;
    let recip = (window <= 255).then(|| (1u32 << 16).div_ceil(window as u32));
    let mut tmp = vec![0u8; w * h];
    let mut out = vec![0u8; w * h];

    blur_horizontal(src, &mut tmp, w, h, radius, window as u32, recip);
    blur_vertical(&tmp, &mut out, w, h, radius, window as u32, recip);
    out
}

fn blur_horizontal(
    src: &[u8],
    tmp: &mut [u8],
    w: usize,
    h: usize,
    radius: usize,
    window: u32,
    recip: Option<u32>,
) {
    let init_end = radius.min(w - 1);
    for y in 0..h {
        let row = y * w;
        let mut sum = 0u32;
        for sx in 0..=init_end {
            sum += u32::from(src[(row + sx) * 4 + 3]);
        }
        let mut count = (init_end + 1) as u32;
        for x in 0..w {
            tmp[row + x] = div_with_recip(sum, count, window, recip);
            let add_x = x + radius + 1;
            if add_x < w {
                sum += u32::from(src[(row + add_x) * 4 + 3]);
                count += 1;
            }
            if x >= radius {
                sum -= u32::from(src[(row + x - radius) * 4 + 3]);
                count -= 1;
            }
        }
    }
}

fn blur_vertical(
    tmp: &[u8],
    out: &mut [u8],
    w: usize,
    h: usize,
    radius: usize,
    window: u32,
    recip: Option<u32>,
) {
    let init_end = radius.min(h - 1);
    for x in 0..w {
        let mut sum = 0u32;
        for sy in 0..=init_end {
            sum += u32::from(tmp[sy * w + x]);
        }
        let mut count = (init_end + 1) as u32;
        for y in 0..h {
            out[y * w + x] = div_with_recip(sum, count, window, recip);
            let add_y = y + radius + 1;
            if add_y < h {
                sum += u32::from(tmp[add_y * w + x]);
                count += 1;
            }
            if y >= radius {
                sum -= u32::from(tmp[(y - radius) * w + x]);
                count -= 1;
            }
        }
    }
}

/// Composite `src` RGBA8 layer into `dst` RGBA8 buffer using `op`.
pub(crate) fn composite_buffer(src: &[u8], dst: &mut [u8], op: CanvasCompositeOp) {
    if op == CanvasCompositeOp::Copy {
        let len = src.len().min(dst.len());
        dst[..len].copy_from_slice(&src[..len]);
        return;
    }
    if op == CanvasCompositeOp::SourceOver {
        for (s_px, d_px) in src
            .as_chunks::<4>()
            .0
            .iter()
            .zip(dst.as_chunks_mut::<4>().0.iter_mut())
        {
            if s_px[3] == 0 {
                continue;
            }
            if s_px[3] == 255 || d_px[3] == 0 {
                d_px.copy_from_slice(s_px);
                continue;
            }
            *d_px = blend_source_over(*s_px, *d_px);
        }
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

#[inline]
fn blend_source_over(src: [u8; 4], dst: [u8; 4]) -> [u8; 4] {
    let sa = u32::from(src[3]);
    if sa == 0 {
        return dst;
    }
    let da = u32::from(dst[3]);
    if sa == 255 || da == 0 {
        return src;
    }
    let inv_sa = 255 - sa;
    let da_w = mul_div_255(da * inv_sa);
    let out_a = sa + da_w;
    let r_p = mul_div_255(u32::from(src[0]) * sa + u32::from(dst[0]) * da_w);
    let g_p = mul_div_255(u32::from(src[1]) * sa + u32::from(dst[1]) * da_w);
    let b_p = mul_div_255(u32::from(src[2]) * sa + u32::from(dst[2]) * da_w);
    if out_a == 255 {
        return [r_p as u8, g_p as u8, b_p as u8, 255];
    }
    let inv_a = u32::from(UNPREMUL_TABLE[out_a as usize]);
    [
        ((r_p * inv_a + 128) >> 8).min(255) as u8,
        ((g_p * inv_a + 128) >> 8).min(255) as u8,
        ((b_p * inv_a + 128) >> 8).min(255) as u8,
        out_a as u8,
    ]
}

fn blend_pixel(src: [u8; 4], dst: [u8; 4], op: CanvasCompositeOp) -> [u8; 4] {
    if op == CanvasCompositeOp::SourceOver {
        return blend_source_over(src, dst);
    }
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

/// Shade `out` RGBA8 buffer by sampling `sample(x, y)` weighted by `mask` alpha and `global_alpha`.
pub(crate) fn shade_with_mask(
    mask: &[u8],
    out: &mut Vec<u8>,
    width: u32,
    height: u32,
    global_alpha: f64,
    sample: impl Fn(u32, u32) -> [u8; 4],
) {
    let row_bytes = (width as usize).saturating_mul(4);
    out.resize(mask.len(), 0);
    if row_bytes == 0 || height == 0 {
        return;
    }
    let ga = global_alpha.clamp(0.0, 1.0) as f32;
    for (py, (mask_row, out_row)) in mask
        .chunks_exact(row_bytes)
        .zip(out.chunks_exact_mut(row_bytes))
        .take(height as usize)
        .enumerate()
    {
        let py_u32 = py as u32;
        for (px, (m_px, d_px)) in mask_row
            .as_chunks::<4>()
            .0
            .iter()
            .zip(out_row.as_chunks_mut::<4>().0.iter_mut())
            .enumerate()
        {
            let ma = m_px[3];
            if ma == 0 {
                d_px.fill(0);
                continue;
            }
            let c = sample(px as u32, py_u32);
            let a = (f32::from(c[3]) * (f32::from(ma) / 255.0) * ga)
                .round()
                .clamp(0.0, 255.0) as u8;
            d_px.copy_from_slice(&[c[0], c[1], c[2], a]);
        }
    }
}

/// Zero pixels outside `clip` and attenuate alpha inside by optional RGBA8 `mask`.
pub(crate) fn apply_clip(
    layer: &mut [u8],
    width: u32,
    height: u32,
    clip: ClipRect,
    mask: Option<&[u8]>,
) {
    let (w, h) = (width as usize, height as usize);
    let row_bytes = w.saturating_mul(4);
    if row_bytes == 0 || h == 0 {
        return;
    }
    let cx0 = (clip.x0.floor().max(0.0) as usize).min(w);
    let cy0 = (clip.y0.floor().max(0.0) as usize).min(h);
    let cx1 = (clip.x1.ceil().max(0.0) as usize).min(w);
    let cy1 = (clip.y1.ceil().max(0.0) as usize).min(h);
    for (py, row) in layer.chunks_exact_mut(row_bytes).take(h).enumerate() {
        if py < cy0 || py >= cy1 || cx0 >= cx1 {
            row.fill(0);
            continue;
        }
        row[..cx0 * 4].fill(0);
        row[cx1 * 4..].fill(0);
        let range = py * row_bytes + cx0 * 4..py * row_bytes + cx1 * 4;
        let Some(cm_row) = mask.and_then(|cm| cm.get(range)) else {
            continue;
        };
        for (px, m_px) in row[cx0 * 4..cx1 * 4]
            .as_chunks_mut::<4>()
            .0
            .iter_mut()
            .zip(cm_row.as_chunks::<4>().0.iter())
        {
            let a = ((u16::from(px[3]) * u16::from(m_px[3]) + 127) / 255) as u8;
            if a == 0 {
                px.fill(0);
            } else {
                px[3] = a;
            }
        }
    }
}
