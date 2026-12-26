//! Live Tokio UDP driver wrapping [`WebRtcStreamTransport`] for real
//! ICE/DTLS/SRTP/SCTP packet exchange over OS UDP sockets.

use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use rtcr::SessionState;
use tokio::net::UdpSocket;
use tokio::sync::{Notify, watch};
use tokio::task::JoinHandle;

use crate::error::PresentError;
use crate::remote::RemoteStreamTransport;
use crate::webrtc_stream::{
    MediaTrackKind, WebRtcDatagram, WebRtcStreamConfig, WebRtcStreamTransport,
};

const UDP_RECV_BUFFER_BYTES: usize = 65_535;
const TIMER_TICK_INTERVAL: Duration = Duration::from_millis(20);

/// Live UDP-backed WebRTC session driving a [`WebRtcStreamTransport`] via a
/// background Tokio task bound to an OS [`UdpSocket`].
pub struct LiveUdpWebRtcSession {
    local_addr: SocketAddr,
    transport: Arc<WebRtcStreamTransport>,
    outbound_notify: Arc<Notify>,
    shutdown_tx: watch::Sender<bool>,
    task: Mutex<Option<JoinHandle<()>>>,
}

impl LiveUdpWebRtcSession {
    /// Bind an OS UDP socket at `config.local_addr` (port `0` selects an
    /// ephemeral loopback port), construct the underlying transport with the
    /// resolved socket address, and spawn the async packet pump task.
    pub async fn bind(mut config: WebRtcStreamConfig) -> Result<Self, PresentError> {
        let socket = UdpSocket::bind(config.local_addr)
            .await
            .map_err(|err| PresentError::Io(format!("UDP bind failed: {err}")))?;
        let local_addr = socket
            .local_addr()
            .map_err(|err| PresentError::Io(format!("UDP local_addr failed: {err}")))?;
        config.local_addr = local_addr;

        let transport = Arc::new(WebRtcStreamTransport::new(config));
        let outbound_notify = Arc::new(Notify::new());
        let (shutdown_tx, shutdown_rx) = watch::channel(false);

        let task = tokio::spawn(run_udp_pump(
            socket,
            local_addr,
            Arc::clone(&transport),
            Arc::clone(&outbound_notify),
            shutdown_rx,
        ));

        Ok(Self {
            local_addr,
            transport,
            outbound_notify,
            shutdown_tx,
            task: Mutex::new(Some(task)),
        })
    }

    /// Return the resolved local UDP socket address.
    #[must_use]
    pub fn local_addr(&self) -> SocketAddr {
        self.local_addr
    }

    /// Return the underlying sans-I/O [`WebRtcStreamTransport`].
    #[must_use]
    pub fn transport(&self) -> &Arc<WebRtcStreamTransport> {
        &self.transport
    }

    /// Return the local SDP offer/answer string carrying ICE credentials and candidates.
    pub fn local_sdp(&self) -> Result<String, PresentError> {
        self.transport.local_sdp()
    }

    /// Parse and apply a remote SDP offer/answer description.
    pub fn set_remote_sdp(&self, sdp: &str) -> Result<(), PresentError> {
        self.transport.set_remote_sdp(sdp)
    }

    /// Start ICE connectivity checks and wake the UDP pump task.
    pub fn start(&self) -> Result<(), PresentError> {
        self.transport.start(Instant::now())?;
        self.outbound_notify.notify_one();
        Ok(())
    }

    /// Return the current `rtcr::SessionState`.
    pub fn session_state(&self) -> Result<SessionState, PresentError> {
        self.transport.session_state()
    }

    /// Open the reliable SCTP control/data channel and flush outbound packets.
    pub fn open_control_channel(&self, label: &str) -> Result<(), PresentError> {
        self.transport.open_control_channel(label)?;
        self.outbound_notify.notify_one();
        Ok(())
    }

