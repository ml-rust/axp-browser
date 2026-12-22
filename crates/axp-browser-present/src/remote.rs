//! Remote multimodal stream negotiation and mandatory pre-encode redaction.

use std::collections::VecDeque;
use std::sync::Mutex;

use serde::{Deserialize, Serialize};

use crate::capture::validate_canvas_budget;
use crate::error::PresentError;
use crate::masking::{SensitiveRect, mask_rgba_for_agent};
use crate::sideband_protocol::{SidebandFrameMeta, ViewerInputEvent};

/// Multimodal tracks negotiated for a remote browser session.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModalitySet {
    /// Semantic AXP tree and observation stream.
    pub semantic: bool,
    /// On-demand static image snapshots.
    pub image: bool,
    /// Live video frame stream.
    pub video: bool,
    /// Audio track.
    pub audio: bool,
    /// Interactive input and lifecycle events.
    pub events: bool,
}

impl Default for ModalitySet {
    fn default() -> Self {
        Self {
            semantic: true,
            image: false,
            video: false,
            audio: false,
            events: false,
        }
    }
}

impl ModalitySet {
    /// Return `true` when any visual track (`image` or `video`) is enabled.
    #[must_use]
    pub const fn has_visual(&self) -> bool {
        self.image || self.video
    }
}

/// Negotiation payload describing tracks, FPS ceiling, and optional codecs.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StreamNegotiation {
    /// Session identifier associated with the remote stream.
    pub session_id: String,
    /// Requested or accepted modalities.
    pub modalities: ModalitySet,
    /// Maximum frame rate for visual streaming.
    pub max_fps: u32,
    /// Whether the sender may drop to `0` FPS on static frames.
    pub adaptive_fps: bool,
    /// Optional negotiated audio codec identifier.
    pub audio_codec: Option<String>,
    /// Optional negotiated video codec identifier.
    pub video_codec: Option<String>,
}

/// Frame packet guaranteed to have passed mandatory pre-encode redaction.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RedactedFramePacket {
    meta: SidebandFrameMeta,
    rgba: Vec<u8>,
    redaction_applied: bool,
}

impl RedactedFramePacket {
    /// Return frame metadata describing dimensions, damage, and byte length.
    #[must_use]
    pub const fn meta(&self) -> &SidebandFrameMeta {
        &self.meta
    }

    /// Return the redacted RGBA8 pixel buffer ready for encoding or transport.
    #[must_use]
    pub fn rgba(&self) -> &[u8] {
        &self.rgba
    }

    /// Consume the packet and return its `(meta, rgba)` parts.
    #[must_use]
    pub fn into_parts(self) -> (SidebandFrameMeta, Vec<u8>) {
        (self.meta, self.rgba)
    }

    /// Return `true` if mandatory pre-encode redaction was applied.
    #[must_use]
    pub const fn is_redacted(&self) -> bool {
        self.redaction_applied
    }
}

/// Validate dimensions and buffer length, apply [`mask_rgba_for_agent`], and
/// construct a [`RedactedFramePacket`].
pub fn build_redacted_frame_packet(
    meta: SidebandFrameMeta,
    mut rgba: Vec<u8>,
    sensitive_rects: &[SensitiveRect],
) -> Result<RedactedFramePacket, PresentError> {
    let expected_u64 = validate_canvas_budget(meta.width, meta.height)?;
    let expected =
        usize::try_from(expected_u64).map_err(|_| PresentError::CanvasBudgetExceeded {
            width: meta.width,
            height: meta.height,
            bytes: expected_u64,
            reason: "RGBA byte size overflows usize",
        })?;
    if meta.byte_len != expected_u64 {
        return Err(PresentError::InvalidBufferSize {
            expected,
            actual: usize::try_from(meta.byte_len).unwrap_or(usize::MAX),
        });
    }
    if rgba.len() != expected {
        return Err(PresentError::InvalidBufferSize {
            expected,
            actual: rgba.len(),
        });
    }
    mask_rgba_for_agent(meta.width, meta.height, &mut rgba, sensitive_rects)?;
    Ok(RedactedFramePacket {
        meta,
        rgba,
        redaction_applied: true,
    })
}

