//! Bounded container header probing for WAV and ISO BMFF MP4 media streams.

/// Maximum prefix inspected when probing container headers (`256 KiB`).
const MAX_PROBE_BYTES: usize = 256 * 1024;
const MAX_WAV_CHUNKS: usize = 64;
const MAX_MP4_BOXES: usize = 128;
const MAX_MP4_DEPTH: usize = 6;

/// Probed container metadata extracted from WAV or ISO BMFF MP4 headers.
#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct MediaMetadata {
    pub(crate) duration_secs: Option<f64>,
    pub(crate) sample_rate: Option<u32>,
    pub(crate) channels: Option<u16>,
    pub(crate) width: Option<u32>,
    pub(crate) height: Option<u32>,
}

impl MediaMetadata {
    /// Return `true` if at least one metadata field was extracted.
    #[must_use]
    pub(crate) fn has_any(&self) -> bool {
        self.duration_secs.is_some()
            || self.sample_rate.is_some()
            || self.channels.is_some()
            || self.width.is_some()
            || self.height.is_some()
    }
}

/// Probe up to [`MAX_PROBE_BYTES`] of `bytes` for WAV or ISO BMFF MP4 metadata.
#[must_use]
pub(crate) fn probe_media_metadata(bytes: &[u8]) -> Option<MediaMetadata> {
    let slice = bytes.get(..bytes.len().min(MAX_PROBE_BYTES))?;
    if let Some(meta) = probe_wav(slice) {
        return Some(meta);
    }
    probe_mp4(slice)
}

fn read_u16_le(bytes: &[u8], off: usize) -> Option<u16> {
    let b: [u8; 2] = bytes.get(off..off.checked_add(2)?)?.try_into().ok()?;
    Some(u16::from_le_bytes(b))
}

fn read_u32_le(bytes: &[u8], off: usize) -> Option<u32> {
    let b: [u8; 4] = bytes.get(off..off.checked_add(4)?)?.try_into().ok()?;
    Some(u32::from_le_bytes(b))
}

fn read_u32_be(bytes: &[u8], off: usize) -> Option<u32> {
    let b: [u8; 4] = bytes.get(off..off.checked_add(4)?)?.try_into().ok()?;
    Some(u32::from_be_bytes(b))
}

fn read_u64_be(bytes: &[u8], off: usize) -> Option<u64> {
    let b: [u8; 8] = bytes.get(off..off.checked_add(8)?)?.try_into().ok()?;
    Some(u64::from_be_bytes(b))
}

fn probe_wav(bytes: &[u8]) -> Option<MediaMetadata> {
    if bytes.get(0..4)? != b"RIFF" || bytes.get(8..12)? != b"WAVE" {
        return None;
    }
    let mut meta = MediaMetadata::default();
    let mut byte_rate: Option<u32> = None;
    let mut data_size: Option<u32> = None;
    let mut off = 12usize;
    for _ in 0..MAX_WAV_CHUNKS {
        let Some(chunk_id) = bytes.get(off..off.checked_add(4)?) else {
            break;
        };
        let Some(chunk_size) = read_u32_le(bytes, off + 4) else {
            break;
        };
        let payload_off = match off.checked_add(8) {
            Some(p) => p,
            None => break,
        };
        if chunk_id == b"fmt " && chunk_size >= 16 {
            meta.channels = read_u16_le(bytes, payload_off + 2);
            meta.sample_rate = read_u32_le(bytes, payload_off + 4);
            byte_rate = read_u32_le(bytes, payload_off + 8);
        } else if chunk_id == b"data" {
            data_size = Some(chunk_size);
        }
        let padded = (chunk_size as usize).saturating_add((chunk_size & 1) as usize);
        let Some(next_off) = payload_off.checked_add(padded) else {
            break;
        };
        if next_off <= off || next_off > bytes.len() {
            break;
        }
        off = next_off;
    }
    if let (Some(ds), Some(br)) = (data_size, byte_rate)
        && br > 0
    {
        meta.duration_secs = Some(f64::from(ds) / f64::from(br));
    }
    meta.has_any().then_some(meta)
}

fn probe_mp4(bytes: &[u8]) -> Option<MediaMetadata> {
    let first_type = bytes.get(4..8)?;
    if first_type != b"ftyp" && first_type != b"moov" {
        return None;
    }
    let mut meta = MediaMetadata::default();
    let mut budget = MAX_MP4_BOXES;
    walk_mp4_boxes(bytes, 0, &mut budget, &mut meta);
    meta.has_any().then_some(meta)
}

fn walk_mp4_boxes(slice: &[u8], depth: usize, budget: &mut usize, meta: &mut MediaMetadata) {
    if depth >= MAX_MP4_DEPTH {
        return;
    }
    let mut off = 0usize;
    while off < slice.len() && *budget > 0 {
        *budget -= 1;
        let Some(size32) = read_u32_be(slice, off) else {
            break;
        };
        let Some(box_type) = slice.get(off + 4..off + 8) else {
            break;
        };
        let (header_len, box_len) = if size32 == 1 {
            let Some(size64) = read_u64_be(slice, off + 8) else {
                break;
            };
            let Ok(len) = usize::try_from(size64) else {
                break;
            };
            (16usize, len)
        } else if size32 == 0 {
            (8usize, slice.len().saturating_sub(off))
        } else {
            (8usize, size32 as usize)
        };
        if box_len < header_len {
            break;
        }
        let Some(end) = off.checked_add(box_len) else {
            break;
        };
        let clamped_end = end.min(slice.len());
        let Some(payload) = slice.get(off + header_len..clamped_end) else {
            break;
        };
        match box_type {
            b"moov" | b"trak" => walk_mp4_boxes(payload, depth + 1, budget, meta),
            b"mvhd" => parse_mvhd(payload, meta),
            b"tkhd" => parse_tkhd(payload, meta),
            _ => {}
        }
        if end <= off || end > slice.len() {
            break;
        }
        off = end;
    }
}

