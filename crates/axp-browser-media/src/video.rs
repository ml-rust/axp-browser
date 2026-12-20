//! Uncompressed `YUV4MPEG2` (Y4M) 4:2:0 video stream encoding.

use crate::error::MediaError;

/// Encode a `YUV4MPEG2` stream header for progressive 4:2:0 video (`C420jpeg`).
///
/// Requires even `width >= 2`, even `height >= 2`, and `fps >= 1`.
pub fn encode_y4m_header(width: u32, height: u32, fps: u32) -> Result<Vec<u8>, MediaError> {
    validate_y4m_dimensions(width, height)?;
    if fps == 0 {
        return Err(MediaError::InvalidDuration {
            detail: "fps must be >= 1".to_owned(),
        });
    }
    Ok(format!("YUV4MPEG2 W{width} H{height} F{fps}:1 Ip A1:1 C420jpeg\n").into_bytes())
}

/// Encode a single RGBA8 frame as a `YUV4MPEG2` `FRAME\n` packet with BT.601 4:2:0 planes.
///
/// Requires even `width >= 2`, even `height >= 2`, and `rgba.len() == width * height * 4`.
pub fn encode_y4m_frame_from_rgba(
    width: u32,
    height: u32,
    rgba: &[u8],
) -> Result<Vec<u8>, MediaError> {
    validate_y4m_dimensions(width, height)?;
    let w = width as usize;
    let h = height as usize;
    let expected = w
        .checked_mul(h)
        .and_then(|px| px.checked_mul(4))
        .ok_or(MediaError::InvalidDimensions { width, height })?;
    if rgba.len() != expected {
        return Err(MediaError::InvalidBufferSize {
            expected,
            actual: rgba.len(),
        });
    }

    let y_len = w * h;
    let chroma_w = w / 2;
    let chroma_h = h / 2;
    let uv_len = chroma_w * chroma_h;

    let mut out = Vec::with_capacity(6 + y_len + uv_len * 2);
    out.extend_from_slice(b"FRAME\n");

    let mut cb_plane = Vec::with_capacity(uv_len);
    let mut cr_plane = Vec::with_capacity(uv_len);

    // Luma plane (Y)
    for px in rgba.as_chunks::<4>().0 {
        let r = i32::from(px[0]);
        let g = i32::from(px[1]);
        let b = i32::from(px[2]);
        let y = ((77 * r + 150 * g + 29 * b + 128) >> 8).clamp(0, 255) as u8;
        out.push(y);
    }

    // 4:2:0 subsampled chroma planes (Cb, Cr) averaged over 2x2 pixel blocks.
    let stride = w * 4;
    for by in 0..chroma_h {
        let y0 = by * 2;
        let row0 = y0 * stride;
        let row1 = (y0 + 1) * stride;
        for bx in 0..chroma_w {
            let x0 = bx * 2 * 4;
            let p00 = &rgba[row0 + x0..row0 + x0 + 3];
            let p01 = &rgba[row0 + x0 + 4..row0 + x0 + 7];
            let p10 = &rgba[row1 + x0..row1 + x0 + 3];
            let p11 = &rgba[row1 + x0 + 4..row1 + x0 + 7];

            let r =
                (i32::from(p00[0]) + i32::from(p01[0]) + i32::from(p10[0]) + i32::from(p11[0]) + 2)
                    / 4;
            let g =
                (i32::from(p00[1]) + i32::from(p01[1]) + i32::from(p10[1]) + i32::from(p11[1]) + 2)
                    / 4;
            let b =
                (i32::from(p00[2]) + i32::from(p01[2]) + i32::from(p10[2]) + i32::from(p11[2]) + 2)
                    / 4;

            let cb = (128 + ((-43 * r - 85 * g + 128 * b + 128) >> 8)).clamp(0, 255) as u8;
            let cr = (128 + ((128 * r - 107 * g - 21 * b + 128) >> 8)).clamp(0, 255) as u8;
            cb_plane.push(cb);
            cr_plane.push(cr);
        }
    }

    out.extend_from_slice(&cb_plane);
    out.extend_from_slice(&cr_plane);
    Ok(out)
}

fn validate_y4m_dimensions(width: u32, height: u32) -> Result<(), MediaError> {
    if width < 2 || height < 2 || !width.is_multiple_of(2) || !height.is_multiple_of(2) {
        return Err(MediaError::InvalidDimensions { width, height });
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encodes_header_and_frame_with_expected_size() -> Result<(), MediaError> {
        let header = encode_y4m_header(4, 2, 30)?;
        assert_eq!(header, b"YUV4MPEG2 W4 H2 F30:1 Ip A1:1 C420jpeg\n");

        // 4x2 solid white RGBA
        let rgba = vec![255_u8; 4 * 2 * 4];
        let frame = encode_y4m_frame_from_rgba(4, 2, &rgba)?;
        // FRAME\n (6) + Y (8) + Cb (2) + Cr (2) = 18 bytes
        assert_eq!(frame.len(), 18);
        assert!(frame.starts_with(b"FRAME\n"));
        assert!(frame[6..14].iter().all(|&y| y >= 254));
        assert!(frame[14..18].iter().all(|&c| (127..=129).contains(&c)));
        Ok(())
    }

    #[test]
    fn rejects_odd_dimensions_zero_fps_and_bad_buffer() {
        assert_eq!(
            encode_y4m_header(3, 2, 10),
            Err(MediaError::InvalidDimensions {
                width: 3,
                height: 2,
            })
        );
        assert!(matches!(
            encode_y4m_header(2, 2, 0),
            Err(MediaError::InvalidDuration { .. })
        ));
        assert_eq!(
            encode_y4m_frame_from_rgba(2, 2, &[0_u8; 4]),
            Err(MediaError::InvalidBufferSize {
                expected: 16,
                actual: 4,
            })
        );
    }
}