/// Transport contract for remote multimodal browser streams.
pub trait RemoteStreamTransport: Send + Sync {
    /// Negotiate session modalities, frame rate, and codecs.
    fn negotiate(&self, req: &StreamNegotiation) -> Result<StreamNegotiation, PresentError>;

    /// Transmit a pre-redacted frame packet to the remote consumer.
    fn send_redacted_frame(&self, packet: RedactedFramePacket) -> Result<(), PresentError>;

    /// Poll the next viewer input event if available.
    fn recv_input(&self) -> Result<Option<ViewerInputEvent>, PresentError>;

    /// Close the transport and reject subsequent sends.
    fn close(&self) -> Result<(), PresentError>;
}

#[derive(Debug)]
struct LoopbackState {
    closed: bool,
    negotiated: Option<StreamNegotiation>,
    frames: VecDeque<RedactedFramePacket>,
    inputs: VecDeque<ViewerInputEvent>,
}

/// In-memory bounded implementation of [`RemoteStreamTransport`] for tests and local loopback.
#[derive(Debug)]
pub struct LoopbackStreamTransport {
    max_queued_frames: usize,
    state: Mutex<LoopbackState>,
}

impl LoopbackStreamTransport {
    /// Create a loopback transport retaining at most `max_queued_frames` frames.
    #[must_use]
    pub fn new(max_queued_frames: usize) -> Self {
        Self {
            max_queued_frames: max_queued_frames.max(1),
            state: Mutex::new(LoopbackState {
                closed: false,
                negotiated: None,
                frames: VecDeque::new(),
                inputs: VecDeque::new(),
            }),
        }
    }

    /// Push a simulated viewer input event into the bounded inbound queue.
    ///
    /// Drops the oldest queued event when the queue exceeds 64 events.
    pub fn push_input(&self, event: ViewerInputEvent) -> Result<(), PresentError> {
        const MAX_QUEUED_INPUTS: usize = 64;
        let mut state = self
            .state
            .lock()
            .map_err(|_| PresentError::Io("loopback lock poisoned".to_owned()))?;
        if state.closed {
            return Err(PresentError::RemoteClosed);
        }
        if state.inputs.len() >= MAX_QUEUED_INPUTS {
            state.inputs.pop_front();
        }
        state.inputs.push_back(event);
        Ok(())
    }

    /// Pop the oldest queued redacted frame packet.
    pub fn pop_frame(&self) -> Result<Option<RedactedFramePacket>, PresentError> {
        let mut state = self
            .state
            .lock()
            .map_err(|_| PresentError::Io("loopback lock poisoned".to_owned()))?;
        Ok(state.frames.pop_front())
    }
}

impl RemoteStreamTransport for LoopbackStreamTransport {
    fn negotiate(&self, req: &StreamNegotiation) -> Result<StreamNegotiation, PresentError> {
        let mut state = self
            .state
            .lock()
            .map_err(|_| PresentError::Io("loopback lock poisoned".to_owned()))?;
        if state.closed {
            return Err(PresentError::RemoteClosed);
        }
        let accepted = StreamNegotiation {
            session_id: req.session_id.clone(),
            modalities: req.modalities,
            max_fps: req.max_fps.max(1),
            adaptive_fps: req.adaptive_fps,
            audio_codec: req.audio_codec.clone(),
            video_codec: req.video_codec.clone(),
        };
        state.negotiated = Some(accepted.clone());
        Ok(accepted)
    }

    fn send_redacted_frame(&self, packet: RedactedFramePacket) -> Result<(), PresentError> {
        if !packet.is_redacted() {
            return Err(PresentError::RedactionRequired);
        }
        let mut state = self
            .state
            .lock()
            .map_err(|_| PresentError::Io("loopback lock poisoned".to_owned()))?;
        if state.closed {
            return Err(PresentError::RemoteClosed);
        }
        if state.frames.len() >= self.max_queued_frames {
            state.frames.pop_front();
        }
        state.frames.push_back(packet);
        Ok(())
    }

