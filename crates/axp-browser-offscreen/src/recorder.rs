//! Streaming disk-backed session recorder with FPS capping and bounded frame queue backpressure.

use std::collections::VecDeque;
use std::fs::File;
use std::io::Write;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::error::OffscreenError;

/// Default recording frame rate when callers pass `0`.
pub const DEFAULT_RECORD_FPS: u8 = 15;
/// Hard maximum recording frame rate in frames per second.
pub const MAX_RECORD_FPS: u8 = 30;
/// Hard maximum recording duration in seconds.
pub const MAX_RECORD_DURATION_SECS: u32 = 300;
/// Maximum number of encoded frame chunks held in the bounded backpressure queue.
pub const MAX_QUEUED_FRAMES: usize = 8;

/// Finalized recording artifact metadata returned by [`SessionRecorder::stop`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecordingArtifact {
    /// Recording session identifier.
    pub recording_id: String,
    /// Path to the finalized recording file on disk.
    pub path: PathBuf,
    /// Total bytes written to disk.
    pub byte_len: u64,
    /// Number of frame chunks persisted to disk.
    pub frame_count: u64,
    /// Number of frame chunks dropped due to queue backpressure.
    pub dropped_frames: u64,
    /// Lowercase hex SHA-256 digest over the persisted file bytes.
    pub sha256_hex: String,
}

struct ActiveRecording {
    recording_id: String,
    path: PathBuf,
    file: File,
    hasher: Sha256,
    fps: u8,
    max_duration_secs: u32,
    byte_len: u64,
    frame_count: u64,
    dropped_frames: u64,
    queue: VecDeque<Vec<u8>>,
}

/// Bounded streaming recorder that writes encoded frame chunks straight to disk.
#[derive(Default)]
pub struct SessionRecorder {
    next_id: u64,
    active: Option<ActiveRecording>,
}

impl SessionRecorder {
    /// Create an idle [`SessionRecorder`].
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Return `true` when a recording session is currently active.
    #[must_use]
    pub fn is_active(&self) -> bool {
        self.active.is_some()
    }

    /// Return the active recording session identifier, if any.
    #[must_use]
    pub fn active_id(&self) -> Option<&str> {
        self.active.as_ref().map(|r| r.recording_id.as_str())
    }

    /// Return the clamped effective FPS for the active recording, if any.
    #[must_use]
    pub fn active_fps(&self) -> Option<u8> {
        self.active.as_ref().map(|r| r.fps)
    }

    /// Return the clamped effective maximum duration (seconds) for the active recording, if any.
    #[must_use]
    pub fn active_max_duration_secs(&self) -> Option<u32> {
        self.active.as_ref().map(|r| r.max_duration_secs)
    }

    /// Return the number of frames dropped due to queue backpressure in the active recording.
    #[must_use]
    pub fn dropped_frames(&self) -> u64 {
        self.active.as_ref().map_or(0, |r| r.dropped_frames)
    }

    /// Return the number of queued (unflushed) frame chunks in the active recording.
    #[must_use]
    pub fn queued_frames(&self) -> usize {
        self.active.as_ref().map_or(0, |r| r.queue.len())
    }

    /// Start a new disk-backed recording session writing to `output_path`.
    ///
    /// Caps `fps` to [`MAX_RECORD_FPS`] (defaulting `0` to [`DEFAULT_RECORD_FPS`])
    /// and `max_duration_secs` to [`MAX_RECORD_DURATION_SECS`].
    pub fn start(
        &mut self,
        output_path: PathBuf,
        fps: u8,
        max_duration_secs: u32,
    ) -> Result<String, OffscreenError> {
        if let Some(existing) = &self.active {
            return Err(OffscreenError::RecordingActive(
                existing.recording_id.clone(),
            ));
        }
        let clamped_fps = if fps == 0 {
            DEFAULT_RECORD_FPS
        } else {
            fps.min(MAX_RECORD_FPS)
        };
        let clamped_duration = max_duration_secs.clamp(1, MAX_RECORD_DURATION_SECS);
        let file = File::create(&output_path)?;
        self.next_id = self.next_id.saturating_add(1);
        let recording_id = format!("rec-{}", self.next_id);

        self.active = Some(ActiveRecording {
            recording_id: recording_id.clone(),
            path: output_path,
            file,
            hasher: Sha256::new(),
            fps: clamped_fps,
            max_duration_secs: clamped_duration,
            byte_len: 0,
            frame_count: 0,
            dropped_frames: 0,
            queue: VecDeque::with_capacity(MAX_QUEUED_FRAMES),
        });
        Ok(recording_id)
    }

