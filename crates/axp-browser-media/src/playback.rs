//! Non-blocking media playback session and hardware decode capability probe.

use std::collections::VecDeque;

use crate::audio::{MAX_TRACK_GAIN, TabAudioTrack, mix_tab_audio_f32};
use crate::clock::AudioMasterClock;
use crate::error::MediaError;
use crate::video_frame::VideoPlaneFrame;

/// Default maximum number of buffered video frames per playback session.
pub const DEFAULT_MAX_VIDEO_QUEUE: usize = 30;
/// Maximum allowed number of buffered video frames per playback session.
pub const MAX_VIDEO_QUEUE: usize = 32;
/// Maximum total queued video plane bytes per playback session (64 MiB).
pub const MAX_VIDEO_QUEUE_BYTES: usize = 64 * 1024 * 1024;

/// Hardware-accelerated video decode backend reported by capability probing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HwDecodeCapability {
    /// Linux VA-API hardware decode.
    VaApi,
    /// macOS VideoToolbox hardware decode.
    VideoToolbox,
    /// Windows Media Foundation hardware decode.
    MediaFoundation,
    /// Software decoding fallback (always available).
    SoftwareFallback,
}

/// Probe available hardware video decode backends via `vidr` without failing or using `unsafe`.
#[must_use]
pub fn probe_hw_decode_capabilities() -> Vec<HwDecodeCapability> {
    let mut caps = Vec::new();
    for info in vidr::probe_hw_backends() {
        if !info.available {
            continue;
        }
        let mapped = match info.backend {
            vidr::HwDecodeBackend::VaApi => HwDecodeCapability::VaApi,
            vidr::HwDecodeBackend::VideoToolbox => HwDecodeCapability::VideoToolbox,
            vidr::HwDecodeBackend::MediaFoundation => HwDecodeCapability::MediaFoundation,
            vidr::HwDecodeBackend::Cpu => HwDecodeCapability::SoftwareFallback,
            _ => continue,
        };
        if !caps.contains(&mapped) {
            caps.push(mapped);
        }
    }
    if !caps.contains(&HwDecodeCapability::SoftwareFallback) {
        caps.push(HwDecodeCapability::SoftwareFallback);
    }
    caps
}

/// Non-blocking playback coordinator pairing an `AudioMasterClock` with a bounded video queue.
#[derive(Debug)]
pub struct MediaPlaybackSession {
    clock: AudioMasterClock,
    video_queue: VecDeque<VideoPlaneFrame>,
    queued_video_bytes: usize,
    max_video_queue: usize,
    muted: bool,
    volume: f32,
}

impl MediaPlaybackSession {
    /// Create a new paused playback session with a bounded video frame queue.
    pub fn new(max_video_queue: usize) -> Result<Self, MediaError> {
        if max_video_queue == 0 {
            return Err(MediaError::InvalidDuration {
                detail: "max_video_queue must be >= 1".to_owned(),
            });
        }
        if max_video_queue > MAX_VIDEO_QUEUE {
            return Err(MediaError::ResourceLimit(format!(
                "max_video_queue {max_video_queue} exceeds maximum {MAX_VIDEO_QUEUE}"
            )));
        }
        Ok(Self {
            clock: AudioMasterClock::new(),
            video_queue: VecDeque::with_capacity(max_video_queue),
            queued_video_bytes: 0,
            max_video_queue,
            muted: false,
            volume: 1.0,
        })
    }

    /// Borrow the session's audio-master clock.
    #[must_use]
    pub fn clock(&self) -> &AudioMasterClock {
        &self.clock
    }

    /// Start or resume playback.
    pub fn play(&self) {
        self.clock.play();
    }

    /// Pause playback.
    pub fn pause(&self) {
        self.clock.pause();
    }

    /// Return `true` when playback is active.
    #[must_use]
    pub fn is_playing(&self) -> bool {
        self.clock.is_playing()
    }

    /// Seek the clock to `pts_us` and drop all queued video frames.
    pub fn seek_us(&mut self, pts_us: u64) {
        self.clock.seek_us(pts_us);
        self.video_queue.clear();
        self.queued_video_bytes = 0;
    }

    /// Mute or unmute session audio output.
    pub fn set_muted(&mut self, muted: bool) {
        self.muted = muted;
    }

    /// Return `true` when session audio output is muted.
    #[must_use]
    pub fn is_muted(&self) -> bool {
        self.muted
    }

    /// Set the session master volume multiplier (`0.0..=MAX_TRACK_GAIN`).
    pub fn set_volume(&mut self, volume: f32) -> Result<(), MediaError> {
        if !volume.is_finite() || !(0.0..=MAX_TRACK_GAIN).contains(&volume) {
            return Err(MediaError::InvalidDuration {
                detail: format!("volume {volume} outside 0.0..={MAX_TRACK_GAIN}"),
            });
        }
        self.volume = volume;
        Ok(())
    }

    /// Return the session master volume multiplier.
    #[must_use]
    pub fn volume(&self) -> f32 {
        self.volume
    }

    /// Return the number of queued video frames awaiting presentation.
    #[must_use]
    pub fn queued_video_frames(&self) -> usize {
        self.video_queue.len()
    }

    /// Return the total plane byte size of queued video frames awaiting presentation.
    #[must_use]
    pub fn queued_video_bytes(&self) -> usize {
        self.queued_video_bytes
    }

