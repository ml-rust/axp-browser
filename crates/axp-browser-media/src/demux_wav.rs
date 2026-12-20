//! Bounded RIFF/WAVE PCM16 demuxer.

use crate::audio::{MAX_SAMPLE_RATE, MIN_SAMPLE_RATE};
use crate::error::MediaError;

/// Maximum audio frames returned by a single `WavDemuxer::next_chunk` call.
pub const MAX_WAV_CHUNK_FRAMES: usize = 192_000;

/// Decoded interleaved floating-point audio chunk with presentation timestamp.
#[derive(Debug, Clone, PartialEq)]
pub struct AudioChunk {
    /// Presentation timestamp of the first frame in microseconds.
    pub pts_us: u64,
    /// Sample rate in Hz.
    pub sample_rate: u32,
    /// Channel count (`1` for mono, `2` for stereo).
    pub channels: u16,
    /// Interleaved normalized floating-point samples (`-1.0..=1.0`).
    pub samples_f32: Vec<f32>,
}

/// Demuxer for uncompressed 16-bit signed PCM RIFF/WAVE streams.
#[derive(Debug, Clone)]
pub struct WavDemuxer {
    pcm_data: Vec<u8>,
    sample_rate: u32,
    channels: u16,
    block_align: usize,
    total_frames: u64,
    cursor_frame: u64,
}

impl WavDemuxer {
    /// Parse a RIFF/WAVE PCM16 buffer into a bounded demuxer.
    pub fn from_bytes(bytes: &[u8]) -> Result<Self, MediaError> {
        if bytes.len() < 12 || &bytes[0..4] != b"RIFF" || &bytes[8..12] != b"WAVE" {
            return Err(MediaError::InvalidFormat(
                "missing RIFF/WAVE header".to_owned(),
            ));
        }

        let mut offset = 12_usize;
        let mut fmt: Option<(u32, u16, u16)> = None;
        let mut data_slice: Option<&[u8]> = None;

        while offset < bytes.len() {
            let chunk_end_hdr = offset
                .checked_add(8)
                .ok_or_else(|| MediaError::InvalidFormat("WAV chunk header overflow".to_owned()))?;
            if chunk_end_hdr > bytes.len() {
                return Err(MediaError::InvalidFormat(
                    "truncated WAV chunk header".to_owned(),
                ));
            }
            let id = &bytes[offset..offset + 4];
            let chunk_size = u32::from_le_bytes([
                bytes[offset + 4],
                bytes[offset + 5],
                bytes[offset + 6],
                bytes[offset + 7],
            ]) as usize;
            let payload_end = chunk_end_hdr
                .checked_add(chunk_size)
                .ok_or_else(|| MediaError::InvalidFormat("WAV chunk size overflow".to_owned()))?;
            if payload_end > bytes.len() {
                return Err(MediaError::InvalidFormat(
                    "truncated WAV chunk payload".to_owned(),
                ));
            }
            let payload = &bytes[chunk_end_hdr..payload_end];

            match id {
                b"fmt " => fmt = Some(parse_fmt_chunk(payload)?),
                b"data" => data_slice = Some(payload),
                _ => {}
            }

            let pad = chunk_size % 2;
            offset = payload_end
                .checked_add(pad)
                .ok_or_else(|| MediaError::InvalidFormat("WAV chunk pad overflow".to_owned()))?;
        }

        let (sample_rate, channels, block_align) =
            fmt.ok_or_else(|| MediaError::InvalidFormat("missing WAV fmt chunk".to_owned()))?;
        let raw_data = data_slice
            .ok_or_else(|| MediaError::InvalidFormat("missing WAV data chunk".to_owned()))?;
        let align = usize::from(block_align);
        if !raw_data.len().is_multiple_of(align) {
            return Err(MediaError::InvalidFormat(
                "WAV data size is not aligned to frame boundary".to_owned(),
            ));
        }

        let total_frames = (raw_data.len() / align) as u64;
        Ok(Self {
            pcm_data: raw_data.to_vec(),
            sample_rate,
            channels,
            block_align: align,
            total_frames,
            cursor_frame: 0,
        })
    }

    /// Return the sample rate in Hz.
    #[must_use]
    pub fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    /// Return the channel count (`1` or `2`).
    #[must_use]
    pub fn channels(&self) -> u16 {
        self.channels
    }

    /// Return the total number of audio frames in the stream.
    #[must_use]
    pub fn total_frames(&self) -> u64 {
        self.total_frames
    }

    /// Return the total stream duration in microseconds.
    #[must_use]
    pub fn duration_us(&self) -> u64 {
        frames_to_pts_us(self.total_frames, self.sample_rate)
    }

    /// Seek the demuxer cursor to the frame corresponding to `target_us`.
    pub fn seek_us(&mut self, target_us: u64) {
        let frame = (u128::from(target_us) * u128::from(self.sample_rate)) / 1_000_000;
        let clamped = frame.min(u128::from(self.total_frames)) as u64;
        self.cursor_frame = clamped;
    }

