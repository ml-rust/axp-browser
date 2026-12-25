//! Live compressed media pump wiring `containr`, `voxr::realtime`, and A/V sync.

use std::collections::VecDeque;

use containr::{OwnedPacket, TrackKind};
use voxr::realtime::{
    AudioOutConfig, AudioOutSink, AudioPlaybackPump, AudioRingProducer, MIN_BUFFER_FRAMES, StreamId,
};

use crate::audio_video_bridge::{RealtimeAudioBridge, create_audio_ring};
use crate::demux_bridge::{StreamingDemuxFormat, StreamingDemuxer};
use crate::eme::{CdmAdapter, ClearKeyCdm};
use crate::error::MediaError;
use crate::playback::{HwDecodeCapability, MediaPlaybackSession, probe_hw_decode_capabilities};
use crate::video_frame::VideoPlaneFrame;

/// Maximum number of demuxed packets retained in the pipeline staging queue.
pub const MAX_DEMUXED_PACKETS: usize = 1_024;
/// Maximum allowed ciphertext size for a single encrypted MSE segment push.
pub const MAX_ENCRYPTED_SEGMENT_BYTES: usize = 16 * 1024 * 1024;
/// Fallback byte-rate estimate used to advance `buffered_end_us` before packet timestamps arrive.
const FALLBACK_BYTES_PER_SECOND: u64 = 65_536;
/// Duration threshold in microseconds for transitioning to `HaveEnoughData`.
const ENOUGH_DATA_THRESHOLD_US: u64 = 1_000_000;

/// HTMLMediaElement-aligned readiness states tracked by [`LiveMediaPipeline`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
#[repr(u8)]
pub enum MediaReadyState {
    /// No information regarding the media resource is available.
    HaveNothing = 0,
    /// Container metadata or initial bytes have been parsed.
    HaveMetadata = 1,
    /// Data for the current playback position is available.
    HaveCurrentData = 2,
    /// Data for the current and immediate next position is available.
    HaveFutureData = 3,
    /// Enough buffered data is available to sustain playback.
    HaveEnoughData = 4,
}

/// Summary of one MSE segment push into [`LiveMediaPipeline`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DemuxSegmentSummary {
    /// Total cumulative segment bytes ingested by the pipeline.
    pub bytes_ingested: usize,
    /// Number of packets extracted during this push.
    pub packets_demuxed: usize,
    /// Number of audio packets extracted during this push.
    pub audio_packets: usize,
    /// Number of video packets extracted during this push.
    pub video_packets: usize,
    /// Current furthest buffered timestamp in microseconds.
    pub buffered_end_us: u64,
    /// Known container duration in microseconds, if available.
    pub duration_us: Option<u64>,
    /// Current pipeline readiness state after this push.
    pub ready_state: MediaReadyState,
}

/// End-to-end live media pipeline connecting `containr` streaming demuxing,
/// `voxr::realtime` lock-free audio pumping, and A/V-synced video frame presentation.
pub struct LiveMediaPipeline {
    demuxer: StreamingDemuxer,
    audio_producer: AudioRingProducer,
    audio_bridge: RealtimeAudioBridge,
    audio_stream_id: StreamId,
    session: MediaPlaybackSession,
    sample_rate: u32,
    channels: u16,
    ring_capacity_samples: usize,
    playback_pump: Option<AudioPlaybackPump>,
    playback_producer: Option<AudioRingProducer>,
    clearkey_cdm: Option<ClearKeyCdm>,
    bytes_ingested: usize,
    buffered_end_us: u64,
    duration_us: Option<u64>,
    ready_state: MediaReadyState,
    demuxed_packets: VecDeque<OwnedPacket>,
}

impl Drop for LiveMediaPipeline {
    fn drop(&mut self) {
        self.stop_audio_playback();
    }
}