    /// Validate and enqueue a decoded video frame without blocking.
    pub fn push_video_frame(&mut self, frame: VideoPlaneFrame) -> Result<(), MediaError> {
        frame.validate_planes()?;
        if self.video_queue.len() >= self.max_video_queue {
            return Err(MediaError::ResourceLimit(format!(
                "video queue reached capacity {}",
                self.max_video_queue
            )));
        }
        let frame_bytes = frame_plane_bytes(&frame);
        let next_bytes = self.queued_video_bytes.saturating_add(frame_bytes);
        if next_bytes > MAX_VIDEO_QUEUE_BYTES {
            return Err(MediaError::ResourceLimit(format!(
                "video queue byte size {next_bytes} exceeds limit {MAX_VIDEO_QUEUE_BYTES}"
            )));
        }
        self.video_queue.push_back(frame);
        self.queued_video_bytes = next_bytes;
        Ok(())
    }

    /// Return the latest queued video frame whose timestamp is `<= clock_pts_us`.
    ///
    /// Stale frames that fall behind a newer due frame are dropped.
    pub fn next_due_video_frame(&mut self, clock_pts_us: u64) -> Option<VideoPlaneFrame> {
        let first = self.video_queue.front()?;
        if first.pts_us > clock_pts_us {
            return None;
        }
        let mut latest = self.video_queue.pop_front()?;
        self.queued_video_bytes = self
            .queued_video_bytes
            .saturating_sub(frame_plane_bytes(&latest));
        while let Some(next) = self.video_queue.front() {
            if next.pts_us > clock_pts_us {
                break;
            }
            if let Some(popped) = self.video_queue.pop_front() {
                self.queued_video_bytes = self
                    .queued_video_bytes
                    .saturating_sub(frame_plane_bytes(&popped));
                latest = popped;
            }
        }
        Some(latest)
    }

    /// Mix per-tab audio tracks through `mix_tab_audio_f32`, applying session mute and volume.
    #[must_use]
    pub fn mix_audio_frame(&self, tracks: &[TabAudioTrack], max_frames: usize) -> Vec<f32> {
        if self.muted || self.volume == 0.0 {
            return vec![0.0_f32; max_frames];
        }
        let mut mixed = mix_tab_audio_f32(tracks, max_frames);
        if (self.volume - 1.0).abs() > f32::EPSILON {
            for sample in &mut mixed {
                *sample = (*sample * self.volume).clamp(-1.0, 1.0);
            }
        }
        mixed
    }
}

fn frame_plane_bytes(frame: &VideoPlaneFrame) -> usize {
    frame
        .y_plane
        .len()
        .saturating_add(frame.u_plane.len())
        .saturating_add(frame.v_plane.len())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::video_frame::{ColorMatrix, VideoPixelFormat};

    fn yuv_frame(pts_us: u64) -> VideoPlaneFrame {
        VideoPlaneFrame {
            width: 2,
            height: 2,
            pts_us,
            format: VideoPixelFormat::Yuv420p,
            color_matrix: ColorMatrix::Bt601,
            y_plane: vec![0; 4],
            u_plane: vec![128; 1],
            v_plane: vec![128; 1],
        }
    }

    #[test]
    fn probes_always_include_software_fallback() {
        let caps = probe_hw_decode_capabilities();
        assert!(caps.contains(&HwDecodeCapability::SoftwareFallback));
    }

    #[test]
    fn drops_stale_video_frames_and_enforces_queue_bound() -> Result<(), MediaError> {
        let mut session = MediaPlaybackSession::new(2)?;
        session.push_video_frame(yuv_frame(10_000))?;
        session.push_video_frame(yuv_frame(20_000))?;
        assert!(matches!(
            session.push_video_frame(yuv_frame(30_000)),
            Err(MediaError::ResourceLimit(_))
        ));

        assert!(session.next_due_video_frame(5_000).is_none());
        let due = session.next_due_video_frame(25_000);
        assert_eq!(due.map(|f| f.pts_us), Some(20_000));
        assert_eq!(session.queued_video_frames(), 0);
        assert_eq!(session.queued_video_bytes(), 0);
        Ok(())
    }

    #[test]
    fn mixes_audio_with_mute_and_volume() -> Result<(), MediaError> {
        let mut session = MediaPlaybackSession::new(DEFAULT_MAX_VIDEO_QUEUE)?;
        let tracks = [TabAudioTrack {
            tab_id: 1,
            gain: 1.0,
            muted: false,
            samples_f32: vec![0.5, -0.5],
        }];

        assert_eq!(session.mix_audio_frame(&tracks, 2), vec![0.5, -0.5]);
        session.set_volume(0.5)?;
        assert_eq!(session.mix_audio_frame(&tracks, 2), vec![0.25, -0.25]);
        session.set_muted(true);
        assert!(session.is_muted());
        assert_eq!(session.mix_audio_frame(&tracks, 2), vec![0.0, 0.0]);
        assert!(matches!(
            session.set_volume(-0.1),
            Err(MediaError::InvalidDuration { .. })
        ));
        Ok(())
    }

    #[test]
    fn seek_clears_queued_frames_and_moves_clock() -> Result<(), MediaError> {
        let mut session = MediaPlaybackSession::new(4)?;
        session.play();
        assert!(session.is_playing());
        session.push_video_frame(yuv_frame(10_000))?;
        session.seek_us(50_000);
        assert_eq!(session.clock().current_pts_us(), 50_000);
        assert_eq!(session.queued_video_frames(), 0);
        session.pause();
        assert!(!session.is_playing());
        Ok(())
    }
}
