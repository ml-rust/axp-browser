//! Sans-I/O WebRTC remote stream transport backed by `rtcr::RtcSession`.

use std::collections::VecDeque;
use std::net::SocketAddr;
use std::sync::Mutex;
use std::time::Instant;

pub use rtcr::MediaTrackKind;
use rtcr::{
    CandidateType, EncodedMediaPacket, IceCandidate, IceRole, IncomingPacket, PacketRoute,
    RtcOutput, RtcSession, SRTP_MASTER_KEY_LEN, SRTP_MASTER_SALT_LEN, SessionConfig,
    SessionDescription, SessionState,
};

use crate::error::PresentError;
use crate::remote::{RedactedFramePacket, RemoteStreamTransport, StreamNegotiation};
use crate::sideband_protocol::{SidebandFrameMeta, ViewerInputEvent};

/// Default RTP payload type for browser video frames over WebRTC.
pub const DEFAULT_VIDEO_PAYLOAD_TYPE: u8 = 96;
/// Default RTP payload type for browser audio frames over WebRTC.
pub const DEFAULT_AUDIO_PAYLOAD_TYPE: u8 = 111;
/// Default SCTP stream identifier carrying JSON control and input messages.
pub const DEFAULT_CONTROL_STREAM_ID: u16 = 0;

const MAX_QUEUE_LEN: usize = 256;
const MAX_INBOUND_DATAGRAM_BYTES: usize = 65_535;
const MAX_FRAME_PAYLOAD_BYTES: usize = 16 * 1024 * 1024;

/// Configuration for creating a [`WebRtcStreamTransport`].
#[derive(Clone)]
pub struct WebRtcStreamConfig {
    /// Local ICE role (controlling for offerer, controlled for answerer).
    pub role: IceRole,
    /// Local ICE username fragment.
    pub ice_ufrag: String,
    /// Local ICE password.
    pub ice_pwd: String,
    /// Local host candidate address for ICE nomination.
    pub local_addr: SocketAddr,
    /// Random tie-breaker for ICE role conflicts.
    pub tie_breaker: u64,
    /// Local SCTP port.
    pub sctp_port: u16,
    /// Local SCTP verification tag.
    pub sctp_tag: u32,
    /// Initial SCTP transmission sequence number.
    pub sctp_initial_tsn: u32,
    /// Outbound SRTP master key.
    pub srtp_local_key: [u8; SRTP_MASTER_KEY_LEN],
    /// Outbound SRTP master salt.
    pub srtp_local_salt: [u8; SRTP_MASTER_SALT_LEN],
    /// Inbound SRTP master key.
    pub srtp_remote_key: [u8; SRTP_MASTER_KEY_LEN],
    /// Inbound SRTP master salt.
    pub srtp_remote_salt: [u8; SRTP_MASTER_SALT_LEN],
    /// RTP SSRC assigned to outbound frame packets.
    pub video_ssrc: u32,
}

impl std::fmt::Debug for WebRtcStreamConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WebRtcStreamConfig")
            .field("role", &self.role)
            .field("ice_ufrag", &self.ice_ufrag)
            .field("ice_pwd", &"[REDACTED]")
            .field("local_addr", &self.local_addr)
            .field("tie_breaker", &self.tie_breaker)
            .field("sctp_port", &self.sctp_port)
            .field("sctp_tag", &self.sctp_tag)
            .field("sctp_initial_tsn", &self.sctp_initial_tsn)
            .field("srtp_local_key", &"[REDACTED]")
            .field("srtp_local_salt", &"[REDACTED]")
            .field("srtp_remote_key", &"[REDACTED]")
            .field("srtp_remote_salt", &"[REDACTED]")
            .field("video_ssrc", &self.video_ssrc)
            .finish()
    }
}

impl WebRtcStreamConfig {
    /// Convert into an `rtcr::SessionConfig`.
    #[must_use]
    pub fn into_session_config(self) -> SessionConfig {
        SessionConfig {
            role: self.role,
            ice_ufrag: self.ice_ufrag,
            ice_pwd: self.ice_pwd,
            tie_breaker: self.tie_breaker,
            sctp_port: self.sctp_port,
            sctp_tag: self.sctp_tag,
            sctp_initial_tsn: self.sctp_initial_tsn,
            srtp_local_key: self.srtp_local_key,
            srtp_local_salt: self.srtp_local_salt,
            srtp_remote_key: self.srtp_remote_key,
            srtp_remote_salt: self.srtp_remote_salt,
            audio_payload_type: DEFAULT_AUDIO_PAYLOAD_TYPE,
            video_payload_type: DEFAULT_VIDEO_PAYLOAD_TYPE,
        }
    }
}

