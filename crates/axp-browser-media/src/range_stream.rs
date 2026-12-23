//! Bounded HTTP `206` byte-range and MSE streaming pump bridging container
//! demuxing (`WavDemuxer`, `Y4mDemuxer`, `Mp4BoxInspector`, `LiveMediaPipeline`),
//! ClearKey EME decryption, and `voxr::realtime` audio clock/playback.

use std::collections::VecDeque;

use voxr::realtime::AudioOutSink;

use crate::audio_video_bridge::{RealtimeAudioBridge, create_audio_ring};
use crate::demux_bridge::StreamingDemuxFormat;
use crate::demux_mp4::{Mp4BoxInspector, Mp4Inspection};
use crate::demux_wav::{AudioChunk, MAX_WAV_CHUNK_FRAMES, WavDemuxer};
use crate::demux_y4m::Y4mDemuxer;
use crate::eme::{CdmAdapter, ClearKeyCdm};
use crate::error::MediaError;
use crate::live_pump::{LiveMediaPipeline, MediaReadyState};
use crate::playback::MediaPlaybackSession;
use crate::video_frame::VideoPlaneFrame;

/// Maximum retained byte-range assembly buffer per [`MediaRangePump`] (`16 MiB`).
pub const MAX_RANGE_BUFFER_BYTES: usize = 16 * 1024 * 1024;
/// Maximum retained decoded PCM audio bytes per [`MediaRangePump`] (`8 MiB`).
pub const MAX_DECODED_AUDIO_BYTES: usize = 8 * 1024 * 1024;
/// Default HTTP `206` byte-range fetch chunk size (`64 KiB`).
pub const DEFAULT_RANGE_CHUNK_BYTES: u64 = 64 * 1024;
/// Maximum number of disjoint byte intervals tracked in the range map.
const MAX_TRACKED_RANGES: usize = 128;
/// Fallback byte-rate estimate when container duration metadata is absent.
const FALLBACK_BYTES_PER_SECOND: f64 = 65_536.0;
/// Default WAV decode chunk size in frames.
const DEFAULT_WAV_PUMP_FRAMES: usize = 1_024;
/// Duration threshold in microseconds for transitioning to `HaveFutureData`.
const FUTURE_DATA_THRESHOLD_US: u64 = 250_000;
/// Duration threshold in microseconds for transitioning to `HaveEnoughData`.
const ENOUGH_DATA_THRESHOLD_US: u64 = 1_000_000;

/// Detected container format driven by [`MediaRangePump`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RangeContainerKind {
    /// Format has not yet been determined from MIME type or magic bytes.
    Unknown,
    /// Uncompressed 16-bit PCM RIFF/WAVE stream.
    Wav,
    /// Progressive `YUV4MPEG2` (Y4M) 4:2:0 video stream.
    Y4m,
    /// ISO-BMFF / fragmented MP4 stream.
    Mp4,
    /// Matroska / WebM stream.
    WebM,
}

/// Summary returned after pushing a byte-range or MSE chunk into [`MediaRangePump`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RangePumpStatus {
    /// Detected container kind after ingesting the chunk.
    pub container: RangeContainerKind,
    /// Length of the contiguous prefix starting at byte `0`.
    pub contiguous_prefix_bytes: usize,
    /// Current pipeline readiness state.
    pub ready_state: MediaReadyState,
    /// Number of decoded PCM audio chunks queued by this push.
    pub decoded_audio_chunks: usize,
    /// Number of decoded video frames queued by this push.
    pub decoded_video_frames: usize,
    /// Total known resource length in bytes, if reported by HTTP `206`.
    pub total_bytes: Option<u64>,
    /// Furthest buffered media timestamp in microseconds.
    pub buffered_end_us: u64,
}

/// Bounded HTTP `206` byte-range and MSE streaming pump driving demuxing,
/// optional ClearKey decryption, and `voxr` audio clock/playback.
pub struct MediaRangePump {
    container: RangeContainerKind,
    buffer: Vec<u8>,
    received_ranges: Vec<(u64, u64)>,
    total_bytes: Option<u64>,
    chunk_size_bytes: u64,
    sample_rate: u32,
    channels: u16,
    ring_capacity_samples: usize,
    max_video_queue: usize,
    audio_bridge: RealtimeAudioBridge,
    audio_producer: voxr::realtime::AudioRingProducer,
    session: MediaPlaybackSession,
    live_pipeline: Option<LiveMediaPipeline>,
    mp4_inspection: Option<Mp4Inspection>,
    clearkey_cdm: Option<ClearKeyCdm>,
    decoded_audio: VecDeque<AudioChunk>,
    decoded_audio_bytes: usize,
    wav_cursor_frame: u64,
    y4m_cursor_frame: usize,
    duration_us: Option<u64>,
    buffered_end_us: u64,
    ready_state: MediaReadyState,
}

