//! Hardware video probe, HDR tone-mapping, and lock-free real-time audio bridge.

use std::sync::Arc;

use vidr::{HdrParams, HwBackendInfo, ToneMapOperator, probe_hw_backends, tone_map_scalar};
use voxr::realtime::{
    AudioHardwareClock, AudioMixer, AudioRingConsumer, AudioRingProducer, StreamId, audio_ring,
};

use crate::error::MediaError;

/// Probe cross-OS hardware video decode backends through `vidr`.
#[must_use]
pub fn probe_vidr_hw_backends() -> Vec<HwBackendInfo> {
    probe_hw_backends()
}

/// Apply scalar HDR-to-SDR tone mapping through `vidr::color::tone_map_scalar`.
#[must_use]
pub fn tone_map_hdr_scalar(sample: f32, op: ToneMapOperator, params: HdrParams) -> f32 {
    tone_map_scalar(sample, op, params)
}

/// Allocate a lock-free SPSC `f32` audio ring buffer backed by `voxr::realtime`.
pub fn create_audio_ring(
    capacity_samples: usize,
) -> Result<(AudioRingProducer, AudioRingConsumer), MediaError> {
    audio_ring(capacity_samples).map_err(|err| MediaError::ResourceLimit(err.to_string()))
}

/// Real-time audio playback bridge combining `voxr::realtime`'s seqlock hardware
/// clock and zero-allocation multi-stream mixer.
pub struct RealtimeAudioBridge {
    clock: Arc<AudioHardwareClock>,
    mixer: AudioMixer,
}

impl RealtimeAudioBridge {
    /// Construct a new paused real-time audio bridge with pre-allocated mixer scratch buffers.
    pub fn new(
        sample_rate: u32,
        channels: u16,
        max_frames: usize,
        max_streams: usize,
    ) -> Result<Self, MediaError> {
        let clock = Arc::new(
            AudioHardwareClock::new(sample_rate)
                .map_err(|_| MediaError::InvalidSampleRate { sample_rate })?,
        );
        let mixer = AudioMixer::new(channels, max_frames, max_streams)
            .map_err(|err| MediaError::ResourceLimit(err.to_string()))?;
        Ok(Self { clock, mixer })
    }

    /// Borrow the underlying seqlock [`AudioHardwareClock`].
    #[must_use]
    pub fn clock(&self) -> &AudioHardwareClock {
        &self.clock
    }

    /// Return a shared handle to the underlying seqlock [`AudioHardwareClock`].
    #[must_use]
    pub fn shared_clock(&self) -> Arc<AudioHardwareClock> {
        Arc::clone(&self.clock)
    }

    /// Register a lock-free stream consumer with linear `gain`.
    pub fn add_stream(
        &mut self,
        consumer: AudioRingConsumer,
        gain: f32,
    ) -> Result<StreamId, MediaError> {
        self.mixer
            .add_stream(consumer, gain)
            .map_err(|err| MediaError::ResourceLimit(err.to_string()))
    }

    /// Remove a registered stream by identifier.
    pub fn remove_stream(&mut self, id: StreamId) -> bool {
        self.mixer.remove_stream(id)
    }

    /// Mix all active streams into `out` without allocating and advance the clock.
    pub fn mix_and_advance(&mut self, out: &mut [f32]) -> usize {
        let written = self.mixer.mix_into(out);
        let channels = usize::from(self.mixer.channels()).max(1);
        let frames = u64::try_from(written / channels).unwrap_or(0);
        self.clock.advance(frames);
        written
    }
}
