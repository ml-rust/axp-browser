//! Bounded canvas size validation, rectangle normalization, and pixel-region copy helpers.

use vello_cpu::kurbo::{Arc as KArc, BezPath, PathEl, Rect as KRect, Shape};

use crate::error::CoreEngineError;

use super::types::{MAX_CANVAS_BYTES, MAX_CANVAS_DIM, MAX_PATH_ELEMENTS};

pub(crate) fn checked_canvas_bytes(width: u32, height: u32) -> Result<usize, CoreEngineError> {
    if width == 0 || height == 0 {
        return Ok(0);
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

pub(crate) fn normalize_rect(x: f64, y: f64, width: f64, height: f64) -> Option<KRect> {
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

pub(crate) fn normalize_signed_span(origin: i32, extent: i32) -> (i64, u32) {
    if extent < 0 {
        let start = i64::from(origin) + i64::from(extent);
        (start, extent.unsigned_abs())
    } else {
        (i64::from(origin), extent as u32)
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn copy_region_rgba(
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

#[allow(clippy::too_many_arguments)]
pub(crate) fn blit_region_rgba(
    src: &[u8],
    img_w: u32,
    img_h: u32,
    dst: &mut [u8],
    dst_w: u32,
    dst_h: u32,
    dx: i32,
    dy: i32,
) -> bool {
    let dst_x0 = i64::from(dx).max(0);
    let dst_y0 = i64::from(dy).max(0);
    let dst_x1 = (i64::from(dx) + i64::from(img_w)).min(i64::from(dst_w));
    let dst_y1 = (i64::from(dy) + i64::from(img_h)).min(i64::from(dst_h));
    if dst_x0 >= dst_x1 || dst_y0 >= dst_y1 {
        return false;
    }
    let row_bytes = ((dst_x1 - dst_x0) as usize) * 4;
    let src_x0 = (dst_x0 - i64::from(dx)) as usize;
    let src_y0 = (dst_y0 - i64::from(dy)) as usize;
    let rows = (dst_y1 - dst_y0) as usize;
    for row in 0..rows {
        let s_idx = ((src_y0 + row) * (img_w as usize) + src_x0) * 4;
        let d_idx = ((dst_y0 as usize + row) * (dst_w as usize) + (dst_x0 as usize)) * 4;
        if let (Some(s_row), Some(d_row)) = (
            src.get(s_idx..s_idx + row_bytes),
            dst.get_mut(d_idx..d_idx + row_bytes),
        ) {
            d_row.copy_from_slice(s_row);
        }
    }
    true
}

pub(crate) fn append_arc_subpath(
    path: &mut BezPath,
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
        || path.elements().len() >= MAX_PATH_ELEMENTS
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
        if path.elements().len() >= MAX_PATH_ELEMENTS {
            break;
        }
        if first
            && !path.elements().is_empty()
            && let PathEl::MoveTo(pt) = el
        {
            path.line_to(pt);
        } else {
            path.push(el);
        }
        first = false;
    }
}