impl MediaRangePump {
    /// Construct a new paused [`MediaRangePump`] with bounded audio/video queues.
    pub fn new(
        sample_rate: u32,
        channels: u16,
        ring_capacity_samples: usize,
        max_video_queue: usize,
    ) -> Result<Self, MediaError> {
        if channels == 0 {
            return Err(MediaError::InvalidDuration {
                detail: "channels must be >= 1".to_owned(),
            });
        }
        let (audio_producer, audio_consumer) = create_audio_ring(ring_capacity_samples)?;
        let max_frames = (ring_capacity_samples / usize::from(channels)).max(1);
        let mut audio_bridge = RealtimeAudioBridge::new(sample_rate, channels, max_frames, 4)?;
        let _ = audio_bridge.add_stream(audio_consumer, 1.0)?;
        let session = MediaPlaybackSession::new(max_video_queue)?;
        Ok(Self {
            container: RangeContainerKind::Unknown,
            buffer: Vec::new(),
            received_ranges: Vec::new(),
            total_bytes: None,
            chunk_size_bytes: DEFAULT_RANGE_CHUNK_BYTES,
            sample_rate,
            channels,
            ring_capacity_samples,
            max_video_queue,
            audio_bridge,
            audio_producer,
            session,
            live_pipeline: None,
            mp4_inspection: None,
            clearkey_cdm: None,
            decoded_audio: VecDeque::new(),
            decoded_audio_bytes: 0,
            wav_cursor_frame: 0,
            y4m_cursor_frame: 0,
            duration_us: None,
            buffered_end_us: 0,
            ready_state: MediaReadyState::HaveNothing,
        })
    }

    /// Attach a [`ClearKeyCdm`] used for decrypting encrypted range or MSE chunks.
    pub fn attach_clearkey_cdm(&mut self, cdm: ClearKeyCdm) {
        self.clearkey_cdm = Some(cdm);
    }

    /// Push an HTTP `206` byte-range chunk at `start_byte` and advance demux/decode.
    pub fn push_range_chunk(
        &mut self,
        start_byte: u64,
        total_bytes: Option<u64>,
        data: &[u8],
    ) -> Result<RangePumpStatus, MediaError> {
        if let Some(total) = total_bytes {
            self.total_bytes = Some(total);
        }
        let end_u64 = start_byte
            .checked_add(data.len() as u64)
            .ok_or_else(|| MediaError::ResourceLimit("range chunk offset overflow".to_owned()))?;
        let end_usize = usize::try_from(end_u64).map_err(|_| {
            MediaError::ResourceLimit("range chunk exceeds addressable buffer".to_owned())
        })?;
        if end_usize > MAX_RANGE_BUFFER_BYTES {
            return Err(MediaError::ResourceLimit(format!(
                "range buffer end {end_usize} exceeds limit {MAX_RANGE_BUFFER_BYTES}"
            )));
        }
        let start_usize = usize::try_from(start_byte).map_err(|_| {
            MediaError::ResourceLimit("range chunk start exceeds addressable buffer".to_owned())
        })?;
        if end_usize > self.buffer.len() {
            self.buffer.resize(end_usize, 0);
        }
        if !data.is_empty() {
            self.buffer[start_usize..end_usize].copy_from_slice(data);
            merge_byte_range(&mut self.received_ranges, start_byte, end_u64);
        }
        if self.container == RangeContainerKind::Unknown {
            let prefix_len = self.contiguous_prefix_bytes();
            self.container = sniff_container(&self.buffer[..prefix_len]);
        }
        self.pump_contiguous_prefix(data)
    }

    /// Decrypt an AES-128-CTR HTTP `206` chunk via the attached [`ClearKeyCdm`] and ingest it.
    pub fn push_encrypted_range_chunk(
        &mut self,
        session_id: &str,
        key_id: &[u8; 16],
        iv: &[u8; 16],
        start_byte: u64,
        total_bytes: Option<u64>,
        ciphertext: &[u8],
    ) -> Result<RangePumpStatus, MediaError> {
        let plaintext = self.decrypt_bytes(session_id, key_id, iv, ciphertext)?;
        self.push_range_chunk(start_byte, total_bytes, &plaintext)
    }

