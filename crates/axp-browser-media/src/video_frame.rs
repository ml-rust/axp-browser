//! Validated planar video frame types for non-blocking playback.

use crate::error::MediaError;

/// Maximum output byte size allowed for [`VideoPlaneFrame::to_rgba8`] (16 MiB).
pub const MAX_RGBA_OUTPUT_BYTES: usize = 16 * 1024 * 1024;

/// Pixel layout for decoded video frames.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VideoPixelFormat {
    /// Planar 4:2:0 Y, U, V layout.
    Yuv420p,
    /// Semi-planar 4:2:0 Y plane with interleaved UV plane.
    Nv12,
    /// Packed 8-bit RGBA layout stored in `y_plane`.
    Rgba8,
}

/// Color matrix used to interpret YUV video planes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ColorMatrix {
    /// ITU-R BT.709 (HD video).
    Bt709,
    /// ITU-R BT.601 (SD video / JPEG).
    Bt601,
}

/// Decoded video frame backed by owned plane buffers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VideoPlaneFrame {
    /// Frame width in pixels.
    pub width: u32,
    /// Frame height in pixels.
    pub height: u32,
    /// Presentation timestamp in microseconds.
    pub pts_us: u64,
    /// Storage layout of the plane buffers.
    pub format: VideoPixelFormat,
    /// YUV-to-RGB matrix metadata.
    pub color_matrix: ColorMatrix,
    /// Luma plane for YUV formats, or packed RGBA8 bytes for `Rgba8`.
    pub y_plane: Vec<u8>,
    /// U plane for `Yuv420p`, interleaved UV plane for `Nv12`, or empty for `Rgba8`.
    pub u_plane: Vec<u8>,
    /// V plane for `Yuv420p`, or empty for `Nv12` and `Rgba8`.
    pub v_plane: Vec<u8>,
}

impl VideoPlaneFrame {
    /// Check dimensions, chroma subsampling alignment, arithmetic overflow, and plane lengths.
    pub fn validate_planes(&self) -> Result<(), MediaError> {
        if self.width == 0 || self.height == 0 {
            return Err(MediaError::InvalidDimensions {
                width: self.width,
                height: self.height,
            });
        }

        let w = self.width as usize;
        let h = self.height as usize;

        match self.format {
            VideoPixelFormat::Yuv420p => {
                check_even_dims(self.width, self.height)?;
                let y_expected = checked_mul_dims(w, h, self.width, self.height)?;
                let uv_expected = checked_mul_dims(w / 2, h / 2, self.width, self.height)?;
                check_plane_len(self.y_plane.len(), y_expected)?;
                check_plane_len(self.u_plane.len(), uv_expected)?;
                check_plane_len(self.v_plane.len(), uv_expected)?;
            }
            VideoPixelFormat::Nv12 => {
                check_even_dims(self.width, self.height)?;
                let y_expected = checked_mul_dims(w, h, self.width, self.height)?;
                let uv_expected = checked_mul_dims(w, h / 2, self.width, self.height)?;
                check_plane_len(self.y_plane.len(), y_expected)?;
                check_plane_len(self.u_plane.len(), uv_expected)?;
                check_plane_len(self.v_plane.len(), 0)?;
            }
            VideoPixelFormat::Rgba8 => {
                let expected = checked_mul_dims(w, h, self.width, self.height)?
                    .checked_mul(4)
                    .ok_or(MediaError::InvalidDimensions {
                        width: self.width,
                        height: self.height,
                    })?;
                check_plane_len(self.y_plane.len(), expected)?;
                check_plane_len(self.u_plane.len(), 0)?;
                check_plane_len(self.v_plane.len(), 0)?;
            }
        }
        Ok(())
    }

    /// Convert this validated planar frame into a packed RGBA8 buffer (`A = 255` for YUV).
    pub fn to_rgba8(&self) -> Result<Vec<u8>, MediaError> {
        self.validate_planes()?;
        let w = self.width as usize;
        let h = self.height as usize;
        let out_len = checked_mul_dims(w, h, self.width, self.height)?
            .checked_mul(4)
            .ok_or(MediaError::InvalidDimensions {
                width: self.width,
                height: self.height,
            })?;
        if out_len > MAX_RGBA_OUTPUT_BYTES {
            return Err(MediaError::ResourceLimit(format!(
                "RGBA output size {out_len} exceeds limit {MAX_RGBA_OUTPUT_BYTES}"
            )));
        }

        match self.format {
            VideoPixelFormat::Rgba8 => Ok(self.y_plane.clone()),
            VideoPixelFormat::Yuv420p => Ok(self.convert_yuv420p_to_rgba8(w, h, out_len)),
            VideoPixelFormat::Nv12 => Ok(self.convert_nv12_to_rgba8(w, h, out_len)),
        }
    }