fn parse_mvhd(payload: &[u8], meta: &mut MediaMetadata) {
    let Some(&version) = payload.first() else {
        return;
    };
    let (timescale, duration) = if version == 0 {
        match (read_u32_be(payload, 12), read_u32_be(payload, 16)) {
            (Some(ts), Some(dur)) => (ts, u64::from(dur)),
            _ => return,
        }
    } else if version == 1 {
        match (read_u32_be(payload, 20), read_u64_be(payload, 24)) {
            (Some(ts), Some(dur)) => (ts, dur),
            _ => return,
        }
    } else {
        return;
    };
    if timescale > 0 && duration > 0 {
        let secs = duration as f64 / f64::from(timescale);
        if secs.is_finite() && secs > 0.0 {
            meta.duration_secs = Some(secs);
        }
    }
}

fn parse_tkhd(payload: &[u8], meta: &mut MediaMetadata) {
    let Some(&version) = payload.first() else {
        return;
    };
    let (w_off, h_off) = if version == 0 {
        (76usize, 80usize)
    } else if version == 1 {
        (88usize, 92usize)
    } else {
        return;
    };
    let (Some(w_fixed), Some(h_fixed)) = (read_u32_be(payload, w_off), read_u32_be(payload, h_off))
    else {
        return;
    };
    let width = w_fixed >> 16;
    let height = h_fixed >> 16;
    if width > 0 && height > 0 {
        meta.width = Some(width);
        meta.height = Some(height);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn build_wav_header(channels: u16, sample_rate: u32, data_bytes: u32) -> Vec<u8> {
        let block_align = channels * 2;
        let byte_rate = sample_rate * u32::from(block_align);
        let mut out = Vec::with_capacity(44);
        out.extend_from_slice(b"RIFF");
        out.extend_from_slice(&(36 + data_bytes).to_le_bytes());
        out.extend_from_slice(b"WAVE");
        out.extend_from_slice(b"fmt ");
        out.extend_from_slice(&16u32.to_le_bytes());
        out.extend_from_slice(&1u16.to_le_bytes()); // PCM
        out.extend_from_slice(&channels.to_le_bytes());
        out.extend_from_slice(&sample_rate.to_le_bytes());
        out.extend_from_slice(&byte_rate.to_le_bytes());
        out.extend_from_slice(&block_align.to_le_bytes());
        out.extend_from_slice(&16u16.to_le_bytes());
        out.extend_from_slice(b"data");
        out.extend_from_slice(&data_bytes.to_le_bytes());
        out
    }

    fn build_mp4_header(timescale: u32, duration: u32, width: u32, height: u32) -> Vec<u8> {
        let mut mvhd = vec![0u8; 108];
        mvhd[0..4].copy_from_slice(&(108u32).to_be_bytes());
        mvhd[4..8].copy_from_slice(b"mvhd");
        mvhd[8] = 0; // version 0
        mvhd[20..24].copy_from_slice(&timescale.to_be_bytes());
        mvhd[24..28].copy_from_slice(&duration.to_be_bytes());

        let mut tkhd = vec![0u8; 92];
        tkhd[0..4].copy_from_slice(&(92u32).to_be_bytes());
        tkhd[4..8].copy_from_slice(b"tkhd");
        tkhd[8] = 0; // version 0
        tkhd[84..88].copy_from_slice(&(width << 16).to_be_bytes());
        tkhd[88..92].copy_from_slice(&(height << 16).to_be_bytes());

        let trak_len = 8 + tkhd.len();
        let mut trak = Vec::with_capacity(trak_len);
        trak.extend_from_slice(&(trak_len as u32).to_be_bytes());
        trak.extend_from_slice(b"trak");
        trak.extend_from_slice(&tkhd);

        let moov_len = 8 + mvhd.len() + trak.len();
        let mut out = Vec::with_capacity(20 + moov_len);
        out.extend_from_slice(&(20u32).to_be_bytes());
        out.extend_from_slice(b"ftyp");
        out.extend_from_slice(b"isom");
        out.extend_from_slice(&0u32.to_be_bytes());
        out.extend_from_slice(b"isom");
        out.extend_from_slice(&(moov_len as u32).to_be_bytes());
        out.extend_from_slice(b"moov");
        out.extend_from_slice(&mvhd);
        out.extend_from_slice(&trak);
        out
    }

    #[test]
    fn probes_wav_header_metadata() {
        let wav = build_wav_header(2, 48_000, 48_000 * 4 * 2);
        let meta = probe_media_metadata(&wav).expect("wav metadata");
        assert_eq!(meta.channels, Some(2));
        assert_eq!(meta.sample_rate, Some(48_000));
        assert!((meta.duration_secs.unwrap() - 2.0).abs() < 1e-6);
    }

    #[test]
    fn probes_mp4_header_metadata() {
        let mp4 = build_mp4_header(1000, 5500, 1280, 720);
        let meta = probe_media_metadata(&mp4).expect("mp4 metadata");
        assert!((meta.duration_secs.unwrap() - 5.5).abs() < 1e-6);
        assert_eq!(meta.width, Some(1280));
        assert_eq!(meta.height, Some(720));
    }

    #[test]
    fn rejects_truncated_or_unknown_bytes_safely() {
        assert_eq!(probe_media_metadata(&[]), None);
        assert_eq!(probe_media_metadata(b"RIFF\x00\x00\x00\x00WAVE"), None);
        assert_eq!(probe_media_metadata(b"\x00\x00\x00\x08ftyp"), None);
        assert_eq!(probe_media_metadata(b"not a media container"), None);
    }
}
