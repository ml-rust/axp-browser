//! Bounded ISO-BMFF (MP4) box inspector.

use crate::error::MediaError;

/// Maximum container nesting depth permitted during inspection.
pub const MAX_MP4_DEPTH: usize = 8;
/// Maximum number of boxes scanned during a single inspection.
pub const MAX_MP4_BOXES: usize = 4_096;

/// Summary metadata extracted from an MP4 `trak` box.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Mp4TrackInfo {
    /// Track identifier from `tkhd`.
    pub track_id: u32,
    /// Media timescale from `mdhd` (ticks per second).
    pub timescale: u32,
    /// Media duration from `mdhd` in `timescale` units.
    pub duration: u64,
    /// First sample description FourCC from `stsd` (for example `avc1`, `av01`, `mp4a`, `Opus`).
    pub codec_fourcc: Option<[u8; 4]>,
}

/// Top-level inspection summary for an ISO-BMFF stream.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Mp4Inspection {
    /// Major brand FourCC from `ftyp`, if present.
    pub major_brand: Option<[u8; 4]>,
    /// Presentation timescale from `mvhd` (ticks per second).
    pub duration_timescale: u32,
    /// Presentation duration from `mvhd` in `duration_timescale` units.
    pub duration: u64,
    /// Whether a `moov` box was seen.
    pub has_moov: bool,
    /// Whether an `mdat` box was seen.
    pub has_mdat: bool,
    /// Parsed track metadata entries.
    pub tracks: Vec<Mp4TrackInfo>,
    /// Total number of boxes inspected.
    pub box_count: usize,
}

/// Bounded ISO-BMFF box scanner for capability and codec inspection.
#[derive(Debug, Default)]
pub struct Mp4BoxInspector;

impl Mp4BoxInspector {
    /// Scan `data` up to `MAX_MP4_DEPTH` nesting levels and `MAX_MP4_BOXES` boxes.
    pub fn inspect(data: &[u8]) -> Result<Mp4Inspection, MediaError> {
        let mut out = Mp4Inspection::default();
        scan_container(data, 0, &mut out, None)?;
        Ok(out)
    }
}

fn scan_container(
    data: &[u8],
    depth: usize,
    out: &mut Mp4Inspection,
    mut current_track: Option<&mut Mp4TrackInfo>,
) -> Result<(), MediaError> {
    if depth > MAX_MP4_DEPTH {
        return Err(MediaError::ResourceLimit(format!(
            "MP4 nesting depth exceeds limit {MAX_MP4_DEPTH}"
        )));
    }

    let mut offset = 0_usize;
    while offset < data.len() {
        out.box_count = out
            .box_count
            .checked_add(1)
            .ok_or_else(|| MediaError::ResourceLimit("MP4 box counter overflow".to_owned()))?;
        if out.box_count > MAX_MP4_BOXES {
            return Err(MediaError::ResourceLimit(format!(
                "MP4 box count exceeds limit {MAX_MP4_BOXES}"
            )));
        }

        let (box_type, payload, next_offset) = read_box(data, offset)?;
        handle_box(box_type, payload, depth, out, current_track.as_deref_mut())?;
        offset = next_offset;
    }
    Ok(())
}