    /// Append an MSE `SourceBuffer` chunk tagged with `mime_type` and advance demux/decode.
    pub fn push_mse_chunk(
        &mut self,
        mime_type: &str,
        data: &[u8],
    ) -> Result<RangePumpStatus, MediaError> {
        if self.container == RangeContainerKind::Unknown {
            let hinted = container_from_mime(mime_type);
            self.container = if hinted != RangeContainerKind::Unknown {
                hinted
            } else {
                sniff_container(data)
            };
        }
        let start = self.buffer.len() as u64;
        self.push_range_chunk(start, None, data)
    }

    /// Decrypt an AES-128-CTR MSE chunk via the attached [`ClearKeyCdm`] and ingest it.
    pub fn push_encrypted_mse_chunk(
        &mut self,
        session_id: &str,
        key_id: &[u8; 16],
        iv: &[u8; 16],
        mime_type: &str,
        ciphertext: &[u8],
    ) -> Result<RangePumpStatus, MediaError> {
        let plaintext = self.decrypt_bytes(session_id, key_id, iv, ciphertext)?;
        self.push_mse_chunk(mime_type, &plaintext)
    }

    /// Seek playback clocks to `target_secs` and return the next HTTP `206` byte range
    /// `(start, end)` to fetch if that offset is not already buffered.
    pub fn seek_to_secs(&mut self, target_secs: f64) -> Option<(u64, u64)> {
        let clamped_secs = if target_secs.is_finite() {
            target_secs.max(0.0)
        } else {
            0.0
        };
        let target_us = (clamped_secs * 1_000_000.0).round() as u64;
        let target_i64 = i64::try_from(target_us).unwrap_or(i64::MAX);
        self.audio_bridge.clock().seek(target_i64);
        self.session.seek_us(target_us);
        if let Some(pipeline) = self.live_pipeline.as_mut() {
            pipeline.seek_us(target_us);
        }
        self.decoded_audio.clear();
        self.decoded_audio_bytes = 0;
        if self.container == RangeContainerKind::Wav {
            let frame = (u128::from(target_us) * u128::from(self.sample_rate)) / 1_000_000;
            self.wav_cursor_frame = u64::try_from(frame).unwrap_or(u64::MAX);
        }

        let start = self.estimate_byte_offset(clamped_secs);
        if self.is_byte_buffered(start) {
            return None;
        }
        let end = self.clamp_range_end(start.saturating_add(self.chunk_size_bytes - 1));
        Some((start, end))
    }

    /// Return the next unbuffered contiguous HTTP `206` byte range `(start, end)` to fetch.
    #[must_use]
    pub fn next_needed_range(&self) -> Option<(u64, u64)> {
        let start = self.contiguous_prefix_bytes() as u64;
        if let Some(total) = self.total_bytes
            && start >= total
        {
            return None;
        }
        if start as usize >= MAX_RANGE_BUFFER_BYTES {
            return None;
        }
        let end = self.clamp_range_end(start.saturating_add(self.chunk_size_bytes - 1));
        Some((start, end))
    }

    /// Pop the next decoded [`AudioChunk`] produced by WAV demuxing.
    pub fn pop_audio_chunk(&mut self) -> Option<AudioChunk> {
        let chunk = self.decoded_audio.pop_front()?;
        self.decoded_audio_bytes = self
            .decoded_audio_bytes
            .saturating_sub(audio_chunk_bytes(&chunk));
        Some(chunk)
    }

    /// Push interleaved `f32` PCM samples into the `voxr` ring buffer and advance the clock.
    pub fn push_audio_pcm(&mut self, pcm: &[f32]) -> Result<usize, MediaError> {
        let ch = usize::from(self.channels);
        if !pcm.len().is_multiple_of(ch) {
            return Err(MediaError::InvalidBufferSize {
                expected: pcm.len() + (ch - (pcm.len() % ch)),
                actual: pcm.len(),
            });
        }
        let pushed = self.audio_producer.push_slice(pcm);
        let frames = u64::try_from(pushed / ch).unwrap_or(0);
        self.audio_bridge.clock().advance(frames);
        let clock_pts = self.audio_clock_pts_us();
        self.session.clock().seek_us(clock_pts);
        Ok(pushed)
    }

