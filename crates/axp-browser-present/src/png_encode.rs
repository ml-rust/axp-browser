//! Pure-Rust RGBA8 crop, deterministic downscale, and encoder-only PNG writer.
//!
//! Contains zero image decoding/parsing logic and zero `unsafe` code so it can
//! safely run inside the host process after mandatory `mask_rgba_for_agent` redaction.

use std::borrow::Cow;
use std::io::Write;

use flate2::Compression;
use flate2::write::ZlibEncoder;

use crate::error::PresentError;
use crate::surface::DamageRect;

/// Default maximum width or height (in pixels) for agent capture output.
pub const DEFAULT_CAPTURE_MAX_SIDE: u32 = 1_536;
/// Hard ceiling on caller-supplied `max_side` for agent capture output.
pub const HARD_CAPTURE_MAX_SIDE: u32 = 2_048;
/// Hard ceiling on encoded PNG byte length returned inline (`1.5 MiB`).
pub const MAX_ENCODED_CAPTURE_BYTES: usize = 1_536 * 1_024;

const PNG_SIGNATURE: &[u8; 8] = b"\x89PNG\r\n\x1a\n";
const CRC32_POLY: u32 = 0xEDB8_8320;
const CRC32_TABLE: [u32; 256] = build_crc32_table();

const fn build_crc32_table() -> [u32; 256] {
    let mut table = [0u32; 256];
    let mut i = 0;
    while i < 256 {
        let mut crc = i as u32;
        let mut bit = 0;
        while bit < 8 {
            let mask = (crc & 1).wrapping_neg();
            crc = (crc >> 1) ^ (CRC32_POLY & mask);
            bit += 1;
        }
        table[i] = crc;
        i += 1;
    }
    table
}

fn check_rgba_len(width: u32, height: u32, rgba: &[u8]) -> Result<usize, PresentError> {
    let expected = (width as usize)
        .checked_mul(height as usize)
        .and_then(|pixels| pixels.checked_mul(4))
        .ok_or(PresentError::CanvasBudgetExceeded {
            width,
            height,
            bytes: 0,
            reason: "RGBA byte size overflow",
        })?;
    if rgba.len() != expected {
        return Err(PresentError::InvalidBufferSize {
            expected,
            actual: rgba.len(),
        });
    }
    Ok(expected)
}

/// Crop an RGBA8 buffer to `region`, rejecting empty or out-of-bounds rectangles.
pub fn crop_rgba(
    width: u32,
    height: u32,
    rgba: &[u8],
    region: DamageRect,
) -> Result<(u32, u32, Vec<u8>), PresentError> {
    let _ = check_rgba_len(width, height, rgba)?;
    if region.width == 0 || region.height == 0 {
        return Err(PresentError::InvalidRegion {
            detail: "crop width and height must be >= 1".to_owned(),
        });
    }
    let end_x = region
        .x
        .checked_add(region.width)
        .ok_or_else(|| PresentError::InvalidRegion {
            detail: "crop x + width overflow".to_owned(),
        })?;
    let end_y = region
        .y
        .checked_add(region.height)
        .ok_or_else(|| PresentError::InvalidRegion {
            detail: "crop y + height overflow".to_owned(),
        })?;
    if end_x > width || end_y > height {
        return Err(PresentError::InvalidRegion {
            detail: format!(
                "crop ({}, {}, {}x{}) exceeds frame bounds {width}x{height}",
                region.x, region.y, region.width, region.height
            ),
        });
    }

    let src_stride = (width as usize) * 4;
    let dst_row_bytes = (region.width as usize) * 4;
    let mut out = Vec::with_capacity(dst_row_bytes.saturating_mul(region.height as usize));
    let x_off = (region.x as usize) * 4;

    for row in region.y..end_y {
        let start = (row as usize) * src_stride + x_off;
        let end = start + dst_row_bytes;
        let slice = rgba
            .get(start..end)
            .ok_or_else(|| PresentError::InvalidRegion {
                detail: "crop source row out of bounds".to_owned(),
            })?;
        out.extend_from_slice(slice);
    }
    Ok((region.width, region.height, out))
}

/// Deterministically downscale an RGBA8 buffer so neither side exceeds `max_side`,
/// borrowing the input slice without copying when it already fits within `max_side`.
///
/// Preserves aspect ratio using nearest-neighbor sampling and guarantees output
/// dimensions are at least `1x1`.
pub fn downscale_rgba_max_side_cow<'a>(
    width: u32,
    height: u32,
    rgba: &'a [u8],
    max_side: u32,
) -> Result<(u32, u32, Cow<'a, [u8]>), PresentError> {
    let _ = check_rgba_len(width, height, rgba)?;
    if width == 0 || height == 0 {
        return Err(PresentError::InvalidRegion {
            detail: "source frame dimensions must be >= 1".to_owned(),
        });
    }
    if max_side == 0 {
        return Err(PresentError::InvalidRegion {
            detail: "max_side must be >= 1".to_owned(),
        });
    }
    let largest = width.max(height);
    if largest <= max_side {
        return Ok((width, height, Cow::Borrowed(rgba)));
    }

    let dst_w = ((u64::from(width) * u64::from(max_side)) / u64::from(largest)).max(1) as u32;
    let dst_h = ((u64::from(height) * u64::from(max_side)) / u64::from(largest)).max(1) as u32;
    let src_stride = (width as usize) * 4;
    let mut out = Vec::with_capacity((dst_w as usize) * (dst_h as usize) * 4);

    for dy in 0..dst_h {
        let sy = ((u64::from(dy) * u64::from(height)) / u64::from(dst_h)) as usize;
        let row_base = sy * src_stride;
        for dx in 0..dst_w {
            let sx = ((u64::from(dx) * u64::from(width)) / u64::from(dst_w)) as usize;
            let off = row_base + sx * 4;
            let px = rgba
                .get(off..off + 4)
                .ok_or_else(|| PresentError::InvalidRegion {
                    detail: "downscale source pixel out of bounds".to_owned(),
                })?;
            out.extend_from_slice(px);
        }
    }
    Ok((dst_w, dst_h, Cow::Owned(out)))
}

