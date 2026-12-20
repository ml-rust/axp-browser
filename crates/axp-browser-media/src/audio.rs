//! Isolated per-tab audio mixing and RIFF/WAVE PCM16 encoding.

use crate::error::MediaError;

/// Minimum supported PCM WAV sample rate in Hz.
pub const MIN_SAMPLE_RATE: u32 = 8_000;
/// Maximum supported PCM WAV sample rate in Hz.
pub const MAX_SAMPLE_RATE: u32 = 192_000;

/// Maximum per-tab gain multiplier applied during mixing.
pub const MAX_TRACK_GAIN: f32 = 2.0;

/// Audio track buffer isolated to a single browser tab.
#[derive(Debug, Clone, PartialEq)]
pub struct TabAudioTrack {
    /// Owning tab identifier.
    pub tab_id: u64,
    /// Linear gain multiplier (clamped to `0.0..=2.0`; non-finite treated as `0.0`).
    pub gain: f32,
    /// When `true`, this track contributes silence to the mix.
    pub muted: bool,
    /// Interleaved or mono normalized floating-point samples (`-1.0..=1.0`).
    pub samples_f32: Vec<f32>,
}

/// Mix multiple per-tab audio tracks into a single clamped `f32` buffer of `max_frames` samples.
///
/// Muted tracks are skipped. Non-finite gains are treated as `0.0` and finite gains are clamped
/// to `0.0..=2.0`. Non-finite input samples are ignored. Final output samples are clamped to
/// `-1.0..=1.0` to prevent clipping.
#[must_use]
pub fn mix_tab_audio_f32(tracks: &[TabAudioTrack], max_frames: usize) -> Vec<f32> {
    let mut mixed = vec![0.0_f32; max_frames];
    for track in tracks {
        if track.muted {
            continue;
        }
        let gain = if track.gain.is_finite() {
            track.gain.clamp(0.0, MAX_TRACK_GAIN)
        } else {
            0.0
        };
        if gain == 0.0 {
            continue;
        }
        for (dst, &sample) in mixed.iter_mut().zip(track.samples_f32.iter()) {
            if sample.is_finite() {
                let scaled = sample.clamp(-1.0, 1.0) * gain;
                *dst += scaled;
            }
        }
    }
    for sample in &mut mixed {
        *sample = if sample.is_finite() {
            sample.clamp(-1.0, 1.0)
        } else {
            0.0
        };
    }
    mixed
}