    /// Mix and drain queued audio samples from the `voxr` ring buffer into `out`.
    pub fn drain_audio_to_output(&mut self, out: &mut [f32]) -> usize {
        if let Some(pipeline) = self.live_pipeline.as_mut() {
            return pipeline.drain_audio_to_output(out);
        }
        let written = self.audio_bridge.mix_and_advance(out);
        let clock_pts = self.audio_clock_pts_us();
        self.session.clock().seek_us(clock_pts);
        written
    }

    /// Pop the next queued [`VideoPlaneFrame`] synchronized to the `AudioHardwareClock`.
    pub fn present_synced_video_frame(&mut self) -> Option<VideoPlaneFrame> {
        if let Some(pipeline) = self.live_pipeline.as_mut() {
            return pipeline.present_synced_video_frame();
        }
        let clock_pts = self.audio_clock_pts_us();
        self.session.next_due_video_frame(clock_pts)
    }

    /// Start background `voxr` audio playback draining into `sink` for live streams.
    pub fn start_audio_playback(
        &mut self,
        sink: Box<dyn AudioOutSink + Send>,
    ) -> Result<(), MediaError> {
        let pipeline = self.ensure_live_pipeline(StreamingDemuxFormat::FragmentedMp4)?;
        pipeline.start_audio_playback(sink)
    }

    /// Stop background `voxr` audio playback if active.
    pub fn stop_audio_playback(&mut self) {
        if let Some(pipeline) = self.live_pipeline.as_mut() {
            pipeline.stop_audio_playback();
        }
    }

    /// Start or resume playback clocks.
    pub fn play(&self) {
        self.audio_bridge.clock().set_playing(true);
        self.session.play();
        if let Some(pipeline) = self.live_pipeline.as_ref() {
            pipeline.play();
        }
    }

    /// Pause playback clocks.
    pub fn pause(&self) {
        self.audio_bridge.clock().set_playing(false);
        self.session.pause();
        if let Some(pipeline) = self.live_pipeline.as_ref() {
            pipeline.pause();
        }
    }

    /// Return the current `AudioHardwareClock` position in microseconds.
    #[must_use]
    pub fn audio_clock_pts_us(&self) -> u64 {
        if let Some(pipeline) = self.live_pipeline.as_ref() {
            return pipeline.audio_clock_pts_us();
        }
        u64::try_from(self.audio_bridge.clock().current_pts_us().max(0)).unwrap_or(0)
    }

    /// Return the contiguous prefix length starting at byte offset `0`.
    #[must_use]
    pub fn contiguous_prefix_bytes(&self) -> usize {
        let mut cursor = 0u64;
        for &(s, e) in &self.received_ranges {
            if s <= cursor {
                cursor = cursor.max(e);
            } else {
                break;
            }
        }
        usize::try_from(cursor)
            .unwrap_or(self.buffer.len())
            .min(self.buffer.len())
    }

    /// Return coalesced received byte intervals `[start, end)`.
    #[must_use]
    pub fn buffered_byte_ranges(&self) -> &[(u64, u64)] {
        &self.received_ranges
    }

    /// Return estimated buffered time ranges in seconds.
    #[must_use]
    pub fn buffered_time_ranges(&self) -> Vec<(f64, f64)> {
        let dur_secs = self.duration_secs();
        self.received_ranges
            .iter()
            .map(|&(s, e)| {
                if let Some(total) = self.total_bytes
                    && total > 0
                    && let Some(dur) = dur_secs
                    && dur > 0.0
                {
                    let start_s = (s as f64 / total as f64) * dur;
                    let end_s = (e as f64 / total as f64) * dur;
                    (start_s, end_s.max(start_s))
                } else {
                    let start_s = s as f64 / FALLBACK_BYTES_PER_SECOND;
                    let end_s = e as f64 / FALLBACK_BYTES_PER_SECOND;
                    (start_s, end_s.max(start_s))
                }
            })
            .collect()
    }

    /// Return known container duration in seconds, if available.
    #[must_use]
    pub fn duration_secs(&self) -> Option<f64> {
        self.duration_us.map(|us| us as f64 / 1_000_000.0)
    }

    /// Return the total resource byte length if known.
    #[must_use]
    pub fn total_bytes(&self) -> Option<u64> {
        self.total_bytes
    }