/// Raw UDP datagram emitted by [`WebRtcStreamTransport::drain_outbound`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WebRtcDatagram {
    /// Source socket address.
    pub local: SocketAddr,
    /// Destination socket address.
    pub remote: SocketAddr,
    /// Wire bytes (STUN, DTLS-framed SCTP, or SRTP).
    pub payload: Vec<u8>,
}

struct WebRtcInner {
    session: RtcSession,
    local_sdp: String,
    video_ssrc: u32,
    audio_ssrc: u32,
    next_video_seq: u16,
    next_video_timestamp: u32,
    next_audio_seq: u16,
    next_audio_timestamp: u32,
    closed: bool,
    negotiated: Option<StreamNegotiation>,
    outbound_datagrams: VecDeque<WebRtcDatagram>,
    received_media: VecDeque<(MediaTrackKind, Vec<u8>)>,
    received_inputs: VecDeque<ViewerInputEvent>,
    control_messages: VecDeque<String>,
}

/// Sans-I/O WebRTC implementation of [`RemoteStreamTransport`] backed by `rtcr`.
pub struct WebRtcStreamTransport {
    inner: Mutex<WebRtcInner>,
}

impl WebRtcStreamTransport {
    /// Create a new WebRTC stream transport and register its local host ICE candidate.
    #[must_use]
    pub fn new(config: WebRtcStreamConfig) -> Self {
        let local_addr = config.local_addr;
        let ice_ufrag = config.ice_ufrag.clone();
        let ice_pwd = config.ice_pwd.clone();
        let video_ssrc = config.video_ssrc;
        let session_id = config.tie_breaker;
        let mut session = RtcSession::new(config.into_session_config());

        let candidate = IceCandidate {
            foundation: "1".to_owned(),
            component: 1,
            transport: "udp".to_owned(),
            priority: 2_130_706_431,
            address: local_addr.ip(),
            port: local_addr.port(),
            typ: CandidateType::Host,
            related_address: None,
            related_port: None,
        };
        session.add_local_candidate(candidate.clone());

        let mut sdp = SessionDescription::new(session_id);
        sdp.ice_ufrag = Some(ice_ufrag);
        sdp.ice_pwd = Some(ice_pwd);
        let mut video_media = rtcr::MediaDescription::new(
            rtcr::MediaKind::Video,
            local_addr.port(),
            "UDP/TLS/RTP/SAVPF",
        );
        video_media
            .formats
            .push(DEFAULT_VIDEO_PAYLOAD_TYPE.to_string());
        video_media.candidates.push(candidate.clone());
        sdp.media.push(video_media);
        let mut audio_media = rtcr::MediaDescription::new(
            rtcr::MediaKind::Audio,
            local_addr.port(),
            "UDP/TLS/RTP/SAVPF",
        );
        audio_media
            .formats
            .push(DEFAULT_AUDIO_PAYLOAD_TYPE.to_string());
        audio_media.candidates.push(candidate);
        sdp.media.push(audio_media);
        let local_sdp = sdp.to_sdp_string();

        Self {
            inner: Mutex::new(WebRtcInner {
                session,
                local_sdp,
                video_ssrc,
                audio_ssrc: video_ssrc.wrapping_add(1),
                next_video_seq: 0,
                next_video_timestamp: 0,
                next_audio_seq: 0,
                next_audio_timestamp: 0,
                closed: false,
                negotiated: None,
                outbound_datagrams: VecDeque::new(),
                received_media: VecDeque::new(),
                received_inputs: VecDeque::new(),
                control_messages: VecDeque::new(),
            }),
        }
    }

    /// Override the RTP SSRC used for outbound audio packets.
    pub fn set_audio_ssrc(&self, ssrc: u32) -> Result<(), PresentError> {
        let mut guard = self
            .inner
            .lock()
            .map_err(|_| PresentError::Io("webrtc lock poisoned".to_owned()))?;
        guard.audio_ssrc = ssrc;
        Ok(())
    }