impl LiveMediaPipeline {
    /// Construct a new paused live media pipeline with bounded buffers.
    pub fn new(
        format: StreamingDemuxFormat,
        max_buffered_bytes: usize,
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
        let demuxer = StreamingDemuxer::new(format, max_buffered_bytes)?;
        let (audio_producer, audio_consumer) = create_audio_ring(ring_capacity_samples)?;
        let max_frames = (ring_capacity_samples / usize::from(channels)).max(1);
        let mut audio_bridge = RealtimeAudioBridge::new(sample_rate, channels, max_frames, 4)?;
        let audio_stream_id = audio_bridge.add_stream(audio_consumer, 1.0)?;
        let session = MediaPlaybackSession::new(max_video_queue)?;
        Ok(Self {
            demuxer,
            audio_producer,
            audio_bridge,
            audio_stream_id,
            session,
            sample_rate,
            channels,
            ring_capacity_samples,
            playback_pump: None,
            playback_producer: None,
            clearkey_cdm: None,
            bytes_ingested: 0,
            buffered_end_us: 0,
            duration_us: None,
            ready_state: MediaReadyState::HaveNothing,
            demuxed_packets: VecDeque::new(),
        })
    }

    /// Start background audio playback draining into `sink` and advancing the shared
    /// `AudioHardwareClock`.
    pub fn start_audio_playback(
        &mut self,
        sink: Box<dyn AudioOutSink + Send>,
    ) -> Result<(), MediaError> {
        self.stop_audio_playback();
        let ch = usize::from(self.channels);
        let buffer_frames = (self.ring_capacity_samples / ch).clamp(MIN_BUFFER_FRAMES, 512);
        let config = AudioOutConfig {
            sample_rate: self.sample_rate,
            channels: self.channels,
            buffer_frames,
        };
        let min_ring_samples = buffer_frames.saturating_mul(ch).saturating_mul(2);
        let ring_cap = self.ring_capacity_samples.max(min_ring_samples);
        let (producer, consumer) = create_audio_ring(ring_cap)?;
        let pump =
            AudioPlaybackPump::start(config, consumer, self.audio_bridge.shared_clock(), sink)
                .map_err(|err| MediaError::InvalidState(err.to_string()))?;
        self.playback_producer = Some(producer);
        self.playback_pump = Some(pump);
        Ok(())
    }

    /// Stop and join the background audio playback pump thread, if running.
    pub fn stop_audio_playback(&mut self) {
        if let Some(mut pump) = self.playback_pump.take() {
            pump.stop();
        }
        self.playback_producer = None;
    }

    /// Return `true` while the background audio playback pump thread is running.
    #[must_use]
    pub fn is_audio_playback_running(&self) -> bool {
        self.playback_pump
            .as_ref()
            .is_some_and(AudioPlaybackPump::is_running)
    }

    /// Attach a [`ClearKeyCdm`] used by [`Self::push_encrypted_mse_segment`].
    pub fn attach_clearkey_cdm(&mut self, cdm: ClearKeyCdm) {
        self.clearkey_cdm = Some(cdm);
    }

    /// Decrypt an AES-128-CTR encrypted MSE segment with the attached [`ClearKeyCdm`]
    /// and push the plaintext container bytes into [`Self::push_mse_segment`].
    pub fn push_encrypted_mse_segment(
        &mut self,
        session_id: &str,
        key_id: &[u8; 16],
        iv: &[u8; 16],
        ciphertext: &[u8],
    ) -> Result<DemuxSegmentSummary, MediaError> {
        let cdm = self
            .clearkey_cdm
            .as_ref()
            .ok_or_else(|| MediaError::InvalidState("no ClearKey CDM attached".to_owned()))?;
        if ciphertext.len() > MAX_ENCRYPTED_SEGMENT_BYTES {
            return Err(MediaError::ResourceLimit(format!(
                "encrypted MSE segment size {} exceeds limit {MAX_ENCRYPTED_SEGMENT_BYTES}",
                ciphertext.len()
            )));
        }
        let mut plaintext = ciphertext.to_vec();
        cdm.decrypt_sample(session_id, key_id, iv, &mut plaintext)?;
        self.push_mse_segment(&plaintext)
    }