    /// Return the detected [`RangeContainerKind`].
    #[must_use]
    pub fn container(&self) -> RangeContainerKind {
        self.container
    }

    /// Return the current [`MediaReadyState`].
    #[must_use]
    pub fn ready_state(&self) -> MediaReadyState {
        self.ready_state
    }

    /// Borrow the latest [`Mp4Inspection`] snapshot, if an MP4 header was parsed.
    #[must_use]
    pub fn mp4_inspection(&self) -> Option<&Mp4Inspection> {
        self.mp4_inspection.as_ref()
    }

    /// Borrow the underlying [`RealtimeAudioBridge`].
    #[must_use]
    pub fn audio_bridge(&self) -> &RealtimeAudioBridge {
        &self.audio_bridge
    }

    /// Borrow the underlying [`MediaPlaybackSession`].
    #[must_use]
    pub fn session(&self) -> &MediaPlaybackSession {
        &self.session
    }

    fn decrypt_bytes(
        &self,
        session_id: &str,
        key_id: &[u8; 16],
        iv: &[u8; 16],
        ciphertext: &[u8],
    ) -> Result<Vec<u8>, MediaError> {
        let cdm = self
            .clearkey_cdm
            .as_ref()
            .ok_or_else(|| MediaError::InvalidState("no ClearKey CDM attached".to_owned()))?;
        if ciphertext.len() > MAX_RANGE_BUFFER_BYTES {
            return Err(MediaError::ResourceLimit(format!(
                "encrypted chunk size {} exceeds limit {MAX_RANGE_BUFFER_BYTES}",
                ciphertext.len()
            )));
        }
        let mut plaintext = ciphertext.to_vec();
        cdm.decrypt_sample(session_id, key_id, iv, &mut plaintext)?;
        Ok(plaintext)
    }

    fn ensure_live_pipeline(
        &mut self,
        format: StreamingDemuxFormat,
    ) -> Result<&mut LiveMediaPipeline, MediaError> {
        if self.live_pipeline.is_none() {
            let pipeline = LiveMediaPipeline::new(
                format,
                MAX_RANGE_BUFFER_BYTES,
                self.sample_rate,
                self.channels,
                self.ring_capacity_samples,
                self.max_video_queue,
            )?;
            self.live_pipeline = Some(pipeline);
        }
        self.live_pipeline
            .as_mut()
            .ok_or_else(|| MediaError::InvalidState("live pipeline missing".to_owned()))
    }

    fn pump_contiguous_prefix(
        &mut self,
        latest_chunk: &[u8],
    ) -> Result<RangePumpStatus, MediaError> {
        let prefix_len = self.contiguous_prefix_bytes();
        let mut decoded_audio_chunks = 0usize;
        let mut decoded_video_frames = 0usize;

        match self.container {
            RangeContainerKind::Wav => {
                decoded_audio_chunks = self.pump_wav(prefix_len);
            }
            RangeContainerKind::Y4m => {
                decoded_video_frames = self.pump_y4m(prefix_len);
            }
            RangeContainerKind::Mp4 => {
                if let Ok(info) = Mp4BoxInspector::inspect(&self.buffer[..prefix_len]) {
                    if info.duration_timescale > 0 && info.duration > 0 {
                        let us = (u128::from(info.duration) * 1_000_000)
                            / u128::from(info.duration_timescale);
                        self.duration_us = Some(u64::try_from(us).unwrap_or(u64::MAX));
                    }
                    self.mp4_inspection = Some(info);
                }
                if !latest_chunk.is_empty() {
                    let pipeline =
                        self.ensure_live_pipeline(StreamingDemuxFormat::FragmentedMp4)?;
                    if let Ok(summary) = pipeline.push_mse_segment(latest_chunk) {
                        self.buffered_end_us = self.buffered_end_us.max(summary.buffered_end_us);
                        if summary.duration_us.is_some() {
                            self.duration_us = summary.duration_us;
                        }
                        self.ready_state = self.ready_state.max(summary.ready_state);
                    }
                }
            }
            RangeContainerKind::WebM => {
                if !latest_chunk.is_empty() {
                    let pipeline = self.ensure_live_pipeline(StreamingDemuxFormat::WebM)?;
                    if let Ok(summary) = pipeline.push_mse_segment(latest_chunk) {
                        self.buffered_end_us = self.buffered_end_us.max(summary.buffered_end_us);
                        if summary.duration_us.is_some() {
                            self.duration_us = summary.duration_us;
                        }
                        self.ready_state = self.ready_state.max(summary.ready_state);
                    }
                }
            }
            RangeContainerKind::Unknown => {}
        }

        if prefix_len > 0 && self.buffered_end_us == 0 {
            let est = (prefix_len as f64 / FALLBACK_BYTES_PER_SECOND * 1_000_000.0).round() as u64;
            self.buffered_end_us = self.buffered_end_us.max(est);
        }
        self.update_ready_state(prefix_len);

        Ok(RangePumpStatus {
            container: self.container,
            contiguous_prefix_bytes: prefix_len,
            ready_state: self.ready_state,
            decoded_audio_chunks,
            decoded_video_frames,
            total_bytes: self.total_bytes,
            buffered_end_us: self.buffered_end_us,
        })
    }