/// Deterministically downscale an RGBA8 buffer so neither side exceeds `max_side`.
///
/// Preserves aspect ratio using nearest-neighbor sampling and guarantees output
/// dimensions are at least `1x1`.
pub fn downscale_rgba_max_side(
    width: u32,
    height: u32,
    rgba: &[u8],
    max_side: u32,
) -> Result<(u32, u32, Vec<u8>), PresentError> {
    let (w, h, out) = downscale_rgba_max_side_cow(width, height, rgba, max_side)?;
    Ok((w, h, out.into_owned()))
}

/// Encode an RGBA8 buffer as a standard non-interlaced 8-bit PNG (`IHDR` + `IDAT` + `IEND`).
///
/// Fails with [`PresentError::EncodedSizeExceeded`] if the output exceeds `max_bytes`.
pub fn encode_rgba_png(
    width: u32,
    height: u32,
    rgba: &[u8],
    max_bytes: usize,
) -> Result<Vec<u8>, PresentError> {
    let _ = check_rgba_len(width, height, rgba)?;
    if width == 0 || height == 0 {
        return Err(PresentError::InvalidRegion {
            detail: "PNG dimensions must be >= 1".to_owned(),
        });
    }

    let mut ihdr = [0u8; 13];
    ihdr[0..4].copy_from_slice(&width.to_be_bytes());
    ihdr[4..8].copy_from_slice(&height.to_be_bytes());
    ihdr[8] = 8; // bit depth
    ihdr[9] = 6; // color type: RGBA
    ihdr[10] = 0; // compression: deflate
    ihdr[11] = 0; // filter: adaptive (we emit filter 0 per row)
    ihdr[12] = 0; // interlace: none

    let row_bytes = (width as usize) * 4;
    let mut encoder = ZlibEncoder::new(Vec::new(), Compression::fast());
    for y in 0..height as usize {
        let start = y * row_bytes;
        let row =
            rgba.get(start..start + row_bytes)
                .ok_or_else(|| PresentError::InvalidRegion {
                    detail: "PNG row slice out of bounds".to_owned(),
                })?;
        encoder
            .write_all(&[0u8])
            .map_err(|err| PresentError::Io(err.to_string()))?;
        encoder
            .write_all(row)
            .map_err(|err| PresentError::Io(err.to_string()))?;
    }
    let idat = encoder
        .finish()
        .map_err(|err| PresentError::Io(err.to_string()))?;

    let total_len = PNG_SIGNATURE.len() + (12 + ihdr.len()) + (12 + idat.len()) + 12;
    if total_len > max_bytes {
        return Err(PresentError::EncodedSizeExceeded {
            bytes: total_len,
            limit: max_bytes,
        });
    }

    let mut out = Vec::with_capacity(total_len);
    out.extend_from_slice(PNG_SIGNATURE);
    write_png_chunk(&mut out, *b"IHDR", &ihdr)?;
    write_png_chunk(&mut out, *b"IDAT", &idat)?;
    write_png_chunk(&mut out, *b"IEND", &[])?;
    Ok(out)
}

fn write_png_chunk(
    out: &mut Vec<u8>,
    chunk_type: [u8; 4],
    data: &[u8],
) -> Result<(), PresentError> {
    let len = u32::try_from(data.len()).map_err(|_| PresentError::InvalidRegion {
        detail: "PNG chunk exceeds u32 length".to_owned(),
    })?;
    out.extend_from_slice(&len.to_be_bytes());
    out.extend_from_slice(&chunk_type);
    out.extend_from_slice(data);
    let crc = crc32_chunk(&chunk_type, data);
    out.extend_from_slice(&crc.to_be_bytes());
    Ok(())
}

fn crc32_chunk(chunk_type: &[u8; 4], data: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFF_u32;
    for &byte in chunk_type.iter().chain(data.iter()) {
        let idx = ((crc ^ u32::from(byte)) & 0xFF) as usize;
        crc = (crc >> 8) ^ CRC32_TABLE[idx];
    }
    !crc
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn downscale_cow_borrows_when_within_max_side_and_owns_when_scaled() -> Result<(), PresentError>
    {
        let rgba = vec![0xAAu8; 4 * 4 * 4];
        let (w1, h1, same) = downscale_rgba_max_side_cow(4, 4, &rgba, 8)?;
        assert_eq!((w1, h1), (4, 4));
        assert!(matches!(same, Cow::Borrowed(_)));

        let (w2, h2, shrunk) = downscale_rgba_max_side_cow(4, 4, &rgba, 2)?;
        assert_eq!((w2, h2), (2, 2));
        assert!(matches!(shrunk, Cow::Owned(_)));
        assert_eq!(shrunk.len(), 2 * 2 * 4);
        Ok(())
    }

    #[test]
    fn crc32_table_matches_ieee_test_vector() {
        assert_eq!(crc32_chunk(b"1234", b"56789"), 0xCBF4_3926);
    }
}