    fn convert_yuv420p_to_rgba8(&self, w: usize, h: usize, out_len: usize) -> Vec<u8> {
        let mut rgba = Vec::with_capacity(out_len);
        let chroma_w = w / 2;
        for row in 0..h {
            let y_row = row * w;
            let uv_row = (row / 2) * chroma_w;
            for col in 0..w {
                let y = self.y_plane[y_row + col];
                let uv_idx = uv_row + (col / 2);
                let u = self.u_plane[uv_idx];
                let v = self.v_plane[uv_idx];
                let [r, g, b] = ycbcr_to_rgb8(y, u, v, self.color_matrix);
                rgba.extend_from_slice(&[r, g, b, 255]);
            }
        }
        rgba
    }

    fn convert_nv12_to_rgba8(&self, w: usize, h: usize, out_len: usize) -> Vec<u8> {
        let mut rgba = Vec::with_capacity(out_len);
        for row in 0..h {
            let y_row = row * w;
            let uv_row = (row / 2) * w;
            for col in 0..w {
                let y = self.y_plane[y_row + col];
                let uv_idx = uv_row + (col / 2) * 2;
                let u = self.u_plane[uv_idx];
                let v = self.u_plane[uv_idx + 1];
                let [r, g, b] = ycbcr_to_rgb8(y, u, v, self.color_matrix);
                rgba.extend_from_slice(&[r, g, b, 255]);
            }
        }
        rgba
    }
}

fn ycbcr_to_rgb8(y: u8, u: u8, v: u8, matrix: ColorMatrix) -> [u8; 3] {
    let c = (i32::from(y) - 16).max(0);
    let d = i32::from(u) - 128;
    let e = i32::from(v) - 128;
    let (r, g, b) = match matrix {
        ColorMatrix::Bt601 => (
            (298 * c + 409 * e + 128) >> 8,
            (298 * c - 100 * d - 208 * e + 128) >> 8,
            (298 * c + 516 * d + 128) >> 8,
        ),
        ColorMatrix::Bt709 => (
            (298 * c + 459 * e + 128) >> 8,
            (298 * c - 55 * d - 136 * e + 128) >> 8,
            (298 * c + 541 * d + 128) >> 8,
        ),
    };
    [
        r.clamp(0, 255) as u8,
        g.clamp(0, 255) as u8,
        b.clamp(0, 255) as u8,
    ]
}

fn check_even_dims(width: u32, height: u32) -> Result<(), MediaError> {
    if !width.is_multiple_of(2) || !height.is_multiple_of(2) {
        return Err(MediaError::InvalidDimensions { width, height });
    }
    Ok(())
}

fn checked_mul_dims(a: usize, b: usize, width: u32, height: u32) -> Result<usize, MediaError> {
    a.checked_mul(b)
        .ok_or(MediaError::InvalidDimensions { width, height })
}