    /// Return the local SDP offer/answer string carrying ICE credentials and candidates.
    pub fn local_sdp(&self) -> Result<String, PresentError> {
        let guard = self
            .inner
            .lock()
            .map_err(|_| PresentError::Io("webrtc lock poisoned".to_owned()))?;
        Ok(guard.local_sdp.clone())
    }

    /// Parse and apply a remote SDP offer/answer description.
    pub fn set_remote_sdp(&self, sdp_text: &str) -> Result<(), PresentError> {
        let sdp = SessionDescription::parse(sdp_text)
            .map_err(|err| PresentError::Ipc(format!("invalid remote SDP: {err}")))?;
        let mut guard = self
            .inner
            .lock()
            .map_err(|_| PresentError::Io("webrtc lock poisoned".to_owned()))?;
        guard
            .session
            .set_remote_description(&sdp)
            .map_err(|err| PresentError::Ipc(format!("failed to apply remote SDP: {err}")))?;
        Ok(())
    }

    /// Start ICE connectivity checks at `now`.
    pub fn start(&self, now: Instant) -> Result<(), PresentError> {
        let mut guard = self
            .inner
            .lock()
            .map_err(|_| PresentError::Io("webrtc lock poisoned".to_owned()))?;
        guard.session.start(now);
        drain_session_outputs(&mut guard);
        Ok(())
    }

    /// Advance ICE and SCTP session timers at `now`.
    pub fn handle_timeout(&self, now: Instant) -> Result<(), PresentError> {
        let mut guard = self
            .inner
            .lock()
            .map_err(|_| PresentError::Io("webrtc lock poisoned".to_owned()))?;
        guard.session.handle_timeout(now);
        drain_session_outputs(&mut guard);
        Ok(())
    }

    /// Return the current `rtcr::SessionState`.
    pub fn session_state(&self) -> Result<SessionState, PresentError> {
        let guard = self
            .inner
            .lock()
            .map_err(|_| PresentError::Io("webrtc lock poisoned".to_owned()))?;
        Ok(guard.session.state())
    }

    /// Feed an inbound UDP datagram into the `rtcr::RtcSession`.
    pub fn handle_datagram(
        &self,
        datagram: WebRtcDatagram,
        now: Instant,
    ) -> Result<(), PresentError> {
        if datagram.payload.len() > MAX_INBOUND_DATAGRAM_BYTES {
            return Err(PresentError::Ipc(format!(
                "inbound datagram exceeds {MAX_INBOUND_DATAGRAM_BYTES} bytes"
            )));
        }
        let mut guard = self
            .inner
            .lock()
            .map_err(|_| PresentError::Io("webrtc lock poisoned".to_owned()))?;
        let incoming = IncomingPacket {
            local: datagram.local,
            remote: datagram.remote,
            payload: datagram.payload,
        };
        guard
            .session
            .handle_input(incoming, now)
            .map_err(|err| PresentError::Ipc(format!("webrtc input error: {err}")))?;
        drain_session_outputs(&mut guard);
        Ok(())
    }

    /// Drain all queued outbound UDP datagrams.
    pub fn drain_outbound(&self) -> Result<Vec<WebRtcDatagram>, PresentError> {
        let mut guard = self
            .inner
            .lock()
            .map_err(|_| PresentError::Io("webrtc lock poisoned".to_owned()))?;
        drain_session_outputs(&mut guard);
        Ok(guard.outbound_datagrams.drain(..).collect())
    }

    /// Open the reliable SCTP DataChannel for control and input messages.
    pub fn open_control_channel(&self, label: &str) -> Result<(), PresentError> {
        let mut guard = self
            .inner
            .lock()
            .map_err(|_| PresentError::Io("webrtc lock poisoned".to_owned()))?;
        guard
            .session
            .open_data_channel(DEFAULT_CONTROL_STREAM_ID, label)
            .map_err(|err| PresentError::Ipc(format!("open data channel failed: {err}")))?;
        drain_session_outputs(&mut guard);
        Ok(())
    }