    /// Enqueue an encoded frame chunk into the bounded backpressure queue.
    ///
    /// Returns `true` if queued, or `false` if dropped because [`MAX_QUEUED_FRAMES`] is full.
    pub fn enqueue_frame(&mut self, encoded_chunk: Vec<u8>) -> Result<bool, OffscreenError> {
        let rec = self
            .active
            .as_mut()
            .ok_or_else(|| OffscreenError::RecordingNotFound("none".to_owned()))?;
        if rec.queue.len() >= MAX_QUEUED_FRAMES {
            rec.dropped_frames = rec.dropped_frames.saturating_add(1);
            return Ok(false);
        }
        rec.queue.push_back(encoded_chunk);
        Ok(true)
    }

    /// Flush all queued encoded frame chunks to disk and update the running SHA-256 digest.
    pub fn flush_pending(&mut self) -> Result<u64, OffscreenError> {
        let rec = self
            .active
            .as_mut()
            .ok_or_else(|| OffscreenError::RecordingNotFound("none".to_owned()))?;
        let mut flushed = 0u64;
        while let Some(chunk) = rec.queue.pop_front() {
            let chunk_len = u32::try_from(chunk.len()).map_err(|_| {
                OffscreenError::BudgetExceeded("recording frame chunk exceeds u32".to_owned())
            })?;
            let header = chunk_len.to_be_bytes();
            rec.file.write_all(&header)?;
            rec.file.write_all(&chunk)?;
            rec.hasher.update(header);
            rec.hasher.update(&chunk);
            rec.byte_len = rec
                .byte_len
                .saturating_add(4)
                .saturating_add(u64::from(chunk_len));
            rec.frame_count = rec.frame_count.saturating_add(1);
            flushed = flushed.saturating_add(1);
        }
        Ok(flushed)
    }

    /// Enqueue a chunk and immediately flush all pending chunks to disk.
    pub fn record_frame(&mut self, encoded_chunk: Vec<u8>) -> Result<(), OffscreenError> {
        let _ = self.enqueue_frame(encoded_chunk)?;
        let _ = self.flush_pending()?;
        Ok(())
    }

    /// Finalize the active recording matching `recording_id`, flush pending chunks,
    /// sync to disk, and return its [`RecordingArtifact`] descriptor.
    pub fn stop(&mut self, recording_id: &str) -> Result<RecordingArtifact, OffscreenError> {
        let matches = self
            .active
            .as_ref()
            .is_some_and(|rec| rec.recording_id == recording_id);
        if !matches {
            return Err(OffscreenError::RecordingNotFound(recording_id.to_owned()));
        }
        let _ = self.flush_pending()?;
        let mut rec = self
            .active
            .take()
            .ok_or_else(|| OffscreenError::RecordingNotFound(recording_id.to_owned()))?;
        rec.file.flush()?;
        rec.file.sync_all()?;
        let digest = rec.hasher.finalize();
        Ok(RecordingArtifact {
            recording_id: rec.recording_id,
            path: rec.path,
            byte_len: rec.byte_len,
            frame_count: rec.frame_count,
            dropped_frames: rec.dropped_frames,
            sha256_hex: to_hex_lower(&digest),
        })
    }
}

pub(crate) fn to_hex_lower(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0F) as usize] as char);
    }
    out
}
