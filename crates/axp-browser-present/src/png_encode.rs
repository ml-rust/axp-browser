//! Pure-Rust RGBA8 crop, deterministic downscale, and encoder-only PNG writer.
//!
//! Contains zero image decoding/parsing logic and zero `unsafe` code so it can
//! safely run inside the host process after mandatory `mask_rgba_for_agent` redaction.

use std::borrow::Cow;
use std::io::{Read, Write};

use flate2::Compression;
use flate2::read::ZlibDecoder;
use flate2::write::ZlibEncoder;

use crate::capture::validate_canvas_budget;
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

/// Decode a non-interlaced 8-bit RGBA PNG produced by [`encode_rgba_png`].
///
/// Validates chunk CRCs, `IHDR` metadata, canvas byte budget, and zlib-compressed
/// filter-0 scanlines without external image decoder dependencies.
pub fn decode_rgba_png(bytes: &[u8]) -> Result<(u32, u32, Vec<u8>), PresentError> {
    if !bytes.starts_with(PNG_SIGNATURE) {
        return Err(PresentError::InvalidRegion {
            detail: "invalid PNG signature".to_owned(),
        });
    }
    let mut pos = PNG_SIGNATURE.len();
    let mut dims: Option<(u32, u32)> = None;
    let mut idat = Vec::new();
    let mut saw_iend = false;

    while pos < bytes.len() {
        let (chunk_type, data, next_pos) = read_png_chunk(bytes, pos)?;
        pos = next_pos;
        match &chunk_type {
            b"IHDR" => dims = Some(parse_rgba_ihdr(data)?),
            b"IDAT" => idat.extend_from_slice(data),
            b"IEND" => {
                saw_iend = true;
                break;
            }
            _ => {}
        }
    }
    if !saw_iend {
        return Err(PresentError::InvalidRegion {
            detail: "PNG missing IEND chunk".to_owned(),
        });
    }
    let (width, height) = dims.ok_or_else(|| PresentError::InvalidRegion {
        detail: "PNG missing IHDR chunk".to_owned(),
    })?;
    let rgba_len = validate_canvas_budget(width, height)? as usize;
    let row_bytes = (width as usize) * 4;
    let expected_raw = (row_bytes + 1)
        .checked_mul(height as usize)
        .ok_or_else(|| PresentError::InvalidRegion {
            detail: "PNG scanline byte count overflow".to_owned(),
        })?;
    let mut raw = Vec::with_capacity(expected_raw);
    ZlibDecoder::new(idat.as_slice())
        .take((expected_raw as u64).saturating_add(1))
        .read_to_end(&mut raw)
        .map_err(|err| PresentError::Io(err.to_string()))?;
    if raw.len() != expected_raw {
        return Err(PresentError::InvalidBufferSize {
            expected: expected_raw,
            actual: raw.len(),
        });
    }
    let mut rgba = Vec::with_capacity(rgba_len);
    for row in raw.chunks_exact(row_bytes + 1) {
        let Some((&filter, pixels)) = row.split_first() else {
            return Err(PresentError::InvalidRegion {
                detail: "empty PNG scanline".to_owned(),
            });
        };
        if filter != 0 {
            return Err(PresentError::InvalidRegion {
                detail: format!("unsupported PNG scanline filter {filter}"),
            });
        }
        rgba.extend_from_slice(pixels);
    }
    Ok((width, height, rgba))
}

fn read_png_chunk(bytes: &[u8], pos: usize) -> Result<([u8; 4], &[u8], usize), PresentError> {
    let header = bytes
        .get(pos..pos + 8)
        .ok_or_else(|| PresentError::InvalidRegion {
            detail: "truncated PNG chunk header".to_owned(),
        })?;
    let len = u32::from_be_bytes([header[0], header[1], header[2], header[3]]) as usize;
    let chunk_type = [header[4], header[5], header[6], header[7]];
    let data_start = pos + 8;
    let data_end = data_start
        .checked_add(len)
        .ok_or_else(|| PresentError::InvalidRegion {
            detail: "PNG chunk length overflow".to_owned(),
        })?;
    let crc_end = data_end
        .checked_add(4)
        .ok_or_else(|| PresentError::InvalidRegion {
            detail: "PNG chunk CRC overflow".to_owned(),
        })?;
    let data = bytes
        .get(data_start..data_end)
        .ok_or_else(|| PresentError::InvalidRegion {
            detail: "truncated PNG chunk payload".to_owned(),
        })?;
    let crc_bytes = bytes
        .get(data_end..crc_end)
        .ok_or_else(|| PresentError::InvalidRegion {
            detail: "truncated PNG chunk CRC".to_owned(),
        })?;
    let expected_crc = u32::from_be_bytes([crc_bytes[0], crc_bytes[1], crc_bytes[2], crc_bytes[3]]);
    if crc32_chunk(&chunk_type, data) != expected_crc {
        return Err(PresentError::InvalidRegion {
            detail: "PNG chunk CRC mismatch".to_owned(),
        });
    }
    Ok((chunk_type, data, crc_end))
}

fn parse_rgba_ihdr(data: &[u8]) -> Result<(u32, u32), PresentError> {
    if data.len() != 13 {
        return Err(PresentError::InvalidRegion {
            detail: "PNG IHDR chunk must be 13 bytes".to_owned(),
        });
    }
    let width = u32::from_be_bytes([data[0], data[1], data[2], data[3]]);
    let height = u32::from_be_bytes([data[4], data[5], data[6], data[7]]);
    if width == 0 || height == 0 {
        return Err(PresentError::InvalidRegion {
            detail: "PNG dimensions must be >= 1".to_owned(),
        });
    }
    if data[8] != 8 || data[9] != 6 || data[10] != 0 || data[11] != 0 || data[12] != 0 {
        return Err(PresentError::InvalidRegion {
            detail: "unsupported PNG format (expected non-interlaced 8-bit RGBA)".to_owned(),
        });
    }
    Ok((width, height))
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

    #[test]
    fn encode_and_decode_rgba_png_round_trip() -> Result<(), PresentError> {
        let pixels = vec![
            0x18, 0x18, 0x18, 0xFF, 0xAA, 0xBB, 0xCC, 0xFF, 0x11, 0x22, 0x33, 0x80, 0x00, 0x00,
            0x00, 0xFF,
        ];
        let encoded = encode_rgba_png(2, 2, &pixels, MAX_ENCODED_CAPTURE_BYTES)?;
        let (w, h, decoded) = decode_rgba_png(&encoded)?;
        assert_eq!((w, h), (2, 2));
        assert_eq!(decoded, pixels);
        Ok(())
    }
}