    /// Send a UTF-8 control message over the SCTP DataChannel.
    pub fn send_control_message(&self, message: &str) -> Result<(), PresentError> {
        let mut guard = self
            .inner
            .lock()
            .map_err(|_| PresentError::Io("webrtc lock poisoned".to_owned()))?;
        if guard.closed {
            return Err(PresentError::RemoteClosed);
        }
        guard
            .session
            .send_data_channel_message(DEFAULT_CONTROL_STREAM_ID, true, message.as_bytes().to_vec())
            .map_err(|err| PresentError::Ipc(format!("data channel send failed: {err}")))?;
        drain_session_outputs(&mut guard);
        Ok(())
    }

    /// Encrypt and queue a raw audio or video media payload for SRTP transmission.
    pub fn send_media_payload(
        &self,
        kind: MediaTrackKind,
        payload: Vec<u8>,
    ) -> Result<(), PresentError> {
        let mut guard = self
            .inner
            .lock()
            .map_err(|_| PresentError::Io("webrtc lock poisoned".to_owned()))?;
        if guard.closed {
            return Err(PresentError::RemoteClosed);
        }
        send_media_payload_locked(&mut guard, kind, payload)
    }

    /// Pop the next decrypted raw media frame payload received via SRTP.
    pub fn pop_media_payload(&self) -> Result<Option<Vec<u8>>, PresentError> {
        self.pop_typed_media_payload()
            .map(|opt| opt.map(|(_, payload)| payload))
    }

    /// Pop the next decrypted SRTP media payload together with its track kind.
    pub fn pop_typed_media_payload(
        &self,
    ) -> Result<Option<(MediaTrackKind, Vec<u8>)>, PresentError> {
        let mut guard = self
            .inner
            .lock()
            .map_err(|_| PresentError::Io("webrtc lock poisoned".to_owned()))?;
        Ok(guard.received_media.pop_front())
    }

    /// Pop the next non-input UTF-8 control message received over SCTP.
    pub fn pop_control_message(&self) -> Result<Option<String>, PresentError> {
        let mut guard = self
            .inner
            .lock()
            .map_err(|_| PresentError::Io("webrtc lock poisoned".to_owned()))?;
        Ok(guard.control_messages.pop_front())
    }
}

impl RemoteStreamTransport for WebRtcStreamTransport {
    fn negotiate(&self, req: &StreamNegotiation) -> Result<StreamNegotiation, PresentError> {
        let mut guard = self
            .inner
            .lock()
            .map_err(|_| PresentError::Io("webrtc lock poisoned".to_owned()))?;
        if guard.closed {
            return Err(PresentError::RemoteClosed);
        }
        let mut accepted = req.clone();
        accepted.max_fps = accepted.max_fps.min(60);
        guard.negotiated = Some(accepted.clone());
        Ok(accepted)
    }

    fn send_redacted_frame(&self, packet: RedactedFramePacket) -> Result<(), PresentError> {
        if !packet.is_redacted() {
            return Err(PresentError::RedactionRequired);
        }
        let mut guard = self
            .inner
            .lock()
            .map_err(|_| PresentError::Io("webrtc lock poisoned".to_owned()))?;
        if guard.closed {
            return Err(PresentError::RemoteClosed);
        }
        let (meta, rgba) = packet.into_parts();
        let payload = encode_frame_payload(&meta, &rgba)?;
        send_media_payload_locked(&mut guard, MediaTrackKind::Video, payload)
    }

    fn recv_input(&self) -> Result<Option<ViewerInputEvent>, PresentError> {
        let mut guard = self
            .inner
            .lock()
            .map_err(|_| PresentError::Io("webrtc lock poisoned".to_owned()))?;
        Ok(guard.received_inputs.pop_front())
    }

    fn close(&self) -> Result<(), PresentError> {
        let mut guard = self
            .inner
            .lock()
            .map_err(|_| PresentError::Io("webrtc lock poisoned".to_owned()))?;
        guard.closed = true;
        guard.session.close();
        drain_session_outputs(&mut guard);
        Ok(())
    }
}