    /// Decode up to `max_frames` interleaved PCM16 frames into an `AudioChunk`.
    ///
    /// Returns `Ok(None)` at end of stream.
    pub fn next_chunk(&mut self, max_frames: usize) -> Result<Option<AudioChunk>, MediaError> {
        if max_frames == 0 {
            return Err(MediaError::InvalidDuration {
                detail: "max_frames must be >= 1".to_owned(),
            });
        }
        if max_frames > MAX_WAV_CHUNK_FRAMES {
            return Err(MediaError::ResourceLimit(format!(
                "requested {max_frames} WAV frames exceeds limit {MAX_WAV_CHUNK_FRAMES}"
            )));
        }
        if self.cursor_frame >= self.total_frames {
            return Ok(None);
        }

        let remaining = (self.total_frames - self.cursor_frame) as usize;
        let take_frames = remaining.min(max_frames);
        let start_byte = (self.cursor_frame as usize)
            .checked_mul(self.block_align)
            .ok_or_else(|| MediaError::InvalidFormat("WAV read offset overflow".to_owned()))?;
        let byte_len = take_frames
            .checked_mul(self.block_align)
            .ok_or_else(|| MediaError::InvalidFormat("WAV read length overflow".to_owned()))?;
        let end_byte = start_byte
            .checked_add(byte_len)
            .ok_or_else(|| MediaError::InvalidFormat("WAV read end overflow".to_owned()))?;

        let pts_us = frames_to_pts_us(self.cursor_frame, self.sample_rate);
        let sample_count = byte_len / 2;
        let mut samples_f32 = Vec::with_capacity(sample_count);
        for pair in self.pcm_data[start_byte..end_byte].as_chunks::<2>().0 {
            let pcm = i16::from_le_bytes(*pair);
            samples_f32.push((f32::from(pcm) / 32_767.0).clamp(-1.0, 1.0));
        }

        self.cursor_frame += take_frames as u64;
        Ok(Some(AudioChunk {
            pts_us,
            sample_rate: self.sample_rate,
            channels: self.channels,
            samples_f32,
        }))
    }
}

fn parse_fmt_chunk(payload: &[u8]) -> Result<(u32, u16, u16), MediaError> {
    if payload.len() < 16 {
        return Err(MediaError::InvalidFormat(
            "WAV fmt chunk shorter than 16 bytes".to_owned(),
        ));
    }
    let audio_format = u16::from_le_bytes([payload[0], payload[1]]);
    if audio_format != 1 {
        return Err(MediaError::UnsupportedCodec(format!(
            "unsupported WAV audio format {audio_format} (expected PCM 1)"
        )));
    }
    let channels = u16::from_le_bytes([payload[2], payload[3]]);
    if !matches!(channels, 1 | 2) {
        return Err(MediaError::UnsupportedCodec(format!(
            "unsupported WAV channel count {channels} (expected 1 or 2)"
        )));
    }
    let sample_rate = u32::from_le_bytes([payload[4], payload[5], payload[6], payload[7]]);
    if !(MIN_SAMPLE_RATE..=MAX_SAMPLE_RATE).contains(&sample_rate) {
        return Err(MediaError::InvalidSampleRate { sample_rate });
    }
    let block_align = u16::from_le_bytes([payload[12], payload[13]]);
    let bits_per_sample = u16::from_le_bytes([payload[14], payload[15]]);
    if bits_per_sample != 16 {
        return Err(MediaError::UnsupportedCodec(format!(
            "unsupported WAV bits per sample {bits_per_sample} (expected 16)"
        )));
    }
    let expected_align = channels.saturating_mul(2);
    if block_align != expected_align {
        return Err(MediaError::InvalidFormat(format!(
            "WAV block_align {block_align} does not match expected {expected_align}"
        )));
    }
    Ok((sample_rate, channels, block_align))
}

fn frames_to_pts_us(frame_index: u64, sample_rate: u32) -> u64 {
    let us = (u128::from(frame_index) * 1_000_000) / u128::from(sample_rate);
    u64::try_from(us).unwrap_or(u64::MAX)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::audio::encode_wav_pcm16;

    #[test]
    fn round_trips_mono_and_stereo_wav_pcm16() -> Result<(), MediaError> {
        let input = vec![0.0_f32, 0.5, -0.5, 1.0, -1.0, 0.25];
        let wav = encode_wav_pcm16(&input, 48_000, 2)?;
        let mut demux = WavDemuxer::from_bytes(&wav)?;
        assert_eq!(demux.sample_rate(), 48_000);
        assert_eq!(demux.channels(), 2);
        assert_eq!(demux.total_frames(), 3);
        assert_eq!(demux.duration_us(), 62);

        let chunk1 = demux.next_chunk(2)?;
        assert!(chunk1.is_some());
        if let Some(c) = chunk1 {
            assert_eq!(c.pts_us, 0);
            assert_eq!(c.samples_f32.len(), 4);
            for (got, exp) in c.samples_f32.iter().zip(input[..4].iter()) {
                assert!((got - exp).abs() < 1e-3);
            }
        }

        let chunk2 = demux.next_chunk(2)?;
        assert!(chunk2.is_some());
        if let Some(c) = chunk2 {
            assert_eq!(c.pts_us, 41);
            assert_eq!(c.samples_f32.len(), 2);
        }

        assert!(demux.next_chunk(2)?.is_none());

        demux.seek_us(42);
        let after_seek = demux.next_chunk(10)?;
        assert!(after_seek.is_some());
        if let Some(c) = after_seek {
            assert_eq!(c.samples_f32.len(), 2);
        }
        Ok(())
    }

    #[test]
    fn rejects_malformed_or_unbounded_wav() -> Result<(), MediaError> {
        assert!(matches!(
            WavDemuxer::from_bytes(b"NOPE"),
            Err(MediaError::InvalidFormat(_))
        ));
        let wav = encode_wav_pcm16(&[0.0; 8], 8_000, 1)?;
        let mut demux = WavDemuxer::from_bytes(&wav)?;
        assert!(matches!(
            demux.next_chunk(0),
            Err(MediaError::InvalidDuration { .. })
        ));
        assert!(matches!(
            demux.next_chunk(MAX_WAV_CHUNK_FRAMES + 1),
            Err(MediaError::ResourceLimit(_))
        ));
        Ok(())
    }
}
