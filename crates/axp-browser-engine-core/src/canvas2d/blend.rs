//! Alpha box-blur and Porter-Duff / separable blend-mode buffer compositing.

use super::types::CanvasCompositeOp;

/// Copy premultiplied RGBA8 pixels from `src` into `dst`, converting to straight alpha.
pub(crate) fn unpremultiply_rgba_into(src: &[u8], dst: &mut Vec<u8>) {
    dst.resize(src.len(), 0);
    dst.copy_from_slice(src);
    for px in dst.as_chunks_mut::<4>().0 {
        let a = px[3];
        if a > 0 && a < 255 {
            let af = f32::from(a);
            px[0] = (f32::from(px[0]) * 255.0 / af).round().clamp(0.0, 255.0) as u8;
            px[1] = (f32::from(px[1]) * 255.0 / af).round().clamp(0.0, 255.0) as u8;
            px[2] = (f32::from(px[2]) * 255.0 / af).round().clamp(0.0, 255.0) as u8;
        }
    }
}

/// Apply a separable box blur to the alpha channel of an RGBA8 buffer in `O(w * h)`.
pub(crate) fn box_blur_alpha(src: &[u8], width: u32, height: u32, radius: usize) -> Vec<u8> {
    if radius == 0 || width == 0 || height == 0 {
        return src.to_vec();
    }
    let w = width as usize;
    let h = height as usize;
    let mut tmp = vec![0u8; src.len()];
    let mut out = vec![0u8; src.len()];

    for y in 0..h {
        let row = y * w;
        let mut sum = 0u32;
        let init_end = radius.min(w - 1);
        for sx in 0..=init_end {
            sum += u32::from(src[(row + sx) * 4 + 3]);
        }
        let mut count = (init_end + 1) as u32;
        for x in 0..w {
            tmp[(row + x) * 4 + 3] = (sum / count) as u8;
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

    for x in 0..w {
        let mut sum = 0u32;
        let init_end = radius.min(h - 1);
        for sy in 0..=init_end {
            sum += u32::from(tmp[(sy * w + x) * 4 + 3]);
        }
        let mut count = (init_end + 1) as u32;
        for y in 0..h {
            out[(y * w + x) * 4 + 3] = (sum / count) as u8;
            let add_y = y + radius + 1;
            if add_y < h {
                sum += u32::from(tmp[(add_y * w + x) * 4 + 3]);
                count += 1;
            }
            if y >= radius {
                sum -= u32::from(tmp[((y - radius) * w + x) * 4 + 3]);
                count -= 1;
            }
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
            if s_px[3] == 255 {
                d_px.copy_from_slice(s_px);
                continue;
            }
            let blended = blend_pixel(*s_px, *d_px, op);
            d_px.copy_from_slice(&blended);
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