/// Encode normalized `f32` samples as a standard 16-bit signed PCM RIFF/WAVE file.
///
/// Requires `sample_rate` in `8_000..=192_000`, `channels` in `1..=2`, and
/// `samples_f32.len()` to be a multiple of `channels`.
pub fn encode_wav_pcm16(
    samples_f32: &[f32],
    sample_rate: u32,
    channels: u16,
) -> Result<Vec<u8>, MediaError> {
    if !(MIN_SAMPLE_RATE..=MAX_SAMPLE_RATE).contains(&sample_rate) {
        return Err(MediaError::InvalidSampleRate { sample_rate });
    }
    if !matches!(channels, 1 | 2) {
        return Err(MediaError::Encoding(format!(
            "unsupported channel count {channels} (expected 1 or 2)"
        )));
    }
    let ch_usize = usize::from(channels);
    if !samples_f32.len().is_multiple_of(ch_usize) {
        let aligned = samples_f32.len() + (ch_usize - (samples_f32.len() % ch_usize));
        return Err(MediaError::InvalidBufferSize {
            expected: aligned,
            actual: samples_f32.len(),
        });
    }

    let data_bytes_usize = samples_f32
        .len()
        .checked_mul(2)
        .ok_or_else(|| MediaError::Encoding("WAV PCM payload overflows usize".to_owned()))?;
    let data_len = u32::try_from(data_bytes_usize)
        .map_err(|_| MediaError::Encoding("WAV PCM payload exceeds u32 RIFF limit".to_owned()))?;
    let riff_size = 36_u32
        .checked_add(data_len)
        .ok_or_else(|| MediaError::Encoding("WAV RIFF chunk size overflows u32".to_owned()))?;
    let block_align = channels
        .checked_mul(2)
        .ok_or_else(|| MediaError::Encoding("WAV block_align overflow".to_owned()))?;
    let byte_rate = sample_rate
        .checked_mul(u32::from(block_align))
        .ok_or_else(|| MediaError::Encoding("WAV byte_rate overflow".to_owned()))?;

    let capacity = 44_usize
        .checked_add(data_bytes_usize)
        .ok_or_else(|| MediaError::Encoding("WAV output buffer overflows usize".to_owned()))?;
    let mut out = Vec::with_capacity(capacity);
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&riff_size.to_le_bytes());
    out.extend_from_slice(b"WAVE");
    out.extend_from_slice(b"fmt ");
    out.extend_from_slice(&16_u32.to_le_bytes());
    out.extend_from_slice(&1_u16.to_le_bytes()); // PCM format
    out.extend_from_slice(&channels.to_le_bytes());
    out.extend_from_slice(&sample_rate.to_le_bytes());
    out.extend_from_slice(&byte_rate.to_le_bytes());
    out.extend_from_slice(&block_align.to_le_bytes());
    out.extend_from_slice(&16_u16.to_le_bytes()); // Bits per sample
    out.extend_from_slice(b"data");
    out.extend_from_slice(&data_len.to_le_bytes());

    for &sample in samples_f32 {
        let clamped = if sample.is_finite() {
            sample.clamp(-1.0, 1.0)
        } else {
            0.0
        };
        let pcm = (clamped * 32_767.0).round() as i16;
        out.extend_from_slice(&pcm.to_le_bytes());
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mixes_tracks_respecting_mute_gain_and_clipping() {
        let tracks = [
            TabAudioTrack {
                tab_id: 1,
                gain: 1.0,
                muted: false,
                samples_f32: vec![0.6, -0.8, 0.25],
            },
            TabAudioTrack {
                tab_id: 2,
                gain: 3.0, // clamped to 2.0
                muted: false,
                samples_f32: vec![0.5, -0.5, 0.1],
            },
            TabAudioTrack {
                tab_id: 3,
                gain: 1.0,
                muted: true,
                samples_f32: vec![1.0, 1.0, 1.0],
            },
            TabAudioTrack {
                tab_id: 4,
                gain: f32::NAN,
                muted: false,
                samples_f32: vec![1.0, 1.0, 1.0],
            },
        ];

        let mixed = mix_tab_audio_f32(&tracks, 4);
        assert_eq!(mixed.len(), 4);
        assert_eq!(mixed[0], 1.0); // 0.6 + 1.0 clamped
        assert_eq!(mixed[1], -1.0); // -0.8 - 1.0 clamped
        assert!((mixed[2] - 0.45).abs() < 1e-6); // 0.25 + 0.20
        assert_eq!(mixed[3], 0.0);
    }

    #[test]
    fn mixes_extreme_finite_samples_without_overflow_nan() {
        let tracks = [
            TabAudioTrack {
                tab_id: 1,
                gain: 2.0,
                muted: false,
                samples_f32: vec![f32::MAX, f32::NEG_INFINITY, f32::NAN],
            },
            TabAudioTrack {
                tab_id: 2,
                gain: 2.0,
                muted: false,
                samples_f32: vec![-f32::MAX, 0.25, 0.5],
            },
        ];

        let mixed = mix_tab_audio_f32(&tracks, 3);
        assert_eq!(mixed[0], 0.0);
        assert!((mixed[1] - 0.5).abs() < 1e-6);
        assert!((mixed[2] - 1.0).abs() < 1e-6);
    }

    #[test]
    fn encodes_valid_riff_wave_pcm16() -> Result<(), MediaError> {
        let samples = [0.0_f32, 0.5, -0.5, 1.0];
        let wav = encode_wav_pcm16(&samples, 48_000, 1)?;
        assert_eq!(wav.len(), 44 + 8);
        assert_eq!(&wav[0..4], b"RIFF");
        assert_eq!(&wav[8..12], b"WAVE");
        assert_eq!(&wav[12..16], b"fmt ");
        assert_eq!(&wav[36..40], b"data");
        assert_eq!(u32::from_le_bytes([wav[4], wav[5], wav[6], wav[7]]), 44);
        assert_eq!(u32::from_le_bytes([wav[40], wav[41], wav[42], wav[43]]), 8);
        Ok(())
    }

    #[test]
    fn rejects_invalid_wav_params() {
        assert_eq!(
            encode_wav_pcm16(&[0.0], 4_000, 1),
            Err(MediaError::InvalidSampleRate { sample_rate: 4_000 })
        );
        assert!(matches!(
            encode_wav_pcm16(&[0.0], 48_000, 3),
            Err(MediaError::Encoding(_))
        ));
        assert!(matches!(
            encode_wav_pcm16(&[0.0, 0.1, 0.2], 48_000, 2),
            Err(MediaError::InvalidBufferSize { .. })
        ));
    }
}