fn encode_frame_payload(meta: &SidebandFrameMeta, rgba: &[u8]) -> Result<Vec<u8>, PresentError> {
    if rgba.len() > MAX_FRAME_PAYLOAD_BYTES {
        return Err(PresentError::Ipc(format!(
            "frame payload exceeds {MAX_FRAME_PAYLOAD_BYTES} bytes"
        )));
    }
    let header = serde_json::to_vec(meta)
        .map_err(|err| PresentError::Ipc(format!("frame meta encode failed: {err}")))?;
    let header_len = u32::try_from(header.len())
        .map_err(|_| PresentError::Ipc("frame metadata header exceeds u32".to_owned()))?;
    let total_len = 4usize
        .checked_add(header.len())
        .and_then(|n| n.checked_add(rgba.len()))
        .ok_or_else(|| PresentError::Ipc("frame payload length overflow".to_owned()))?;
    if total_len > MAX_FRAME_PAYLOAD_BYTES {
        return Err(PresentError::Ipc(format!(
            "encoded frame payload exceeds {MAX_FRAME_PAYLOAD_BYTES} bytes"
        )));
    }
    let mut out = Vec::with_capacity(total_len);
    out.extend_from_slice(&header_len.to_le_bytes());
    out.extend_from_slice(&header);
    out.extend_from_slice(rgba);
    Ok(out)
}

fn send_media_payload_locked(
    inner: &mut WebRtcInner,
    kind: MediaTrackKind,
    payload: Vec<u8>,
) -> Result<(), PresentError> {
    if payload.len() > MAX_FRAME_PAYLOAD_BYTES {
        return Err(PresentError::Ipc(format!(
            "media payload exceeds {MAX_FRAME_PAYLOAD_BYTES} bytes"
        )));
    }
    let (payload_type, ssrc, sequence_number, timestamp) = match kind {
        MediaTrackKind::Video => (
            DEFAULT_VIDEO_PAYLOAD_TYPE,
            inner.video_ssrc,
            inner.next_video_seq,
            inner.next_video_timestamp,
        ),
        MediaTrackKind::Audio => (
            DEFAULT_AUDIO_PAYLOAD_TYPE,
            inner.audio_ssrc,
            inner.next_audio_seq,
            inner.next_audio_timestamp,
        ),
    };
    let media_pkt = EncodedMediaPacket {
        kind,
        payload_type,
        sequence_number,
        timestamp,
        ssrc,
        route: PacketRoute::CopiedBuffer,
        payload,
    };
    inner
        .session
        .send_media_packet(&media_pkt)
        .map_err(|err| PresentError::Ipc(format!("SRTP send failed: {err}")))?;
    match kind {
        MediaTrackKind::Video => {
            inner.next_video_seq = inner.next_video_seq.wrapping_add(1);
            inner.next_video_timestamp = inner.next_video_timestamp.wrapping_add(3_000);
        }
        MediaTrackKind::Audio => {
            inner.next_audio_seq = inner.next_audio_seq.wrapping_add(1);
            inner.next_audio_timestamp = inner.next_audio_timestamp.wrapping_add(960);
        }
    }
    drain_session_outputs(inner);
    Ok(())
}

fn push_bounded<T>(queue: &mut VecDeque<T>, item: T) {
    if queue.len() >= MAX_QUEUE_LEN {
        queue.pop_front();
    }
    queue.push_back(item);
}

fn drain_session_outputs(inner: &mut WebRtcInner) {
    while let Some(output) = inner.session.poll_output() {
        match output {
            RtcOutput::Transmit {
                local,
                remote,
                payload,
            } => {
                push_bounded(
                    &mut inner.outbound_datagrams,
                    WebRtcDatagram {
                        local,
                        remote,
                        payload,
                    },
                );
            }
            RtcOutput::MediaPacket(pkt) => {
                push_bounded(&mut inner.received_media, (pkt.kind, pkt.payload));
            }
            RtcOutput::DataChannelMessage {
                is_text: true,
                payload,
                ..
            } => {
                if let Ok(text) = String::from_utf8(payload) {
                    if let Ok(event) = serde_json::from_str::<ViewerInputEvent>(&text) {
                        push_bounded(&mut inner.received_inputs, event);
                    } else {
                        push_bounded(&mut inner.control_messages, text);
                    }
                }
            }
            RtcOutput::StateChanged(_)
            | RtcOutput::DataChannelOpen { .. }
            | RtcOutput::DataChannelMessage { .. }
            | RtcOutput::RtcpPacket(_)
            | RtcOutput::ConsentExpired => {}
        }
    }
}