    /// Send a UTF-8 control message over the SCTP DataChannel and wake the pump.
    pub fn send_control_message(&self, message: &str) -> Result<(), PresentError> {
        self.transport.send_control_message(message)?;
        self.outbound_notify.notify_one();
        Ok(())
    }

    /// Pop the next non-input UTF-8 control message received over SCTP.
    pub fn pop_control_message(&self) -> Result<Option<String>, PresentError> {
        self.transport.pop_control_message()
    }

    /// Encrypt and transmit a raw audio or video payload over SRTP.
    pub fn send_media_payload(
        &self,
        kind: MediaTrackKind,
        payload: Vec<u8>,
    ) -> Result<(), PresentError> {
        self.transport.send_media_payload(kind, payload)?;
        self.outbound_notify.notify_one();
        Ok(())
    }

    /// Pop the next decrypted raw media frame payload received via SRTP.
    pub fn pop_media_payload(&self) -> Result<Option<Vec<u8>>, PresentError> {
        self.transport.pop_media_payload()
    }

    /// Pop the next decrypted SRTP media payload together with its track kind.
    pub fn pop_typed_media_payload(
        &self,
    ) -> Result<Option<(MediaTrackKind, Vec<u8>)>, PresentError> {
        self.transport.pop_typed_media_payload()
    }

    /// Signal the pump task to stop, await its exit, and close the transport.
    pub async fn shutdown(&self) -> Result<(), PresentError> {
        let _ = self.shutdown_tx.send(true);
        let handle = self
            .task
            .lock()
            .map_err(|_| PresentError::Io("webrtc udp task lock poisoned".to_owned()))?
            .take();
        if let Some(task) = handle {
            let _ = task.await;
        }
        self.transport.close()
    }
}

async fn flush_outbound(socket: &UdpSocket, transport: &WebRtcStreamTransport) {
    let Ok(datagrams) = transport.drain_outbound() else {
        return;
    };
    for datagram in datagrams {
        let _ = socket.send_to(&datagram.payload, datagram.remote).await;
    }
}