fn read_box(data: &[u8], offset: usize) -> Result<([u8; 4], &[u8], usize), MediaError> {
    let hdr_end = offset
        .checked_add(8)
        .ok_or_else(|| MediaError::InvalidFormat("MP4 box header overflow".to_owned()))?;
    if hdr_end > data.len() {
        return Err(MediaError::InvalidFormat(
            "truncated MP4 box header".to_owned(),
        ));
    }

    let size32 = u32::from_be_bytes([
        data[offset],
        data[offset + 1],
        data[offset + 2],
        data[offset + 3],
    ]);
    let box_type = [
        data[offset + 4],
        data[offset + 5],
        data[offset + 6],
        data[offset + 7],
    ];

    let (header_len, box_len) = match size32 {
        0 => (8_usize, data.len() - offset),
        1 => {
            let ext_end = offset.checked_add(16).ok_or_else(|| {
                MediaError::InvalidFormat("MP4 extended header overflow".to_owned())
            })?;
            if ext_end > data.len() {
                return Err(MediaError::InvalidFormat(
                    "truncated MP4 extended box size".to_owned(),
                ));
            }
            let size64 = u64::from_be_bytes([
                data[offset + 8],
                data[offset + 9],
                data[offset + 10],
                data[offset + 11],
                data[offset + 12],
                data[offset + 13],
                data[offset + 14],
                data[offset + 15],
            ]);
            if size64 < 16 {
                return Err(MediaError::InvalidFormat(
                    "MP4 extended box size smaller than 16 bytes".to_owned(),
                ));
            }
            let len = usize::try_from(size64)
                .map_err(|_| MediaError::ResourceLimit("MP4 box size exceeds usize".to_owned()))?;
            (16_usize, len)
        }
        2..=7 => {
            return Err(MediaError::InvalidFormat(format!(
                "invalid MP4 box size {size32}"
            )));
        }
        n => (8_usize, n as usize),
    };

    let payload_start = offset
        .checked_add(header_len)
        .ok_or_else(|| MediaError::InvalidFormat("MP4 payload start overflow".to_owned()))?;
    let box_end = offset
        .checked_add(box_len)
        .ok_or_else(|| MediaError::InvalidFormat("MP4 box end overflow".to_owned()))?;
    if box_end > data.len() || payload_start > box_end {
        return Err(MediaError::InvalidFormat(
            "MP4 box extends past container boundary".to_owned(),
        ));
    }

    Ok((box_type, &data[payload_start..box_end], box_end))
}

fn handle_box(
    box_type: [u8; 4],
    payload: &[u8],
    depth: usize,
    out: &mut Mp4Inspection,
    current_track: Option<&mut Mp4TrackInfo>,
) -> Result<(), MediaError> {
    match &box_type {
        b"ftyp" => {
            if payload.len() >= 4 {
                out.major_brand = Some([payload[0], payload[1], payload[2], payload[3]]);
            }
        }
        b"moov" => {
            out.has_moov = true;
            scan_container(payload, depth + 1, out, None)?;
        }
        b"mdat" => out.has_mdat = true,
        b"mvhd" => parse_mvhd(payload, out)?,
        b"trak" => {
            let mut track = Mp4TrackInfo::default();
            scan_container(payload, depth + 1, out, Some(&mut track))?;
            out.tracks.push(track);
        }
        b"mdia" | b"minf" | b"stbl" => {
            scan_container(payload, depth + 1, out, current_track)?;
        }
        b"tkhd" => {
            if let Some(track) = current_track {
                parse_tkhd(payload, track)?;
            }
        }
        b"mdhd" => {
            if let Some(track) = current_track {
                parse_mdhd(payload, track)?;
            }
        }
        b"stsd" => {
            if let Some(track) = current_track {
                parse_stsd(payload, track)?;
            }
        }
        _ => {}
    }
    Ok(())
}

fn parse_mvhd(payload: &[u8], out: &mut Mp4Inspection) -> Result<(), MediaError> {
    let Some(&version) = payload.first() else {
        return Err(MediaError::InvalidFormat("empty MP4 mvhd box".to_owned()));
    };
    if version == 0 {
        let (ts, dur) = read_v0_timescale_duration(payload, 12, "mvhd")?;
        out.duration_timescale = ts;
        out.duration = dur;
    } else if version == 1 {
        let (ts, dur) = read_v1_timescale_duration(payload, 20, "mvhd")?;
        out.duration_timescale = ts;
        out.duration = dur;
    }
    Ok(())
}