    fn pump_wav(&mut self, prefix_len: usize) -> usize {
        let Ok(mut demux) = WavDemuxer::from_bytes(&self.buffer[..prefix_len]) else {
            return 0;
        };
        self.duration_us = Some(demux.duration_us());
        let seek_us = (u128::from(self.wav_cursor_frame) * 1_000_000)
            / u128::from(demux.sample_rate().max(1));
        demux.seek_us(u64::try_from(seek_us).unwrap_or(u64::MAX));
        let mut count = 0usize;
        let max_frames = DEFAULT_WAV_PUMP_FRAMES.min(MAX_WAV_CHUNK_FRAMES);
        while let Ok(Some(chunk)) = demux.next_chunk(max_frames) {
            let chunk_bytes = audio_chunk_bytes(&chunk);
            if self.decoded_audio_bytes.saturating_add(chunk_bytes) > MAX_DECODED_AUDIO_BYTES {
                break;
            }
            let ch = usize::from(chunk.channels.max(1));
            let frames = u64::try_from(chunk.samples_f32.len() / ch).unwrap_or(0);
            self.wav_cursor_frame = self.wav_cursor_frame.saturating_add(frames);
            let end_us = (u128::from(self.wav_cursor_frame) * 1_000_000)
                / u128::from(chunk.sample_rate.max(1));
            self.buffered_end_us = self
                .buffered_end_us
                .max(u64::try_from(end_us).unwrap_or(u64::MAX));
            if chunk.channels == self.channels {
                let _ = self.audio_producer.push_slice(&chunk.samples_f32);
                self.audio_bridge.clock().advance(frames);
            }
            self.decoded_audio_bytes = self.decoded_audio_bytes.saturating_add(chunk_bytes);
            self.decoded_audio.push_back(chunk);
            count = count.saturating_add(1);
        }
        count
    }

    fn pump_y4m(&mut self, prefix_len: usize) -> usize {
        let Ok(mut demux) = Y4mDemuxer::from_bytes(&self.buffer[..prefix_len]) else {
            return 0;
        };
        let mut idx = 0usize;
        let mut count = 0usize;
        while let Ok(Some(frame)) = demux.next_frame() {
            if idx >= self.y4m_cursor_frame {
                self.buffered_end_us = self.buffered_end_us.max(frame.pts_us);
                if self.session.push_video_frame(frame).is_ok() {
                    self.y4m_cursor_frame = idx.saturating_add(1);
                    count = count.saturating_add(1);
                } else {
                    break;
                }
            }
            idx = idx.saturating_add(1);
        }
        count
    }

    fn update_ready_state(&mut self, prefix_len: usize) {
        let complete = self
            .total_bytes
            .is_some_and(|total| total > 0 && prefix_len as u64 >= total);
        let next = if complete || self.buffered_end_us >= ENOUGH_DATA_THRESHOLD_US {
            MediaReadyState::HaveEnoughData
        } else if self.buffered_end_us >= FUTURE_DATA_THRESHOLD_US {
            MediaReadyState::HaveFutureData
        } else if !self.decoded_audio.is_empty()
            || self.session.queued_video_frames() > 0
            || self.buffered_end_us > 0
        {
            MediaReadyState::HaveCurrentData
        } else if prefix_len > 0 || self.total_bytes.is_some() {
            MediaReadyState::HaveMetadata
        } else {
            MediaReadyState::HaveNothing
        };
        self.ready_state = self.ready_state.max(next);
    }

