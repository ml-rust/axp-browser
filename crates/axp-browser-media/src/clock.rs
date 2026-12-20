//! Audio-master playback clock for A/V synchronization.

use std::sync::Mutex;

use crate::audio::{MAX_SAMPLE_RATE, MIN_SAMPLE_RATE};
use crate::error::MediaError;

/// Minimum supported playback speed multiplier.
pub const MIN_PLAYBACK_RATE: f64 = 0.25;
/// Maximum supported playback speed multiplier.
pub const MAX_PLAYBACK_RATE: f64 = 4.0;

#[derive(Debug, Clone, Copy)]
struct ClockState {
    playing: bool,
    pts_us: u64,
    frac_us: f64,
    rate: f64,
}

impl Default for ClockState {
    fn default() -> Self {
        Self {
            playing: false,
            pts_us: 0,
            frac_us: 0.0,
            rate: 1.0,
        }
    }
}

/// Thread-safe playback clock driven by consumed audio sample counts.
#[derive(Debug, Default)]
pub struct AudioMasterClock {
    state: Mutex<ClockState>,
}

impl AudioMasterClock {
    /// Create a paused clock at timestamp `0` with playback rate `1.0`.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Start or resume clock progression.
    pub fn play(&self) {
        self.lock_state().playing = true;
    }

    /// Pause clock progression while keeping the current timestamp.
    pub fn pause(&self) {
        self.lock_state().playing = false;
    }

    /// Return `true` when the clock is playing.
    #[must_use]
    pub fn is_playing(&self) -> bool {
        self.lock_state().playing
    }

    /// Jump the clock to `pts_us` and clear fractional accumulation.
    pub fn seek_us(&self, pts_us: u64) {
        let mut state = self.lock_state();
        state.pts_us = pts_us;
        state.frac_us = 0.0;
    }

    /// Set the playback rate multiplier. Requires a finite value in `0.25..=4.0`.
    pub fn set_rate(&self, rate: f64) -> Result<(), MediaError> {
        if !rate.is_finite() || !(MIN_PLAYBACK_RATE..=MAX_PLAYBACK_RATE).contains(&rate) {
            return Err(MediaError::InvalidDuration {
                detail: format!(
                    "playback rate {rate} outside {MIN_PLAYBACK_RATE}..={MAX_PLAYBACK_RATE}"
                ),
            });
        }
        self.lock_state().rate = rate;
        Ok(())
    }

    /// Return the current playback rate multiplier.
    #[must_use]
    pub fn rate(&self) -> f64 {
        self.lock_state().rate
    }

    /// Advance the clock by `sample_count` frames at `sample_rate` Hz when playing.
    ///
    /// Returns the updated presentation timestamp in microseconds.
    pub fn advance_samples(&self, sample_count: u64, sample_rate: u32) -> Result<u64, MediaError> {
        if !(MIN_SAMPLE_RATE..=MAX_SAMPLE_RATE).contains(&sample_rate) {
            return Err(MediaError::InvalidSampleRate { sample_rate });
        }
        let mut state = self.lock_state();
        if !state.playing || sample_count == 0 {
            return Ok(state.pts_us);
        }

        let delta_us = (sample_count as f64) * 1_000_000.0 * state.rate / f64::from(sample_rate);
        let total_us = state.frac_us + delta_us;
        let whole_us = total_us.floor();
        if whole_us.is_finite() && whole_us >= 0.0 {
            let add = whole_us as u64;
            state.pts_us = state.pts_us.saturating_add(add);
            state.frac_us = total_us - whole_us;
        }
        Ok(state.pts_us)
    }

    /// Return the current presentation timestamp in microseconds.
    #[must_use]
    pub fn current_pts_us(&self) -> u64 {
        self.lock_state().pts_us
    }

    /// Return `video_pts_us - current_pts_us()` in microseconds, clamped to `i64`.
    ///
    /// Positive values mean video is ahead of audio; negative values mean video is late.
    #[must_use]
    pub fn av_drift_us(&self, video_pts_us: u64) -> i64 {
        let audio_pts_us = self.current_pts_us();
        let diff = i128::from(video_pts_us) - i128::from(audio_pts_us);
        diff.clamp(i128::from(i64::MIN), i128::from(i64::MAX)) as i64
    }

    fn lock_state(&self) -> std::sync::MutexGuard<'_, ClockState> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn advances_only_when_playing_and_respects_rate() -> Result<(), MediaError> {
        let clock = AudioMasterClock::new();
        assert!(!clock.is_playing());
        assert_eq!(clock.advance_samples(480, 48_000)?, 0);

        clock.play();
        assert!(clock.is_playing());
        assert_eq!(clock.advance_samples(480, 48_000)?, 10_000);

        clock.set_rate(2.0)?;
        assert_eq!(clock.rate(), 2.0);
        assert_eq!(clock.advance_samples(480, 48_000)?, 30_000);

        clock.pause();
        assert!(!clock.is_playing());
        assert_eq!(clock.advance_samples(480, 48_000)?, 30_000);

        clock.seek_us(5_000);
        assert_eq!(clock.current_pts_us(), 5_000);
        Ok(())
    }

    #[test]
    fn accumulates_fractional_microseconds_and_reports_drift() -> Result<(), MediaError> {
        let clock = AudioMasterClock::new();
        clock.play();
        for _ in 0..441 {
            let _ = clock.advance_samples(100, 44_100)?;
        }
        assert_eq!(clock.current_pts_us(), 1_000_000);
        assert_eq!(clock.av_drift_us(1_016_666), 16_666);
        assert_eq!(clock.av_drift_us(990_000), -10_000);
        assert_eq!(clock.av_drift_us(u64::MAX), i64::MAX);
        Ok(())
    }

    #[test]
    fn rejects_invalid_rates_and_sample_rates() {
        let clock = AudioMasterClock::new();
        assert!(matches!(
            clock.set_rate(f64::NAN),
            Err(MediaError::InvalidDuration { .. })
        ));
        assert!(matches!(
            clock.set_rate(0.1),
            Err(MediaError::InvalidDuration { .. })
        ));
        assert!(matches!(
            clock.set_rate(4.5),
            Err(MediaError::InvalidDuration { .. })
        ));
        assert_eq!(
            clock.advance_samples(100, 4_000),
            Err(MediaError::InvalidSampleRate { sample_rate: 4_000 })
        );
    }
}
