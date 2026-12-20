//! Live decoded RGBA video frame attachment for [`CoreRenderer::capture`].

use crate::error::CoreEngineError;

use super::CoreRenderer;

const MAX_VIDEO_FRAME_SLOTS: usize = 16;
const MAX_VIDEO_FRAME_BYTES: usize = 16 * 1024 * 1024;
const MAX_VIDEO_FRAMES_TOTAL_BYTES: usize = 64 * 1024 * 1024;

impl CoreRenderer {
    /// Push a decoded RGBA8 video frame for DOM element `slot` inside `frame_id`.
    ///
    /// Replaces any previously pushed frame for the same slot and advances the frame cursor.
    pub fn push_video_frame(
        &mut self,
        frame_id: u64,
        slot: u32,
        width: u32,
        height: u32,
        rgba: Vec<u8>,
    ) -> Result<(), CoreEngineError> {
        if width == 0 || height == 0 {
            return Err(CoreEngineError::Paint(format!(
                "video frame dimensions must be non-zero, got {width}x{height}"
            )));
        }
        let expected_len = usize::try_from(width)
            .ok()
            .and_then(|w| usize::try_from(height).ok().and_then(|h| w.checked_mul(h)))
            .and_then(|px| px.checked_mul(4))
            .ok_or_else(|| {
                CoreEngineError::Paint(format!("video frame dimensions overflow: {width}x{height}"))
            })?;
        if expected_len > MAX_VIDEO_FRAME_BYTES {
            return Err(CoreEngineError::Paint(format!(
                "video frame size {expected_len} exceeds limit {MAX_VIDEO_FRAME_BYTES}"
            )));
        }
        if rgba.len() != expected_len {
            return Err(CoreEngineError::Paint(format!(
                "video frame RGBA length mismatch: expected {expected_len}, got {}",
                rgba.len()
            )));
        }
        let frame = self
            .frames
            .get_mut(&frame_id)
            .ok_or(CoreEngineError::UnknownFrame(frame_id))?;
        if !frame.video_frames.contains_key(&slot)
            && frame.video_frames.len() >= MAX_VIDEO_FRAME_SLOTS
        {
            return Err(CoreEngineError::Paint(format!(
                "video frame slot limit exceeded: max {MAX_VIDEO_FRAME_SLOTS}"
            )));
        }
        let replaced_bytes = frame
            .video_frames
            .get(&slot)
            .map_or(0, |(_, _, buf)| buf.len());
        let current_bytes: usize = frame
            .video_frames
            .values()
            .map(|(_, _, buf)| buf.len())
            .sum();
        let next_total_bytes = current_bytes
            .saturating_sub(replaced_bytes)
            .checked_add(rgba.len())
            .ok_or_else(|| {
                CoreEngineError::Paint("video frame total byte budget overflow".to_owned())
            })?;
        if next_total_bytes > MAX_VIDEO_FRAMES_TOTAL_BYTES {
            return Err(CoreEngineError::Paint(format!(
                "video frame total byte budget exceeded: {next_total_bytes} > {MAX_VIDEO_FRAMES_TOTAL_BYTES}"
            )));
        }
        frame.video_frames.insert(slot, (width, height, rgba));
        frame.mutation_seq = frame.mutation_seq.saturating_add(1);
        frame.cursor = frame.cursor.saturating_add(1);
        Ok(())
    }
}