    fn estimate_byte_offset(&self, target_secs: f64) -> u64 {
        let raw = if let Some(total) = self.total_bytes
            && total > 0
            && let Some(dur) = self.duration_secs()
            && dur > 0.0
        {
            ((target_secs / dur).clamp(0.0, 1.0) * total as f64).floor() as u64
        } else {
            (target_secs * FALLBACK_BYTES_PER_SECOND).round() as u64
        };
        match self.total_bytes {
            Some(total) if total > 0 => raw.min(total - 1),
            _ => raw,
        }
    }

    fn is_byte_buffered(&self, offset: u64) -> bool {
        self.received_ranges
            .iter()
            .any(|&(s, e)| offset >= s && offset < e)
    }

    fn clamp_range_end(&self, candidate: u64) -> u64 {
        let max_buf = (MAX_RANGE_BUFFER_BYTES as u64).saturating_sub(1);
        let capped = candidate.min(max_buf);
        match self.total_bytes {
            Some(total) if total > 0 => capped.min(total - 1),
            _ => capped,
        }
    }
}

fn audio_chunk_bytes(chunk: &AudioChunk) -> usize {
    chunk
        .samples_f32
        .len()
        .saturating_mul(std::mem::size_of::<f32>())
}

fn merge_byte_range(ranges: &mut Vec<(u64, u64)>, start: u64, end: u64) {
    if end <= start {
        return;
    }
    ranges.push((start, end));
    ranges.sort_by_key(|r| (r.0, r.1));
    let mut merged: Vec<(u64, u64)> = Vec::with_capacity(ranges.len());
    for (s, e) in ranges.drain(..) {
        if let Some(last) = merged.last_mut()
            && s <= last.1
        {
            last.1 = last.1.max(e);
        } else {
            merged.push((s, e));
        }
    }
    if merged.len() > MAX_TRACKED_RANGES {
        merged.truncate(MAX_TRACKED_RANGES);
    }
    *ranges = merged;
}

fn container_from_mime(mime: &str) -> RangeContainerKind {
    let base = mime
        .split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    match base.as_str() {
        "audio/wav" | "audio/x-wav" | "audio/wave" => RangeContainerKind::Wav,
        "video/y4m" | "video/x-y4m" => RangeContainerKind::Y4m,
        "video/mp4" | "audio/mp4" => RangeContainerKind::Mp4,
        "video/webm" | "audio/webm" => RangeContainerKind::WebM,
        _ => RangeContainerKind::Unknown,
    }
}