    /// Push raw MSE container segment bytes through `StreamingDemuxer`, drain available
    /// packets, and update `buffered_end_us`, `duration_us`, and `ready_state`.
    pub fn push_mse_segment(&mut self, bytes: &[u8]) -> Result<DemuxSegmentSummary, MediaError> {
        let _status = self.demuxer.push_bytes(bytes)?;
        self.bytes_ingested = self.bytes_ingested.saturating_add(bytes.len());
        Ok(self.collect_demuxed_packets())
    }

    /// Signal end of stream to the demuxer and collect any remaining packets.
    pub fn finish_stream(&mut self) -> Result<DemuxSegmentSummary, MediaError> {
        let _status = self.demuxer.finish()?;
        let mut summary = self.collect_demuxed_packets();
        if self.buffered_end_us > 0 {
            self.ready_state = MediaReadyState::HaveEnoughData;
            summary.ready_state = self.ready_state;
        }
        Ok(summary)
    }

    /// Push decoded interleaved `f32` PCM samples into the lock-free `voxr` SPSC ring buffer.
    ///
    /// When [`Self::start_audio_playback`] is active, samples route directly to the background
    /// playback pump which advances `AudioHardwareClock` as frames reach the sink. Otherwise
    /// samples enter the pull mixer ring and advance the clock immediately.
    pub fn push_decoded_audio_pcm(&mut self, pcm: &[f32]) -> Result<usize, MediaError> {
        let ch = usize::from(self.channels);
        if !pcm.len().is_multiple_of(ch) {
            return Err(MediaError::InvalidBufferSize {
                expected: pcm.len() + (ch - (pcm.len() % ch)),
                actual: pcm.len(),
            });
        }
        let pushed = if let Some(producer) = self.playback_producer.as_mut() {
            producer.push_slice(pcm)
        } else {
            let count = self.audio_producer.push_slice(pcm);
            let frames = u64::try_from(count / ch).unwrap_or(0);
            self.audio_bridge.clock().advance(frames);
            count
        };
        let clock_pts = self.audio_clock_pts_us();
        if clock_pts > self.buffered_end_us {
            self.buffered_end_us = clock_pts;
            self.update_ready_state();
        }
        Ok(pushed)
    }

    /// Mix and drain audio frames from the lock-free `voxr` SPSC ring buffer into `out`,
    /// advancing the hardware clock and syncing the session master clock.
    pub fn drain_audio_to_output(&mut self, out: &mut [f32]) -> usize {
        let written = self.audio_bridge.mix_and_advance(out);
        let clock_pts = self.audio_clock_pts_us();
        self.session.clock().seek_us(clock_pts);
        written
    }

    /// Enqueue a decoded [`VideoPlaneFrame`] into the bounded playback session queue.
    pub fn push_decoded_video_frame(&mut self, frame: VideoPlaneFrame) -> Result<(), MediaError> {
        if frame.pts_us > self.buffered_end_us {
            self.buffered_end_us = frame.pts_us;
        }
        self.session.push_video_frame(frame)?;
        self.update_ready_state();
        Ok(())
    }

    /// Return the first available hardware video decode backend, or software fallback.
    #[must_use]
    pub fn active_hw_decode_backend(&self) -> HwDecodeCapability {
        probe_hw_decode_capabilities()
            .into_iter()
            .find(|cap| *cap != HwDecodeCapability::SoftwareFallback)
            .unwrap_or(HwDecodeCapability::SoftwareFallback)
    }

    /// Pop the latest queued [`VideoPlaneFrame`] synchronized to the `AudioHardwareClock`.
    pub fn present_synced_video_frame(&mut self) -> Option<VideoPlaneFrame> {
        let clock_pts = self.audio_clock_pts_us();
        self.session.next_due_video_frame(clock_pts)
    }

    /// Pop the latest due video frame synchronized to the audio clock and convert it to RGBA8.
    pub fn present_synced_rgba_frame(&mut self) -> Result<Option<(u32, u32, Vec<u8>)>, MediaError> {
        let Some(frame) = self.present_synced_video_frame() else {
            return Ok(None);
        };
        let rgba = frame.to_rgba8()?;
        Ok(Some((frame.width, frame.height, rgba)))
    }

