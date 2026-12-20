//! Validated planar video frame types for non-blocking playback.

use crate::error::MediaError;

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
}
