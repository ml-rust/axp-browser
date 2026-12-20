//! Streaming container demuxing and adaptive manifest parsing backed by `containr`.

use containr::dash::{Mpd, parse_mpd};
use containr::hls::{Playlist, parse_playlist};
use containr::{OwnedPacket, PushStatus, Track};

use crate::error::MediaError;

const MAX_MANIFEST_BYTES: usize = 2 * 1024 * 1024;
const MAX_DEMUX_BUFFER_BYTES: usize = 64 * 1024 * 1024;

/// Supported streaming container formats for incremental push demuxing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StreamingDemuxFormat {
    /// MP4 or fragmented MP4 (`containr::mp4::PushDemuxer`).
    FragmentedMp4,
    /// Matroska or WebM (`containr::mkv::PushDemuxer`).
    WebM,
}

enum InnerPushDemuxer {
    Mp4(containr::mp4::PushDemuxer),
    Mkv(containr::mkv::PushDemuxer),
}

/// Bounded sans-I/O streaming demuxer unifying `containr`'s fMP4 and WebM push demuxers.
pub struct StreamingDemuxer {
    inner: InnerPushDemuxer,
}

impl StreamingDemuxer {
    /// Create a streaming demuxer for `format` capped at `max_buffered_bytes`.
    pub fn new(
        format: StreamingDemuxFormat,
        max_buffered_bytes: usize,
    ) -> Result<Self, MediaError> {
        if max_buffered_bytes == 0 {
            return Err(MediaError::ResourceLimit(
                "max_buffered_bytes must be positive".to_owned(),
            ));
        }
        if max_buffered_bytes > MAX_DEMUX_BUFFER_BYTES {
            return Err(MediaError::ResourceLimit(format!(
                "max_buffered_bytes {max_buffered_bytes} exceeds maximum {MAX_DEMUX_BUFFER_BYTES}"
            )));
        }
        let inner = match format {
            StreamingDemuxFormat::FragmentedMp4 => {
                InnerPushDemuxer::Mp4(containr::mp4::PushDemuxer::new(max_buffered_bytes))
            }
            StreamingDemuxFormat::WebM => {
                InnerPushDemuxer::Mkv(containr::mkv::PushDemuxer::new(max_buffered_bytes))
            }
        };
        Ok(Self { inner })
    }

    /// Feed an arbitrary-sized byte slice into the streaming demuxer.
    pub fn push_bytes(&mut self, chunk: &[u8]) -> Result<PushStatus, MediaError> {
        let res = match &mut self.inner {
            InnerPushDemuxer::Mp4(d) => d.push_bytes(chunk),
            InnerPushDemuxer::Mkv(d) => d.push_bytes(chunk),
        };
        res.map_err(|err| MediaError::InvalidFormat(err.to_string()))
    }

    /// Signal end of stream and flush any pending packets.
    pub fn finish(&mut self) -> Result<PushStatus, MediaError> {
        let res = match &mut self.inner {
            InnerPushDemuxer::Mp4(d) => d.finish(),
            InnerPushDemuxer::Mkv(d) => d.finish(),
        };
        res.map_err(|err| MediaError::InvalidFormat(err.to_string()))
    }

    /// Pop the next demuxed packet if available.
    pub fn pop_packet(&mut self) -> Option<OwnedPacket> {
        match &mut self.inner {
            InnerPushDemuxer::Mp4(d) => d.pop_packet(),
            InnerPushDemuxer::Mkv(d) => d.pop_packet(),
        }
    }

    /// Borrow parsed container tracks once headers have been read.
    #[must_use]
    pub fn tracks(&self) -> Option<&[Track]> {
        match &self.inner {
            InnerPushDemuxer::Mp4(d) => d.tracks(),
            InnerPushDemuxer::Mkv(d) => d.tracks(),
        }
    }
}

/// Parse an RFC 8216 HLS `.m3u8` master or media playlist using `containr`.
pub fn parse_hls_manifest(input: &str) -> Result<Playlist, MediaError> {
    if input.len() > MAX_MANIFEST_BYTES {
        return Err(MediaError::ResourceLimit(format!(
            "HLS manifest length {} exceeds maximum {MAX_MANIFEST_BYTES}",
            input.len()
        )));
    }
    parse_playlist(input).map_err(|err| MediaError::InvalidFormat(err.to_string()))
}

/// Parse an MPEG-DASH `.mpd` manifest using `containr`.
pub fn parse_dash_manifest(input: &str) -> Result<Mpd, MediaError> {
    if input.len() > MAX_MANIFEST_BYTES {
        return Err(MediaError::ResourceLimit(format!(
            "DASH manifest length {} exceeds maximum {MAX_MANIFEST_BYTES}",
            input.len()
        )));
    }
    parse_mpd(input).map_err(|err| MediaError::InvalidFormat(err.to_string()))
}