    /// Pop the next staged demuxed packet produced by [`Self::push_mse_segment`].
    pub fn pop_demuxed_packet(&mut self) -> Option<OwnedPacket> {
        self.demuxed_packets.pop_front()
    }

    /// Start or resume playback across both the hardware audio clock and session clock.
    pub fn play(&self) {
        self.audio_bridge.clock().set_playing(true);
        self.session.play();
    }

    /// Pause playback across both the hardware audio clock and session clock.
    pub fn pause(&self) {
        self.audio_bridge.clock().set_playing(false);
        self.session.pause();
    }

    /// Seek both clocks to `pts_us` and drop stale queued video frames.
    pub fn seek_us(&mut self, pts_us: u64) {
        let pts_i64 = i64::try_from(pts_us).unwrap_or(i64::MAX);
        self.audio_bridge.clock().seek(pts_i64);
        self.session.seek_us(pts_us);
    }

    /// Return the current `AudioHardwareClock` position in microseconds.
    #[must_use]
    pub fn audio_clock_pts_us(&self) -> u64 {
        u64::try_from(self.audio_bridge.clock().current_pts_us().max(0)).unwrap_or(0)
    }

    /// Return the configured audio sample rate in Hz.
    #[must_use]
    pub fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    /// Return the registered `voxr::realtime` stream identifier.
    #[must_use]
    pub fn audio_stream_id(&self) -> StreamId {
        self.audio_stream_id
    }

    /// Return total cumulative bytes pushed via [`Self::push_mse_segment`].
    #[must_use]
    pub fn bytes_ingested(&self) -> usize {
        self.bytes_ingested
    }

    /// Return the furthest buffered media timestamp in microseconds.
    #[must_use]
    pub fn buffered_end_us(&self) -> u64 {
        self.buffered_end_us
    }

    /// Return the known container duration in microseconds, if any.
    #[must_use]
    pub fn duration_us(&self) -> Option<u64> {
        self.duration_us
    }