fn sniff_container(bytes: &[u8]) -> RangeContainerKind {
    if bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WAVE" {
        return RangeContainerKind::Wav;
    }
    if bytes.starts_with(b"YUV4MPEG2") {
        return RangeContainerKind::Y4m;
    }
    if bytes.len() >= 8 && (&bytes[4..8] == b"ftyp" || &bytes[4..8] == b"moov") {
        return RangeContainerKind::Mp4;
    }
    if bytes.len() >= 4 && bytes[0..4] == [0x1A, 0x45, 0xDF, 0xA3] {
        return RangeContainerKind::WebM;
    }
    RangeContainerKind::Unknown
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::audio::encode_wav_pcm16;
    use crate::eme::aes128_ctr_apply;
    use crate::video::{encode_y4m_frame_from_rgba, encode_y4m_header};

    #[test]
    fn streams_wav_http_206_chunks_and_advances_voxr_clock() -> Result<(), MediaError> {
        let samples = vec![0.25_f32; 4_800];
        let wav = encode_wav_pcm16(&samples, 48_000, 1)?;
        let total = wav.len() as u64;
        let mid = wav.len() / 2;

        let mut pump = MediaRangePump::new(48_000, 1, 16_384, 8)?;
        pump.play();

        let status1 = pump.push_range_chunk(0, Some(total), &wav[..mid])?;
        assert_eq!(status1.container, RangeContainerKind::Wav);
        assert_eq!(status1.decoded_audio_chunks, 0);
        assert_eq!(pump.next_needed_range(), Some((mid as u64, total - 1)));

        let status2 = pump.push_range_chunk(mid as u64, Some(total), &wav[mid..])?;
        assert_eq!(status2.container, RangeContainerKind::Wav);
        assert!(status2.decoded_audio_chunks >= 1);
        assert_eq!(status2.ready_state, MediaReadyState::HaveEnoughData);
        assert!(pump.next_needed_range().is_none());

        let mut total_samples = 0usize;
        while let Some(chunk) = pump.pop_audio_chunk() {
            total_samples += chunk.samples_f32.len();
        }
        assert_eq!(total_samples, 4_800);
        assert_eq!(pump.audio_clock_pts_us(), 100_000);

        let mut out = vec![0.0_f32; 1_024];
        let drained = pump.drain_audio_to_output(&mut out);
        assert!(drained > 0);
        assert!(out[..drained].iter().any(|&s| s > 0.2));

        assert!(pump.seek_to_secs(0.05).is_none());
        Ok(())
    }

    #[test]
    fn reassembles_out_of_order_chunks_and_enforces_limit() -> Result<(), MediaError> {
        let wav = encode_wav_pcm16(&[0.5_f32; 256], 8_000, 1)?;
        let total = wav.len() as u64;
        let split = wav.len() / 2;
        let mut pump = MediaRangePump::new(8_000, 1, 2_048, 4)?;

        let s1 = pump.push_range_chunk(split as u64, Some(total), &wav[split..])?;
        assert_eq!(s1.contiguous_prefix_bytes, 0);
        assert_eq!(pump.buffered_byte_ranges(), &[(split as u64, total)]);

        let s2 = pump.push_range_chunk(0, Some(total), &wav[..split])?;
        assert_eq!(s2.contiguous_prefix_bytes, wav.len());
        assert_eq!(s2.container, RangeContainerKind::Wav);
        assert_eq!(s2.decoded_audio_chunks, 1);

        let err = pump.push_range_chunk(MAX_RANGE_BUFFER_BYTES as u64, None, &[0u8; 4]);
        assert!(matches!(err, Err(MediaError::ResourceLimit(_))));
        Ok(())
    }

    #[test]
    fn supports_mse_y4m_mp4_and_clearkey_decryption() -> Result<(), MediaError> {
        let rgba = vec![200_u8; 4 * 2 * 4];
        let mut y4m = encode_y4m_header(4, 2, 25)?;
        y4m.extend_from_slice(&encode_y4m_frame_from_rgba(4, 2, &rgba)?);

        let mut pump = MediaRangePump::new(48_000, 1, 4_096, 8)?;
        pump.play();
        let st = pump.push_mse_chunk("video/y4m", &y4m)?;
        assert_eq!(st.container, RangeContainerKind::Y4m);
        assert_eq!(st.decoded_video_frames, 1);
        assert!(pump.present_synced_video_frame().is_some());

        let ftyp = [
            0, 0, 0, 16, b'f', b't', b'y', b'p', b'i', b's', b'o', b'm', 0, 0, 0, 0,
        ];
        let mut mp4_pump = MediaRangePump::new(48_000, 1, 4_096, 8)?;
        let st_mp4 = mp4_pump.push_mse_chunk("video/mp4", &ftyp)?;
        assert_eq!(st_mp4.container, RangeContainerKind::Mp4);
        assert_eq!(
            mp4_pump.mp4_inspection().and_then(|i| i.major_brand),
            Some(*b"isom")
        );

        // ClearKey encrypted WAV MSE chunk.
        let key_id = [0x11_u8; 16];
        let key = [0x22_u8; 16];
        let iv = [0x33_u8; 16];
        let license = r#"{"keys":[{"kty":"oct","kid":"ERERERERERERERERERERER","k":"IiIiIiIiIiIiIiIiIiIiIg"}]}"#;
        let wav = encode_wav_pcm16(&[0.25_f32; 400], 8_000, 1)?;
        let mut ciphertext = wav.clone();
        aes128_ctr_apply(&key, &iv, &mut ciphertext);

        let mut enc_pump = MediaRangePump::new(8_000, 1, 4_096, 4)?;
        let no_cdm = enc_pump.push_encrypted_mse_chunk("s", &key_id, &iv, "audio/wav", &ciphertext);
        assert!(matches!(no_cdm, Err(MediaError::InvalidState(_))));

        let mut cdm = ClearKeyCdm::new();
        let sid = cdm.create_session(b"init")?;
        let _ = cdm.update_license(&sid, license.as_bytes())?;
        enc_pump.attach_clearkey_cdm(cdm);

        let dec_status =
            enc_pump.push_encrypted_mse_chunk(&sid, &key_id, &iv, "audio/wav", &ciphertext)?;
        assert_eq!(dec_status.container, RangeContainerKind::Wav);
        assert_eq!(dec_status.decoded_audio_chunks, 1);
        Ok(())
    }
}