    fn recv_input(&self) -> Result<Option<ViewerInputEvent>, PresentError> {
        let mut state = self
            .state
            .lock()
            .map_err(|_| PresentError::Io("loopback lock poisoned".to_owned()))?;
        if state.closed {
            return Err(PresentError::RemoteClosed);
        }
        Ok(state.inputs.pop_front())
    }

    fn close(&self) -> Result<(), PresentError> {
        let mut state = self
            .state
            .lock()
            .map_err(|_| PresentError::Io("loopback lock poisoned".to_owned()))?;
        state.closed = true;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::masking::SensitiveReason;
    use crate::surface::DamageRect;

    fn sample_meta(frame_id: u64, width: u32, height: u32) -> SidebandFrameMeta {
        SidebandFrameMeta {
            frame_id,
            viewport_revision: 1,
            width,
            height,
            damage: DamageRect {
                x: 0,
                y: 0,
                width,
                height,
            },
            byte_len: u64::from(width) * u64::from(height) * 4,
            devtools: None,
        }
    }

    #[test]
    fn default_modality_set_is_semantic_only() {
        let mods = ModalitySet::default();
        assert!(mods.semantic);
        assert!(!mods.has_visual());
        assert!(!mods.audio);
        assert!(!mods.events);
    }

    #[test]
    fn builds_redacted_packet_and_masks_sensitive_pixels() -> Result<(), PresentError> {
        let meta = sample_meta(1, 2, 2);
        let rgba = vec![0xFFu8; 2 * 2 * 4];
        let sensitive = [SensitiveRect {
            rect: DamageRect {
                x: 0,
                y: 0,
                width: 1,
                height: 1,
            },
            reason: SensitiveReason::PasswordInput,
        }];
        let packet = build_redacted_frame_packet(meta, rgba, &sensitive)?;
        assert!(packet.is_redacted());
        assert_eq!(&packet.rgba()[..4], &[0x18, 0x18, 0x18, 0xFF]);
        assert_eq!(&packet.rgba()[4..8], &[0xFF, 0xFF, 0xFF, 0xFF]);
        Ok(())
    }

    #[test]
    fn loopback_negotiates_bounds_queue_roundtrips_input_and_closes() -> Result<(), PresentError> {
        let transport = LoopbackStreamTransport::new(1);
        let req = StreamNegotiation {
            session_id: "sess-1".to_owned(),
            modalities: ModalitySet {
                semantic: true,
                image: true,
                video: true,
                audio: false,
                events: true,
            },
            max_fps: 30,
            adaptive_fps: true,
            audio_codec: None,
            video_codec: Some("av1".to_owned()),
        };
        assert_eq!(transport.negotiate(&req)?, req);

        let p1 = build_redacted_frame_packet(sample_meta(1, 1, 1), vec![1, 2, 3, 255], &[])?;
        let p2 = build_redacted_frame_packet(sample_meta(2, 1, 1), vec![4, 5, 6, 255], &[])?;
        transport.send_redacted_frame(p1)?;
        transport.send_redacted_frame(p2.clone())?;
        assert_eq!(transport.pop_frame()?, Some(p2));
        assert_eq!(transport.pop_frame()?, None);

        let evt = ViewerInputEvent::AckFrame { frame_id: 2 };
        transport.push_input(evt.clone())?;
        assert_eq!(transport.recv_input()?, Some(evt));
        assert_eq!(transport.recv_input()?, None);

        transport.close()?;
        let p3 = build_redacted_frame_packet(sample_meta(3, 1, 1), vec![7, 8, 9, 255], &[])?;
        assert_eq!(
            transport.send_redacted_frame(p3),
            Err(PresentError::RemoteClosed)
        );
        assert_eq!(transport.recv_input(), Err(PresentError::RemoteClosed));
        Ok(())
    }
}