    /// Return the current [`MediaReadyState`].
    #[must_use]
    pub fn ready_state(&self) -> MediaReadyState {
        self.ready_state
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

    fn collect_demuxed_packets(&mut self) -> DemuxSegmentSummary {
        let mut packets_demuxed = 0usize;
        let mut audio_packets = 0usize;
        let mut video_packets = 0usize;
        let mut max_packet_end_us = self.buffered_end_us;

        if let Some(tracks) = self.demuxer.tracks() {
            for track in tracks {
                if let Some(dur_ticks) = track.duration {
                    let dur_us = ticks_to_us(dur_ticks, track.timebase.num, track.timebase.den);
                    self.duration_us =
                        Some(self.duration_us.map_or(dur_us, |prev| prev.max(dur_us)));
                }
            }
        }

        while let Some(pkt) = self.demuxer.pop_packet() {
            packets_demuxed = packets_demuxed.saturating_add(1);
            let kind = self.track_kind_and_end_us(&pkt, &mut max_packet_end_us);
            match kind {
                Some(TrackKind::Audio) => audio_packets = audio_packets.saturating_add(1),
                Some(TrackKind::Video) => video_packets = video_packets.saturating_add(1),
                _ => {}
            }
            if self.demuxed_packets.len() >= MAX_DEMUXED_PACKETS {
                self.demuxed_packets.pop_front();
            }
            self.demuxed_packets.push_back(pkt);
        }

        self.buffered_end_us = if max_packet_end_us == 0 {
            u64::try_from(self.bytes_ingested)
                .unwrap_or(u64::MAX)
                .saturating_mul(1_000_000)
                / FALLBACK_BYTES_PER_SECOND
        } else {
            max_packet_end_us
        };
        if let Some(dur) = self.duration_us
            && self.buffered_end_us > dur
        {
            self.duration_us = Some(self.buffered_end_us);
        }
        self.update_ready_state();

        DemuxSegmentSummary {
            bytes_ingested: self.bytes_ingested,
            packets_demuxed,
            audio_packets,
            video_packets,
            buffered_end_us: self.buffered_end_us,
            duration_us: self.duration_us,
            ready_state: self.ready_state,
        }
    }

    fn track_kind_and_end_us(&self, pkt: &OwnedPacket, max_end_us: &mut u64) -> Option<TrackKind> {
        let track = self
            .demuxer
            .tracks()?
            .iter()
            .find(|t| t.id == pkt.packet.track_id)?;
        let pts_ticks = u64::try_from(pkt.packet.pts.max(0)).unwrap_or(0);
        let end_ticks = pts_ticks.saturating_add(pkt.packet.duration.unwrap_or(0));
        let end_us = ticks_to_us(end_ticks, track.timebase.num, track.timebase.den);
        if end_us > *max_end_us {
            *max_end_us = end_us;
        }
        Some(track.kind)
    }

    fn update_ready_state(&mut self) {
        if self.buffered_end_us >= ENOUGH_DATA_THRESHOLD_US {
            self.ready_state = MediaReadyState::HaveEnoughData;
        } else if self.buffered_end_us > 0 {
            self.ready_state = MediaReadyState::HaveCurrentData;
        } else if self.bytes_ingested > 0 || self.demuxer.tracks().is_some() {
            self.ready_state = MediaReadyState::HaveMetadata;
        }
    }
}

fn ticks_to_us(ticks: u64, num: u32, den: u32) -> u64 {
    if den == 0 {
        return 0;
    }
    let scaled = u128::from(ticks) * u128::from(num) * 1_000_000u128;
    u64::try_from(scaled / u128::from(den)).unwrap_or(u64::MAX)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::eme::aes128_ctr_apply;
    use crate::video_frame::{ColorMatrix, VideoPixelFormat};

    #[test]
    fn encrypted_mse_segment_rgba_presentation_and_hw_backend() -> Result<(), MediaError> {
        let mut pipeline = LiveMediaPipeline::new(
            StreamingDemuxFormat::FragmentedMp4,
            1024 * 1024,
            48_000,
            2,
            1024,
            8,
        )?;

        let backend = pipeline.active_hw_decode_backend();
        let caps = probe_hw_decode_capabilities();
        assert!(caps.contains(&backend));

        // 16-byte kid = 0x00..0x0f, 16-byte key = 0x10..0x1f in base64url.
        let kid: [u8; 16] = std::array::from_fn(|i| i as u8);
        let key: [u8; 16] = std::array::from_fn(|i| (i + 16) as u8);
        let iv: [u8; 16] = [0xAA; 16];
        let license = br#"{"keys":[{"kty":"oct","kid":"AAECAwQFBgcICQoLDA0ODw","k":"EBESExQVFhcYGRobHB0eHw"}]}"#;

        let mut cdm = ClearKeyCdm::new();
        let session_id = cdm.create_session(b"cenc-init")?;
        assert_eq!(cdm.update_license(&session_id, license)?, 1);
        pipeline.attach_clearkey_cdm(cdm);

        let mut payload = b"\x00\x00\x00\x18ftypisom\x00\x00\x02\x00isomiso2".to_vec();
        aes128_ctr_apply(&key, &iv, &mut payload);
        let summary = pipeline.push_encrypted_mse_segment(&session_id, &kid, &iv, &payload)?;
        assert_eq!(summary.bytes_ingested, payload.len());
        assert!(summary.ready_state >= MediaReadyState::HaveMetadata);

        assert_eq!(pipeline.present_synced_rgba_frame()?, None);
        let frame = VideoPlaneFrame {
            width: 2,
            height: 2,
            pts_us: 0,
            format: VideoPixelFormat::Yuv420p,
            color_matrix: ColorMatrix::Bt601,
            y_plane: vec![235; 4],
            u_plane: vec![128],
            v_plane: vec![128],
        };
        pipeline.push_decoded_video_frame(frame)?;
        let presented = pipeline.present_synced_rgba_frame()?;
        let (w, h, rgba) = presented.expect("due frame must be returned");
        assert_eq!((w, h), (2, 2));
        assert_eq!(rgba, [255; 16]);
        Ok(())
    }
}