fn check_plane_len(actual: usize, expected: usize) -> Result<(), MediaError> {
    if actual != expected {
        return Err(MediaError::InvalidBufferSize { expected, actual });
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_yuv420p_nv12_and_rgba8_frames() -> Result<(), MediaError> {
        let yuv = VideoPlaneFrame {
            width: 4,
            height: 2,
            pts_us: 0,
            format: VideoPixelFormat::Yuv420p,
            color_matrix: ColorMatrix::Bt601,
            y_plane: vec![0; 8],
            u_plane: vec![128; 2],
            v_plane: vec![128; 2],
        };
        yuv.validate_planes()?;

        let nv12 = VideoPlaneFrame {
            width: 4,
            height: 2,
            pts_us: 16_666,
            format: VideoPixelFormat::Nv12,
            color_matrix: ColorMatrix::Bt709,
            y_plane: vec![0; 8],
            u_plane: vec![128; 4],
            v_plane: Vec::new(),
        };
        nv12.validate_planes()?;

        let rgba = VideoPlaneFrame {
            width: 3,
            height: 1,
            pts_us: 33_333,
            format: VideoPixelFormat::Rgba8,
            color_matrix: ColorMatrix::Bt709,
            y_plane: vec![255; 12],
            u_plane: Vec::new(),
            v_plane: Vec::new(),
        };
        rgba.validate_planes()?;
        Ok(())
    }

    #[test]
    fn rejects_zero_odd_overflow_and_mismatched_planes() {
        let zero = VideoPlaneFrame {
            width: 0,
            height: 2,
            pts_us: 0,
            format: VideoPixelFormat::Rgba8,
            color_matrix: ColorMatrix::Bt709,
            y_plane: Vec::new(),
            u_plane: Vec::new(),
            v_plane: Vec::new(),
        };
        assert_eq!(
            zero.validate_planes(),
            Err(MediaError::InvalidDimensions {
                width: 0,
                height: 2,
            })
        );

        let odd_yuv = VideoPlaneFrame {
            width: 3,
            height: 2,
            pts_us: 0,
            format: VideoPixelFormat::Yuv420p,
            color_matrix: ColorMatrix::Bt601,
            y_plane: vec![0; 6],
            u_plane: vec![0; 1],
            v_plane: vec![0; 1],
        };
        assert_eq!(
            odd_yuv.validate_planes(),
            Err(MediaError::InvalidDimensions {
                width: 3,
                height: 2,
            })
        );

        let bad_nv12_v = VideoPlaneFrame {
            width: 2,
            height: 2,
            pts_us: 0,
            format: VideoPixelFormat::Nv12,
            color_matrix: ColorMatrix::Bt709,
            y_plane: vec![0; 4],
            u_plane: vec![0; 2],
            v_plane: vec![0; 1],
        };
        assert_eq!(
            bad_nv12_v.validate_planes(),
            Err(MediaError::InvalidBufferSize {
                expected: 0,
                actual: 1,
            })
        );

        let overflow = VideoPlaneFrame {
            width: u32::MAX,
            height: u32::MAX,
            pts_us: 0,
            format: VideoPixelFormat::Rgba8,
            color_matrix: ColorMatrix::Bt709,
            y_plane: Vec::new(),
            u_plane: Vec::new(),
            v_plane: Vec::new(),
        };
        assert_eq!(
            overflow.validate_planes(),
            Err(MediaError::InvalidDimensions {
                width: u32::MAX,
                height: u32::MAX,
            })
        );
    }

    fn assert_pixel_near(actual: &[u8], expected: [u8; 4], tol: u8) {
        for (a, e) in actual.iter().zip(expected.iter()) {
            assert!(
                a.abs_diff(*e) <= tol,
                "pixel mismatch: actual={actual:?} expected={expected:?} tol={tol}"
            );
        }
    }

    #[test]
    fn to_rgba8_copies_rgba8_directly() -> Result<(), MediaError> {
        let pixels = vec![10, 20, 30, 128, 200, 150, 100, 255];
        let frame = VideoPlaneFrame {
            width: 2,
            height: 1,
            pts_us: 0,
            format: VideoPixelFormat::Rgba8,
            color_matrix: ColorMatrix::Bt709,
            y_plane: pixels.clone(),
            u_plane: Vec::new(),
            v_plane: Vec::new(),
        };
        assert_eq!(frame.to_rgba8()?, pixels);
        Ok(())
    }

    #[test]
    fn to_rgba8_converts_yuv420p_bt601_and_bt709() -> Result<(), MediaError> {
        // (label, y, u, v, expected_rgba)
        let bt601_cases = [
            (235, 128, 128, [255, 255, 255, 255]), // white
            (16, 128, 128, [0, 0, 0, 255]),        // black
            (81, 90, 240, [255, 0, 0, 255]),       // red
            (145, 54, 34, [0, 255, 0, 255]),       // green
            (41, 240, 110, [0, 0, 255, 255]),      // blue
        ];
        for (y, u, v, expected) in bt601_cases {
            let frame = VideoPlaneFrame {
                width: 2,
                height: 2,
                pts_us: 0,
                format: VideoPixelFormat::Yuv420p,
                color_matrix: ColorMatrix::Bt601,
                y_plane: vec![y; 4],
                u_plane: vec![u],
                v_plane: vec![v],
            };
            let rgba = frame.to_rgba8()?;
            assert_eq!(rgba.len(), 16);
            for px in rgba.as_chunks::<4>().0 {
                assert_pixel_near(px, expected, 2);
            }
        }

        let bt709_cases = [
            (235, 128, 128, [255, 255, 255, 255]), // white
            (16, 128, 128, [0, 0, 0, 255]),        // black
            (63, 102, 240, [255, 0, 0, 255]),      // red
            (173, 42, 26, [0, 255, 0, 255]),       // green
            (32, 240, 118, [0, 0, 255, 255]),      // blue
        ];
        for (y, u, v, expected) in bt709_cases {
            let frame = VideoPlaneFrame {
                width: 2,
                height: 2,
                pts_us: 0,
                format: VideoPixelFormat::Yuv420p,
                color_matrix: ColorMatrix::Bt709,
                y_plane: vec![y; 4],
                u_plane: vec![u],
                v_plane: vec![v],
            };
            let rgba = frame.to_rgba8()?;
            assert_eq!(rgba.len(), 16);
            for px in rgba.as_chunks::<4>().0 {
                assert_pixel_near(px, expected, 2);
            }
        }
        Ok(())
    }

    #[test]
    fn to_rgba8_converts_nv12_for_primary_colors() -> Result<(), MediaError> {
        let cases = [
            (235, 128, 128, [255, 255, 255, 255]), // white
            (16, 128, 128, [0, 0, 0, 255]),        // black
            (81, 90, 240, [255, 0, 0, 255]),       // red
            (145, 54, 34, [0, 255, 0, 255]),       // green
            (41, 240, 110, [0, 0, 255, 255]),      // blue
        ];
        for (y, u, v, expected) in cases {
            let frame = VideoPlaneFrame {
                width: 2,
                height: 2,
                pts_us: 0,
                format: VideoPixelFormat::Nv12,
                color_matrix: ColorMatrix::Bt601,
                y_plane: vec![y; 4],
                u_plane: vec![u, v],
                v_plane: Vec::new(),
            };
            let rgba = frame.to_rgba8()?;
            assert_eq!(rgba.len(), 16);
            for px in rgba.as_chunks::<4>().0 {
                assert_pixel_near(px, expected, 2);
            }
        }
        Ok(())
    }
}