fn parse_mdhd(payload: &[u8], track: &mut Mp4TrackInfo) -> Result<(), MediaError> {
    let Some(&version) = payload.first() else {
        return Err(MediaError::InvalidFormat("empty MP4 mdhd box".to_owned()));
    };
    if version == 0 {
        let (ts, dur) = read_v0_timescale_duration(payload, 12, "mdhd")?;
        track.timescale = ts;
        track.duration = dur;
    } else if version == 1 {
        let (ts, dur) = read_v1_timescale_duration(payload, 20, "mdhd")?;
        track.timescale = ts;
        track.duration = dur;
    }
    Ok(())
}

fn parse_tkhd(payload: &[u8], track: &mut Mp4TrackInfo) -> Result<(), MediaError> {
    let Some(&version) = payload.first() else {
        return Err(MediaError::InvalidFormat("empty MP4 tkhd box".to_owned()));
    };
    let offset = match version {
        0 => 12_usize,
        1 => 20_usize,
        _ => return Ok(()),
    };
    track.track_id = read_u32_be(payload, offset, "tkhd track_id")?;
    Ok(())
}

fn parse_stsd(payload: &[u8], track: &mut Mp4TrackInfo) -> Result<(), MediaError> {
    if payload.len() < 8 {
        return Err(MediaError::InvalidFormat(
            "truncated MP4 stsd box".to_owned(),
        ));
    }
    let entry_count = read_u32_be(payload, 4, "stsd entry_count")?;
    if entry_count == 0 {
        return Ok(());
    }
    if payload.len() < 16 {
        return Err(MediaError::InvalidFormat(
            "truncated MP4 stsd sample entry".to_owned(),
        ));
    }
    track.codec_fourcc = Some([payload[12], payload[13], payload[14], payload[15]]);
    Ok(())
}

fn read_v0_timescale_duration(
    payload: &[u8],
    offset: usize,
    label: &str,
) -> Result<(u32, u64), MediaError> {
    let ts = read_u32_be(payload, offset, label)?;
    let dur = u64::from(read_u32_be(payload, offset + 4, label)?);
    Ok((ts, dur))
}

fn read_v1_timescale_duration(
    payload: &[u8],
    offset: usize,
    label: &str,
) -> Result<(u32, u64), MediaError> {
    let ts = read_u32_be(payload, offset, label)?;
    let end = offset
        .checked_add(12)
        .ok_or_else(|| MediaError::InvalidFormat(format!("MP4 {label} offset overflow")))?;
    if end > payload.len() {
        return Err(MediaError::InvalidFormat(format!("truncated MP4 {label}")));
    }
    let dur = u64::from_be_bytes([
        payload[offset + 4],
        payload[offset + 5],
        payload[offset + 6],
        payload[offset + 7],
        payload[offset + 8],
        payload[offset + 9],
        payload[offset + 10],
        payload[offset + 11],
    ]);
    Ok((ts, dur))
}

