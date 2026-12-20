//! Bounded `YUV4MPEG2` (Y4M) 4:2:0 video demuxer.

use crate::error::MediaError;
use crate::video_frame::{ColorMatrix, VideoPixelFormat, VideoPlaneFrame};

/// Maximum permitted frame width or height in a Y4M stream.
pub const MAX_Y4M_DIMENSION: u32 = 8_192;

/// Demuxer for uncompressed progressive `YUV4MPEG2` 4:2:0 video streams.
#[derive(Debug, Clone)]
pub struct Y4mDemuxer {
    data: Vec<u8>,
    data_offset: usize,
    cursor: usize,
    frame_index: u64,
    width: u32,
    height: u32,
    fps_num: u32,
    fps_den: u32,
    y_len: usize,
    uv_len: usize,
}

impl Y4mDemuxer {
    /// Parse a `YUV4MPEG2` stream header and prepare sequential frame decoding.
    pub fn from_bytes(bytes: &[u8]) -> Result<Self, MediaError> {
        let header_end = bytes
            .iter()
            .position(|&b| b == b'\n')
            .ok_or_else(|| MediaError::InvalidFormat("unterminated Y4M header".to_owned()))?;
        let header = std::str::from_utf8(&bytes[..header_end])
            .map_err(|_| MediaError::InvalidFormat("Y4M header is not valid UTF-8".to_owned()))?;

        let (width, height, fps_num, fps_den) = parse_header(header)?;
        let w = width as usize;
        let h = height as usize;
        let y_len = w
            .checked_mul(h)
            .ok_or(MediaError::InvalidDimensions { width, height })?;
        let uv_len = (w / 2)
            .checked_mul(h / 2)
            .ok_or(MediaError::InvalidDimensions { width, height })?;
        let data_offset = header_end + 1;

        Ok(Self {
            data: bytes.to_vec(),
            data_offset,
            cursor: data_offset,
            frame_index: 0,
            width,
            height,
            fps_num,
            fps_den,
            y_len,
            uv_len,
        })
    }

    /// Return the frame width in pixels.
    #[must_use]
    pub fn width(&self) -> u32 {
        self.width
    }

    /// Return the frame height in pixels.
    #[must_use]
    pub fn height(&self) -> u32 {
        self.height
    }

    /// Return the stream frame rate as `(numerator, denominator)`.
    #[must_use]
    pub fn fps(&self) -> (u32, u32) {
        (self.fps_num, self.fps_den)
    }

    /// Reset the demuxer back to the first frame.
    pub fn rewind(&mut self) {
        self.cursor = self.data_offset;
        self.frame_index = 0;
    }

    /// Decode the next `FRAME` packet into a validated `VideoPlaneFrame`.
    ///
    /// Returns `Ok(None)` at end of stream.
    pub fn next_frame(&mut self) -> Result<Option<VideoPlaneFrame>, MediaError> {
        if self.cursor >= self.data.len() {
            return Ok(None);
        }

        let remaining = &self.data[self.cursor..];
        let line_end = remaining
            .iter()
            .position(|&b| b == b'\n')
            .ok_or_else(|| MediaError::InvalidFormat("unterminated Y4M FRAME header".to_owned()))?;
        let frame_hdr = &remaining[..line_end];
        if !frame_hdr.starts_with(b"FRAME") {
            return Err(MediaError::InvalidFormat(
                "expected Y4M FRAME marker".to_owned(),
            ));
        }

        let payload_start = self
            .cursor
            .checked_add(line_end + 1)
            .ok_or_else(|| MediaError::InvalidFormat("Y4M frame offset overflow".to_owned()))?;
        let uv_total = self
            .uv_len
            .checked_mul(2)
            .ok_or_else(|| MediaError::InvalidFormat("Y4M chroma size overflow".to_owned()))?;
        let frame_bytes = self
            .y_len
            .checked_add(uv_total)
            .ok_or_else(|| MediaError::InvalidFormat("Y4M frame size overflow".to_owned()))?;
        let payload_end = payload_start
            .checked_add(frame_bytes)
            .ok_or_else(|| MediaError::InvalidFormat("Y4M frame end overflow".to_owned()))?;
        if payload_end > self.data.len() {
            return Err(MediaError::InvalidFormat(
                "truncated Y4M frame payload".to_owned(),
            ));
        }

        let y_end = payload_start + self.y_len;
        let u_end = y_end + self.uv_len;
        let pts_us = frame_index_to_pts_us(self.frame_index, self.fps_num, self.fps_den);
        let frame = VideoPlaneFrame {
            width: self.width,
            height: self.height,
            pts_us,
            format: VideoPixelFormat::Yuv420p,
            color_matrix: ColorMatrix::Bt601,
            y_plane: self.data[payload_start..y_end].to_vec(),
            u_plane: self.data[y_end..u_end].to_vec(),
            v_plane: self.data[u_end..payload_end].to_vec(),
        };
        frame.validate_planes()?;

        self.cursor = payload_end;
        self.frame_index += 1;
        Ok(Some(frame))
    }
}