async fn run_udp_pump(
    socket: UdpSocket,
    local_addr: SocketAddr,
    transport: Arc<WebRtcStreamTransport>,
    outbound_notify: Arc<Notify>,
    mut shutdown_rx: watch::Receiver<bool>,
) {
    let mut recv_buf = vec![0u8; UDP_RECV_BUFFER_BYTES];
    let mut interval = tokio::time::interval(TIMER_TICK_INTERVAL);
    interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);

    flush_outbound(&socket, &transport).await;

    loop {
        tokio::select! {
            changed = shutdown_rx.changed() => {
                if changed.is_err() || *shutdown_rx.borrow() {
                    break;
                }
            }
            recv_res = socket.recv_from(&mut recv_buf) => {
                if let Ok((len, remote)) = recv_res {
                    let datagram = WebRtcDatagram {
                        local: local_addr,
                        remote,
                        payload: recv_buf[..len].to_vec(),
                    };
                    let _ = transport.handle_datagram(datagram, Instant::now());
                    flush_outbound(&socket, &transport).await;
                }
            }
            _ = outbound_notify.notified() => {
                flush_outbound(&socket, &transport).await;
            }
            _ = interval.tick() => {
                let _ = transport.handle_timeout(Instant::now());
                flush_outbound(&socket, &transport).await;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::net::{IpAddr, Ipv4Addr, SocketAddr};

    use rtcr::IceRole;

    use super::*;

    fn make_config(
        role: IceRole,
        ufrag: &str,
        pwd: &str,
        tie_breaker: u64,
        keys: ([u8; 16], [u8; 14], [u8; 16], [u8; 14]),
        tag_tsn_ssrc: (u32, u32, u32),
    ) -> WebRtcStreamConfig {
        WebRtcStreamConfig {
            role,
            ice_ufrag: ufrag.to_owned(),
            ice_pwd: pwd.to_owned(),
            local_addr: SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0),
            tie_breaker,
            sctp_port: 5000,
            sctp_tag: tag_tsn_ssrc.0,
            sctp_initial_tsn: tag_tsn_ssrc.1,
            srtp_local_key: keys.0,
            srtp_local_salt: keys.1,
            srtp_remote_key: keys.2,
            srtp_remote_salt: keys.3,
            video_ssrc: tag_tsn_ssrc.2,
        }
    }

    #[tokio::test]
    async fn live_udp_sessions_handshake_and_exchange_srtp_and_sctp() {
        let (key_ab, salt_ab, key_ba, salt_ba) =
            ([0x11_u8; 16], [0x22_u8; 14], [0x33_u8; 16], [0x44_u8; 14]);

        let offerer = LiveUdpWebRtcSession::bind(make_config(
            IceRole::Controlling,
            "ufragLiveA",
            "passwordLiveA123456789012",
            101,
            (key_ab, salt_ab, key_ba, salt_ba),
            (0x1010_2020, 100, 2001),
        ))
        .await
        .unwrap();
        let answerer = LiveUdpWebRtcSession::bind(make_config(
            IceRole::Controlled,
            "ufragLiveB",
            "passwordLiveB123456789012",
            202,
            (key_ba, salt_ba, key_ab, salt_ab),
            (0x3030_4040, 200, 3001),
        ))
        .await
        .unwrap();

        assert_ne!(offerer.local_addr().port(), 0);
        assert_ne!(answerer.local_addr().port(), 0);
        assert_ne!(offerer.local_addr(), answerer.local_addr());

        let offer_sdp = offerer.local_sdp().unwrap();
        let answer_sdp = answerer.local_sdp().unwrap();
        assert!(offer_sdp.contains("m=video"));
        assert!(offer_sdp.contains("m=audio"));

        offerer.set_remote_sdp(&answer_sdp).unwrap();
        answerer.set_remote_sdp(&offer_sdp).unwrap();

        offerer.start().unwrap();
        answerer.start().unwrap();

        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            if offerer.session_state().unwrap() == SessionState::Connected
                && answerer.session_state().unwrap() == SessionState::Connected
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert_eq!(offerer.session_state().unwrap(), SessionState::Connected);
        assert_eq!(answerer.session_state().unwrap(), SessionState::Connected);

        // Exchange SRTP video and audio packets over real UDP sockets.
        let video_bytes = vec![0xAA_u8; 64];
        let audio_bytes = vec![0x55_u8; 32];
        offerer
            .send_media_payload(MediaTrackKind::Video, video_bytes.clone())
            .unwrap();
        offerer
            .send_media_payload(MediaTrackKind::Audio, audio_bytes.clone())
            .unwrap();

        let mut received_video = None;
        let mut received_audio = None;
        let media_deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < media_deadline
            && (received_video.is_none() || received_audio.is_none())
        {
            if let Some((kind, payload)) = answerer.pop_typed_media_payload().unwrap() {
                match kind {
                    MediaTrackKind::Video => received_video = Some(payload),
                    MediaTrackKind::Audio => received_audio = Some(payload),
                }
            } else {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        }
        assert_eq!(received_video.as_deref(), Some(video_bytes.as_slice()));
        assert_eq!(received_audio.as_deref(), Some(audio_bytes.as_slice()));

        // Exchange SCTP control/data-channel message over real UDP sockets.
        offerer.open_control_channel("control").unwrap();
        let msg = "hello-live-sctp";
        offerer.send_control_message(msg).unwrap();

        let mut received_ctrl = None;
        let ctrl_deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < ctrl_deadline && received_ctrl.is_none() {
            if let Some(text) = answerer.pop_control_message().unwrap() {
                received_ctrl = Some(text);
            } else {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        }
        assert_eq!(received_ctrl.as_deref(), Some(msg));

        offerer.shutdown().await.unwrap();
        answerer.shutdown().await.unwrap();
    }
}