fn read_u32_be(bytes: &[u8], offset: usize, label: &str) -> Result<u32, MediaError> {
    let end = offset
        .checked_add(4)
        .ok_or_else(|| MediaError::InvalidFormat(format!("MP4 {label} offset overflow")))?;
    if end > bytes.len() {
        return Err(MediaError::InvalidFormat(format!("truncated MP4 {label}")));
    }
    Ok(u32::from_be_bytes([
        bytes[offset],
        bytes[offset + 1],
        bytes[offset + 2],
        bytes[offset + 3],
    ]))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_box(fourcc: &[u8; 4], payload: &[u8]) -> Vec<u8> {
        let len = (8 + payload.len()) as u32;
        let mut out = Vec::with_capacity(len as usize);
        out.extend_from_slice(&len.to_be_bytes());
        out.extend_from_slice(fourcc);
        out.extend_from_slice(payload);
        out
    }

    fn make_stsd(codec: &[u8; 4]) -> Vec<u8> {
        let mut payload = vec![0_u8; 8];
        payload[4..8].copy_from_slice(&1_u32.to_be_bytes());
        payload.extend_from_slice(&16_u32.to_be_bytes());
        payload.extend_from_slice(codec);
        payload.extend_from_slice(&[0_u8; 8]);
        make_box(b"stsd", &payload)
    }

    fn make_track(track_id: u32, timescale: u32, duration: u32, codec: &[u8; 4]) -> Vec<u8> {
        let mut tkhd = vec![0_u8; 20];
        tkhd[12..16].copy_from_slice(&track_id.to_be_bytes());

        let mut mdhd = vec![0_u8; 20];
        mdhd[12..16].copy_from_slice(&timescale.to_be_bytes());
        mdhd[16..20].copy_from_slice(&duration.to_be_bytes());

        let stbl = make_box(b"stbl", &make_stsd(codec));
        let minf = make_box(b"minf", &stbl);
        let mut mdia_payload = make_box(b"mdhd", &mdhd);
        mdia_payload.extend_from_slice(&minf);
        let mdia = make_box(b"mdia", &mdia_payload);

        let mut trak_payload = make_box(b"tkhd", &tkhd);
        trak_payload.extend_from_slice(&mdia);
        make_box(b"trak", &trak_payload)
    }

    #[test]
    fn inspects_ftyp_moov_tracks_and_mdat() -> Result<(), MediaError> {
        let mut mvhd = vec![0_u8; 20];
        mvhd[12..16].copy_from_slice(&1_000_u32.to_be_bytes());
        mvhd[16..20].copy_from_slice(&5_000_u32.to_be_bytes());

        let mut moov_payload = make_box(b"mvhd", &mvhd);
        moov_payload.extend_from_slice(&make_track(1, 90_000, 450_000, b"avc1"));
        moov_payload.extend_from_slice(&make_track(2, 48_000, 240_000, b"mp4a"));

        let mut file = make_box(b"ftyp", b"isom\0\0\0\0isom");
        file.extend_from_slice(&make_box(b"moov", &moov_payload));
        file.extend_from_slice(&make_box(b"mdat", &[1, 2, 3, 4]));

        let info = Mp4BoxInspector::inspect(&file)?;
        assert_eq!(info.major_brand, Some(*b"isom"));
        assert_eq!(info.duration_timescale, 1_000);
        assert_eq!(info.duration, 5_000);
        assert!(info.has_moov);
        assert!(info.has_mdat);
        assert_eq!(info.tracks.len(), 2);
        assert_eq!(info.tracks[0].track_id, 1);
        assert_eq!(info.tracks[0].codec_fourcc, Some(*b"avc1"));
        assert_eq!(info.tracks[1].track_id, 2);
        assert_eq!(info.tracks[1].codec_fourcc, Some(*b"mp4a"));
        Ok(())
    }

    #[test]
    fn enforces_depth_and_box_count_limits() {
        let mut nested = make_box(b"mdat", &[]);
        for _ in 0..=MAX_MP4_DEPTH {
            nested = make_box(b"moov", &nested);
        }
        assert!(matches!(
            Mp4BoxInspector::inspect(&nested),
            Err(MediaError::ResourceLimit(_))
        ));

        let mut many = Vec::new();
        for _ in 0..=MAX_MP4_BOXES {
            many.extend_from_slice(&make_box(b"free", &[]));
        }
        assert!(matches!(
            Mp4BoxInspector::inspect(&many),
            Err(MediaError::ResourceLimit(_))
        ));
    }

    #[test]
    fn rejects_invalid_and_truncated_boxes() {
        assert!(matches!(
            Mp4BoxInspector::inspect(&[0, 0, 0, 4, b'f', b'r', b'e', b'e']),
            Err(MediaError::InvalidFormat(_))
        ));
        assert!(matches!(
            Mp4BoxInspector::inspect(&[0, 0, 0, 12, b'f', b'r', b'e', b'e']),
            Err(MediaError::InvalidFormat(_))
        ));
    }
}