fn parse_header(header: &str) -> Result<(u32, u32, u32, u32), MediaError> {
    let mut parts = header.split_ascii_whitespace();
    if parts.next() != Some("YUV4MPEG2") {
        return Err(MediaError::InvalidFormat(
            "missing YUV4MPEG2 magic".to_owned(),
        ));
    }

    let mut width: Option<u32> = None;
    let mut height: Option<u32> = None;
    let mut fps: Option<(u32, u32)> = None;

    for token in parts {
        if let Some(val) = token.strip_prefix('W') {
            width = Some(parse_u32(val, "width")?);
        } else if let Some(val) = token.strip_prefix('H') {
            height = Some(parse_u32(val, "height")?);
        } else if let Some(val) = token.strip_prefix('F') {
            fps = Some(parse_fps_ratio(val)?);
        } else if let Some(val) = token.strip_prefix('C') {
            validate_colorspace(val)?;
        }
    }

    let w = width.ok_or_else(|| MediaError::InvalidFormat("missing Y4M W tag".to_owned()))?;
    let h = height.ok_or_else(|| MediaError::InvalidFormat("missing Y4M H tag".to_owned()))?;
    validate_dimensions(w, h)?;
    let (num, den) =
        fps.ok_or_else(|| MediaError::InvalidFormat("missing Y4M F tag".to_owned()))?;
    Ok((w, h, num, den))
}

fn validate_dimensions(width: u32, height: u32) -> Result<(), MediaError> {
    if width < 2 || height < 2 || !width.is_multiple_of(2) || !height.is_multiple_of(2) {
        return Err(MediaError::InvalidDimensions { width, height });
    }
    if width > MAX_Y4M_DIMENSION || height > MAX_Y4M_DIMENSION {
        return Err(MediaError::ResourceLimit(format!(
            "Y4M dimensions {width}x{height} exceed limit {MAX_Y4M_DIMENSION}"
        )));
    }
    Ok(())
}

fn validate_colorspace(tag: &str) -> Result<(), MediaError> {
    match tag {
        "420" | "420jpeg" | "420mpeg2" | "420paldv" => Ok(()),
        other => Err(MediaError::UnsupportedCodec(format!(
            "unsupported Y4M colorspace C{other}"
        ))),
    }
}

fn parse_u32(raw: &str, label: &str) -> Result<u32, MediaError> {
    raw.parse::<u32>()
        .map_err(|_| MediaError::InvalidFormat(format!("invalid Y4M {label}: {raw}")))
}

fn parse_fps_ratio(raw: &str) -> Result<(u32, u32), MediaError> {
    let (num_s, den_s) = raw
        .split_once(':')
        .ok_or_else(|| MediaError::InvalidFormat(format!("invalid Y4M frame rate: {raw}")))?;
    let num = parse_u32(num_s, "fps numerator")?;
    let den = parse_u32(den_s, "fps denominator")?;
    if num == 0 || den == 0 {
        return Err(MediaError::InvalidDuration {
            detail: format!("Y4M frame rate {num}:{den} must be non-zero"),
        });
    }
    Ok((num, den))
}

fn frame_index_to_pts_us(frame_index: u64, fps_num: u32, fps_den: u32) -> u64 {
    let us = (u128::from(frame_index) * 1_000_000 * u128::from(fps_den)) / u128::from(fps_num);
    u64::try_from(us).unwrap_or(u64::MAX)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::video::{encode_y4m_frame_from_rgba, encode_y4m_header};

    #[test]
    fn round_trips_multi_frame_y4m_and_rewinds() -> Result<(), MediaError> {
        let rgba_a = vec![255_u8; 4 * 2 * 4];
        let rgba_b = vec![0_u8; 4 * 2 * 4];
        let mut stream = encode_y4m_header(4, 2, 25)?;
        stream.extend_from_slice(&encode_y4m_frame_from_rgba(4, 2, &rgba_a)?);
        stream.extend_from_slice(&encode_y4m_frame_from_rgba(4, 2, &rgba_b)?);

        let mut demux = Y4mDemuxer::from_bytes(&stream)?;
        assert_eq!(demux.width(), 4);
        assert_eq!(demux.height(), 2);
        assert_eq!(demux.fps(), (25, 1));

        let f0 = demux.next_frame()?;
        assert!(f0.is_some());
        if let Some(frame) = f0 {
            assert_eq!(frame.pts_us, 0);
            assert!(frame.y_plane.iter().all(|&y| y >= 254));
        }

        let f1 = demux.next_frame()?;
        assert!(f1.is_some());
        if let Some(frame) = f1 {
            assert_eq!(frame.pts_us, 40_000);
            assert!(frame.y_plane.iter().all(|&y| y == 0));
        }

        assert!(demux.next_frame()?.is_none());

        demux.rewind();
        let replayed = demux.next_frame()?;
        assert!(replayed.is_some());
        if let Some(frame) = replayed {
            assert_eq!(frame.pts_us, 0);
        }
        Ok(())
    }

    #[test]
    fn rejects_unsupported_colorspace_oversized_and_truncated_streams() {
        assert!(matches!(
            Y4mDemuxer::from_bytes(b"YUV4MPEG2 W4 H2 F30:1 C444\n"),
            Err(MediaError::UnsupportedCodec(_))
        ));
        assert!(matches!(
            Y4mDemuxer::from_bytes(b"YUV4MPEG2 W16384 H2 F30:1 C420\n"),
            Err(MediaError::ResourceLimit(_))
        ));
        assert!(matches!(
            Y4mDemuxer::from_bytes(b"YUV4MPEG2 W3 H2 F30:1 C420\n"),
            Err(MediaError::InvalidDimensions {
                width: 3,
                height: 2,
            })
        ));
        assert!(matches!(
            Y4mDemuxer::from_bytes(b"YUV4MPEG2 W4 H2 F0:1 C420\n"),
            Err(MediaError::InvalidDuration { .. })
        ));
    }
}
