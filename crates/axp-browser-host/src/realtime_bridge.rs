//! Host-side realtime transport bridge enforcing session caps, SSRF policy,
//! RFC 6455 WebSocket framing, and incremental Server-Sent Events parsing.

use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::Arc;

use axp_browser_ipc::{WireRealtimeCommand, WireRealtimeEvent};
use axp_browser_net::{
    IpFilterPolicy, SseParser, WebSocketBroker, WsClientStream, WsConnectionTicket, WsFrame,
    WsOpcode, decode_server_frame, encode_client_frame_random, resolve_and_filter_host,
};
use tokio::sync::{Mutex, mpsc};
use url::{Host, Url};

use crate::adapter::EngineAdapter;
use crate::error::HostError;
use crate::server::BrowserServerState;

/// Maximum concurrent WebSocket sessions tracked by [`HostRealtimeBridge`].
pub const MAX_HOST_WS_SESSIONS: usize = 128;

/// Maximum concurrent Server-Sent Events sessions tracked by [`HostRealtimeBridge`].
pub const MAX_HOST_SSE_SESSIONS: usize = 128;

/// Maximum concurrent WebTransport sessions tracked by [`HostRealtimeBridge`].
pub const MAX_HOST_WT_SESSIONS: usize = 64;

/// Default per-`(profile_id, origin)` WebSocket connection cap.
pub const DEFAULT_WS_CONNS_PER_ORIGIN: usize = 16;

/// Default maximum buffered bytes per Server-Sent Events stream parser.
pub const DEFAULT_SSE_BUFFER_BYTES: usize = 256 * 1024;

/// Default maximum RFC 6455 frame payload size in bytes.
pub const DEFAULT_MAX_WS_FRAME_BYTES: usize = 16 * 1024 * 1024;

const MAX_WS_CLOSE_REASON_BYTES: usize = 123;

/// Typed Server-Sent Event emitted by [`HostRealtimeBridge::parse_sse_chunk`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostSseEvent {
    /// Event type (`"message"` when no `event:` field was specified).
    pub event_type: String,
    /// Event payload with multiple `data:` lines joined by `\n`.
    pub data: String,
    /// Latest accepted `Last-Event-ID` value.
    pub last_event_id: Option<String>,
    /// Reconnection delay hint in milliseconds if specified.
    pub retry_ms: Option<u64>,
}

/// Metadata for a validated host-side WebTransport session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostWtSessionInfo {
    /// Caller-supplied session identifier.
    pub session_id: u64,
    /// Normalized `https://` target URL.
    pub url: String,
    /// Serialized target origin.
    pub origin: String,
    /// SSRF-checked socket addresses ready to dial directly.
    pub addrs: Vec<SocketAddr>,
}

struct WsSessionState {
    ticket: WsConnectionTicket,
}

/// Host broker managing bounded WebSocket, EventSource (SSE), and WebTransport sessions.
pub struct HostRealtimeBridge {
    ws_broker: WebSocketBroker,
    ip_policy: IpFilterPolicy,
    max_sse_buffer_bytes: usize,
    max_ws_frame_bytes: usize,
    ws_sessions: HashMap<u64, WsSessionState>,
    sse_sessions: HashMap<u64, SseParser>,
    wt_sessions: HashMap<u64, HostWtSessionInfo>,
}

impl HostRealtimeBridge {
    /// Create a bridge enforcing `ip_policy` with default session and frame limits.
    #[must_use]
    pub fn new(ip_policy: IpFilterPolicy) -> Self {
        Self::with_max_ws_per_origin(ip_policy, DEFAULT_WS_CONNS_PER_ORIGIN)
    }

    /// Create a bridge enforcing `ip_policy` and `max_conns_per_origin` for WebSockets.
    #[must_use]
    pub fn with_max_ws_per_origin(ip_policy: IpFilterPolicy, max_conns_per_origin: usize) -> Self {
        Self {
            ws_broker: WebSocketBroker::new(ip_policy, max_conns_per_origin),
            ip_policy,
            max_sse_buffer_bytes: DEFAULT_SSE_BUFFER_BYTES,
            max_ws_frame_bytes: DEFAULT_MAX_WS_FRAME_BYTES,
            ws_sessions: HashMap::new(),
            sse_sessions: HashMap::new(),
            wt_sessions: HashMap::new(),
        }
    }

    /// Authorize and track a new WebSocket session via [`WebSocketBroker`].
    pub async fn open_websocket(
        &mut self,
        session_id: u64,
        profile_id: &str,
        top_site: Option<&str>,
        raw_url: &str,
    ) -> Result<WsConnectionTicket, HostError> {
        if self.ws_sessions.contains_key(&session_id) {
            return Err(HostError::InvalidInput(format!(
                "WebSocket session {session_id} already exists"
            )));
        }
        if self.ws_sessions.len() >= MAX_HOST_WS_SESSIONS {
            return Err(HostError::InvalidInput(format!(
                "WebSocket session limit exceeded ({MAX_HOST_WS_SESSIONS})"
            )));
        }
        let ticket = self
            .ws_broker
            .authorize_connect(profile_id, top_site, raw_url)
            .await
            .map_err(|err| HostError::InvalidInput(err.to_string()))?;
        self.ws_sessions.insert(
            session_id,
            WsSessionState {
                ticket: ticket.clone(),
            },
        );
        Ok(ticket)
    }

    /// Encode a masked RFC 6455 UTF-8 text frame for an active WebSocket session.
    pub fn send_websocket_text(&self, session_id: u64, text: &str) -> Result<Vec<u8>, HostError> {
        self.ensure_ws_session(session_id)?;
        if text.len() > self.max_ws_frame_bytes {
            return Err(HostError::InvalidInput(format!(
                "WebSocket text payload exceeds {} bytes",
                self.max_ws_frame_bytes
            )));
        }
        encode_client_frame_random(&WsFrame {
            fin: true,
            opcode: WsOpcode::Text,
            payload: text.as_bytes().to_vec(),
        })
        .map_err(|err| HostError::InvalidInput(err.to_string()))
    }

    /// Encode a masked RFC 6455 binary frame for an active WebSocket session.
    pub fn send_websocket_binary(
        &self,
        session_id: u64,
        data: &[u8],
    ) -> Result<Vec<u8>, HostError> {
        self.ensure_ws_session(session_id)?;
        if data.len() > self.max_ws_frame_bytes {
            return Err(HostError::InvalidInput(format!(
                "WebSocket binary payload exceeds {} bytes",
                self.max_ws_frame_bytes
            )));
        }
        encode_client_frame_random(&WsFrame {
            fin: true,
            opcode: WsOpcode::Binary,
            payload: data.to_vec(),
        })
        .map_err(|err| HostError::InvalidInput(err.to_string()))
    }

    /// Decode a single unmasked server-to-client RFC 6455 frame from `buf`.
    pub fn decode_websocket_frame(
        &self,
        buf: &[u8],
    ) -> Result<Option<(WsFrame, usize)>, HostError> {
        decode_server_frame(buf, self.max_ws_frame_bytes)
            .map_err(|err| HostError::InvalidInput(err.to_string()))
    }

    /// Encode a masked RFC 6455 close frame and release the tracked WebSocket session.
    pub fn close_websocket(
        &mut self,
        session_id: u64,
        code: u16,
        reason: &str,
    ) -> Result<Vec<u8>, HostError> {
        if reason.len() > MAX_WS_CLOSE_REASON_BYTES {
            return Err(HostError::InvalidInput(format!(
                "WebSocket close reason exceeds {MAX_WS_CLOSE_REASON_BYTES} bytes"
            )));
        }
        let state = self.ws_sessions.remove(&session_id).ok_or_else(|| {
            HostError::InvalidInput(format!("unknown WebSocket session {session_id}"))
        })?;
        self.ws_broker.release(state.ticket.id);
        let mut payload = Vec::with_capacity(2 + reason.len());
        payload.extend_from_slice(&code.to_be_bytes());
        payload.extend_from_slice(reason.as_bytes());
        encode_client_frame_random(&WsFrame {
            fin: true,
            opcode: WsOpcode::Close,
            payload,
        })
        .map_err(|err| HostError::InvalidInput(err.to_string()))
    }

    /// Release a tracked WebSocket session and its broker slot without encoding a close frame.
    pub fn release_websocket(&mut self, session_id: u64) -> bool {
        let Some(state) = self.ws_sessions.remove(&session_id) else {
            return false;
        };
        self.ws_broker.release(state.ticket.id);
        true
    }

    /// Feed a raw byte chunk into the session's incremental [`SseParser`].
    ///
    /// Lazily allocates a bounded parser when `session_id` has not been seen yet.
    pub fn parse_sse_chunk(
        &mut self,
        session_id: u64,
        chunk: &[u8],
    ) -> Result<Vec<HostSseEvent>, HostError> {
        if !self.sse_sessions.contains_key(&session_id) {
            if self.sse_sessions.len() >= MAX_HOST_SSE_SESSIONS {
                return Err(HostError::InvalidInput(format!(
                    "SSE session limit exceeded ({MAX_HOST_SSE_SESSIONS})"
                )));
            }
            self.sse_sessions
                .insert(session_id, SseParser::new(self.max_sse_buffer_bytes));
        }
        let parser = self
            .sse_sessions
            .get_mut(&session_id)
            .ok_or_else(|| HostError::InvalidInput(format!("unknown SSE session {session_id}")))?;
        let events = parser
            .push(chunk)
            .map_err(|err| HostError::InvalidInput(err.to_string()))?;
        Ok(events
            .into_iter()
            .map(|ev| HostSseEvent {
                event_type: ev.event_type,
                data: ev.data,
                last_event_id: ev.last_event_id,
                retry_ms: ev.retry_ms,
            })
            .collect())
    }

    /// Remove an active SSE session parser, returning `true` if one existed.
    pub fn close_sse_session(&mut self, session_id: u64) -> bool {
        self.sse_sessions.remove(&session_id).is_some()
    }

    /// Validate a WebTransport origin URL against HTTPS-only and SSRF rules.
    pub async fn validate_webtransport_origin(
        &mut self,
        session_id: u64,
        raw_url: &str,
    ) -> Result<HostWtSessionInfo, HostError> {
        if self.wt_sessions.contains_key(&session_id) {
            return Err(HostError::InvalidInput(format!(
                "WebTransport session {session_id} already exists"
            )));
        }
        if self.wt_sessions.len() >= MAX_HOST_WT_SESSIONS {
            return Err(HostError::InvalidInput(format!(
                "WebTransport session limit exceeded ({MAX_HOST_WT_SESSIONS})"
            )));
        }
        let parsed = Url::parse(raw_url)
            .map_err(|err| HostError::InvalidInput(format!("invalid WebTransport URL: {err}")))?;
        if parsed.scheme() != "https" {
            return Err(HostError::InvalidInput(format!(
                "WebTransport requires https scheme, got `{}`",
                parsed.scheme()
            )));
        }
        let host = extract_host_str(&parsed)?;
        let port = parsed.port().unwrap_or(443);
        let addrs = resolve_and_filter_host(&host, port, self.ip_policy)
            .await
            .map_err(|err| HostError::InvalidInput(err.to_string()))?;
        let info = HostWtSessionInfo {
            session_id,
            url: parsed.to_string(),
            origin: parsed.origin().ascii_serialization(),
            addrs,
        };
        self.wt_sessions.insert(session_id, info.clone());
        Ok(info)
    }

    /// Release a tracked WebTransport session, returning `true` if one existed.
    pub fn close_webtransport(&mut self, session_id: u64) -> bool {
        self.wt_sessions.remove(&session_id).is_some()
    }

    /// Return the number of active WebSocket sessions.
    #[must_use]
    pub fn active_ws_count(&self) -> usize {
        self.ws_sessions.len()
    }

    /// Return the number of active SSE sessions.
    #[must_use]
    pub fn active_sse_count(&self) -> usize {
        self.sse_sessions.len()
    }

    /// Return the number of active WebTransport sessions.
    #[must_use]
    pub fn active_wt_count(&self) -> usize {
        self.wt_sessions.len()
    }

    fn ensure_ws_session(&self, session_id: u64) -> Result<(), HostError> {
        if self.ws_sessions.contains_key(&session_id) {
            return Ok(());
        }
        Err(HostError::InvalidInput(format!(
            "unknown WebSocket session {session_id}"
        )))
    }
}

fn extract_host_str(url: &Url) -> Result<String, HostError> {
    match url.host() {
        Some(Host::Domain(d)) => Ok(d.to_ascii_lowercase()),
        Some(Host::Ipv4(v4)) => Ok(v4.to_string()),
        Some(Host::Ipv6(v6)) => Ok(v6.to_string()),
        None => Err(HostError::InvalidInput(
            "WebTransport URL missing host".to_owned(),
        )),
    }
}

const WS_OUTBOUND_QUEUE_CAP: usize = 64;

enum WsOutboundCmd {
    Text(String),
    Binary(Vec<u8>),
    Close { code: Option<u16>, reason: String },
}

struct ActiveWsTask {
    session_id: u64,
    tx: mpsc::Sender<WsOutboundCmd>,
    abort: tokio::task::AbortHandle,
}

/// Manages active live WebSocket Tokio tasks per `(tab_id, ws_id)` with broker enforcement.
pub(crate) struct TabWsRegistry {
    bridge: Arc<Mutex<HostRealtimeBridge>>,
    next_session_id: u64,
    tasks: HashMap<(u64, u64), ActiveWsTask>,
}

impl TabWsRegistry {
    pub(crate) fn new(ip_policy: IpFilterPolicy) -> Self {
        Self {
            bridge: Arc::new(Mutex::new(HostRealtimeBridge::new(ip_policy))),
            next_session_id: 1,
            tasks: HashMap::new(),
        }
    }

    pub(crate) async fn handle_commands<A: EngineAdapter + 'static>(
        &mut self,
        state: &Arc<BrowserServerState<A>>,
        tab_id: u64,
        frame_id: u64,
        profile_id: &str,
        page_url: &str,
        commands: Vec<WireRealtimeCommand>,
    ) {
        for cmd in commands {
            match cmd {
                WireRealtimeCommand::WsOpen {
                    ws_id,
                    url,
                    protocols,
                } => {
                    self.open_task(
                        state, tab_id, frame_id, ws_id, profile_id, page_url, url, protocols,
                    )
                    .await;
                }
                WireRealtimeCommand::WsSendText { ws_id, text } => {
                    if let Some(entry) = self.tasks.get(&(tab_id, ws_id)) {
                        let _ = entry.tx.try_send(WsOutboundCmd::Text(text));
                    }
                }
                WireRealtimeCommand::WsSendBinary { ws_id, data } => {
                    if let Some(entry) = self.tasks.get(&(tab_id, ws_id)) {
                        let _ = entry.tx.try_send(WsOutboundCmd::Binary(data));
                    }
                }
                WireRealtimeCommand::WsClose {
                    ws_id,
                    code,
                    reason,
                } => {
                    if let Some(entry) = self.tasks.remove(&(tab_id, ws_id)) {
                        let _ = entry.tx.try_send(WsOutboundCmd::Close { code, reason });
                    }
                }
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    async fn open_task<A: EngineAdapter + 'static>(
        &mut self,
        state: &Arc<BrowserServerState<A>>,
        tab_id: u64,
        frame_id: u64,
        ws_id: u64,
        profile_id: &str,
        page_url: &str,
        url: String,
        protocols: Vec<String>,
    ) {
        if let Some(old) = self.tasks.remove(&(tab_id, ws_id)) {
            old.abort.abort();
            self.bridge.lock().await.release_websocket(old.session_id);
        }
        let session_id = self.next_session_id;
        self.next_session_id = self.next_session_id.wrapping_add(1);
        let (tx, rx) = mpsc::channel(WS_OUTBOUND_QUEUE_CAP);
        let bridge = Arc::clone(&self.bridge);
        let state_cloned = Arc::clone(state);
        let origin = Url::parse(page_url)
            .ok()
            .map(|u| u.origin().ascii_serialization())
            .filter(|o| o != "null");
        let profile = profile_id.to_owned();
        let protocol = protocols.into_iter().next();
        let handle = tokio::spawn(async move {
            run_live_ws_task(
                bridge,
                state_cloned,
                session_id,
                frame_id,
                ws_id,
                profile,
                origin,
                url,
                protocol,
                rx,
            )
            .await;
        });
        self.tasks.insert(
            (tab_id, ws_id),
            ActiveWsTask {
                session_id,
                tx,
                abort: handle.abort_handle(),
            },
        );
    }

    pub(crate) async fn abort_tab(&mut self, tab_id: u64) {
        let keys: Vec<(u64, u64)> = self
            .tasks
            .keys()
            .copied()
            .filter(|(tid, _)| *tid == tab_id)
            .collect();
        if keys.is_empty() {
            return;
        }
        let mut bridge = self.bridge.lock().await;
        for key in keys {
            if let Some(entry) = self.tasks.remove(&key) {
                entry.abort.abort();
                bridge.release_websocket(entry.session_id);
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
async fn run_live_ws_task<A: EngineAdapter + 'static>(
    bridge: Arc<Mutex<HostRealtimeBridge>>,
    state: Arc<BrowserServerState<A>>,
    session_id: u64,
    frame_id: u64,
    ws_id: u64,
    profile_id: String,
    origin: Option<String>,
    url: String,
    protocol: Option<String>,
    mut rx: mpsc::Receiver<WsOutboundCmd>,
) {
    let ticket = match bridge
        .lock()
        .await
        .open_websocket(session_id, &profile_id, origin.as_deref(), &url)
        .await
    {
        Ok(ticket) => ticket,
        Err(err) => {
            let _ = state
                .adapter()
                .send_realtime_event(
                    frame_id,
                    WireRealtimeEvent::WsError {
                        ws_id,
                        message: err.to_string(),
                    },
                )
                .await;
            return;
        }
    };
    let (mut stream, negotiated) =
        match WsClientStream::connect_default_tls(&ticket, origin.as_deref(), protocol.as_deref())
            .await
        {
            Ok(res) => res,
            Err(err) => {
                bridge.lock().await.release_websocket(session_id);
                let _ = state
                    .adapter()
                    .send_realtime_event(
                        frame_id,
                        WireRealtimeEvent::WsError {
                            ws_id,
                            message: err.to_string(),
                        },
                    )
                    .await;
                return;
            }
        };
    let _ = state
        .adapter()
        .send_realtime_event(
            frame_id,
            WireRealtimeEvent::WsOpened {
                ws_id,
                protocol: negotiated.unwrap_or_default(),
            },
        )
        .await;
    pump_ws_frames(&state, frame_id, ws_id, &mut stream, &mut rx).await;
    bridge.lock().await.release_websocket(session_id);
}

async fn pump_ws_frames<A: EngineAdapter + 'static>(
    state: &Arc<BrowserServerState<A>>,
    frame_id: u64,
    ws_id: u64,
    stream: &mut WsClientStream,
    rx: &mut mpsc::Receiver<WsOutboundCmd>,
) {
    loop {
        tokio::select! {
            inbound = stream.recv_frame(DEFAULT_MAX_WS_FRAME_BYTES) => {
                match inbound {
                    Ok(Some(frame)) => {
                        if let Some(ev) = server_frame_to_event(ws_id, frame) {
                            let is_close = matches!(ev, WireRealtimeEvent::WsClosed { .. });
                            let _ = state.adapter().send_realtime_event(frame_id, ev).await;
                            if is_close {
                                break;
                            }
                        }
                    }
                    Ok(None) => {
                        let _ = state.adapter().send_realtime_event(
                            frame_id,
                            WireRealtimeEvent::WsClosed {
                                ws_id,
                                code: 1000,
                                reason: String::new(),
                                was_clean: true,
                            },
                        ).await;
                        break;
                    }
                    Err(err) => {
                        let _ = state.adapter().send_realtime_event(
                            frame_id,
                            WireRealtimeEvent::WsError {
                                ws_id,
                                message: err.to_string(),
                            },
                        ).await;
                        break;
                    }
                }
            }
            outbound = rx.recv() => {
                if !handle_ws_outbound(state, frame_id, ws_id, stream, outbound).await {
                    break;
                }
            }
        }
    }
}

fn server_frame_to_event(ws_id: u64, frame: WsFrame) -> Option<WireRealtimeEvent> {
    match frame.opcode {
        WsOpcode::Text => {
            let text = String::from_utf8(frame.payload).ok()?;
            Some(WireRealtimeEvent::WsMessageText { ws_id, text })
        }
        WsOpcode::Binary => Some(WireRealtimeEvent::WsMessageBinary {
            ws_id,
            data: frame.payload,
        }),
        WsOpcode::Close => {
            let code = frame
                .payload
                .get(..2)
                .map(|b| u16::from_be_bytes([b[0], b[1]]))
                .unwrap_or(1000);
            let reason = frame
                .payload
                .get(2..)
                .map(|b| String::from_utf8_lossy(b).into_owned())
                .unwrap_or_default();
            Some(WireRealtimeEvent::WsClosed {
                ws_id,
                code,
                reason,
                was_clean: true,
            })
        }
        WsOpcode::Ping | WsOpcode::Pong | WsOpcode::Continuation => None,
    }
}

async fn handle_ws_outbound<A: EngineAdapter + 'static>(
    state: &Arc<BrowserServerState<A>>,
    frame_id: u64,
    ws_id: u64,
    stream: &mut WsClientStream,
    outbound: Option<WsOutboundCmd>,
) -> bool {
    let Some(cmd) = outbound else {
        return false;
    };
    match cmd {
        WsOutboundCmd::Text(text) => {
            let frame = WsFrame {
                fin: true,
                opcode: WsOpcode::Text,
                payload: text.into_bytes(),
            };
            stream.send_frame(&frame).await.is_ok()
        }
        WsOutboundCmd::Binary(data) => {
            let frame = WsFrame {
                fin: true,
                opcode: WsOpcode::Binary,
                payload: data,
            };
            stream.send_frame(&frame).await.is_ok()
        }
        WsOutboundCmd::Close { code, reason } => {
            let status = code.unwrap_or(1000);
            let mut payload = Vec::with_capacity(2 + reason.len());
            payload.extend_from_slice(&status.to_be_bytes());
            payload.extend_from_slice(reason.as_bytes());
            let _ = stream
                .send_frame(&WsFrame {
                    fin: true,
                    opcode: WsOpcode::Close,
                    payload,
                })
                .await;
            let _ = state
                .adapter()
                .send_realtime_event(
                    frame_id,
                    WireRealtimeEvent::WsClosed {
                        ws_id,
                        code: status,
                        reason,
                        was_clean: true,
                    },
                )
                .await;
            false
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn websocket_open_encode_decode_close_loopback() -> Result<(), HostError> {
        let mut bridge = HostRealtimeBridge::new(IpFilterPolicy::AllowLoopback);
        let ticket = bridge
            .open_websocket(
                1,
                "default",
                Some("http://127.0.0.1"),
                "ws://127.0.0.1:8080/ws",
            )
            .await?;
        assert_eq!(ticket.origin, "ws://127.0.0.1:8080");
        assert_eq!(bridge.active_ws_count(), 1);

        let text_frame = bridge.send_websocket_text(1, "ping")?;
        assert_eq!(text_frame[0], 0x81);
        assert_eq!(text_frame[1] & 0x80, 0x80);

        let bin_frame = bridge.send_websocket_binary(1, &[1, 2, 3])?;
        assert_eq!(bin_frame[0], 0x82);
        assert_eq!(bin_frame[1] & 0x80, 0x80);

        let decoded = bridge.decode_websocket_frame(&[0x81, 0x04, b'p', b'o', b'n', b'g'])?;
        assert_eq!(
            decoded,
            Some((
                WsFrame {
                    fin: true,
                    opcode: WsOpcode::Text,
                    payload: b"pong".to_vec(),
                },
                6
            ))
        );

        let close_frame = bridge.close_websocket(1, 1000, "bye")?;
        assert_eq!(close_frame[0], 0x88);
        assert_eq!(bridge.active_ws_count(), 0);
        assert_eq!(bridge.ws_broker.total_active(), 0);
        Ok(())
    }

    #[tokio::test]
    async fn websocket_blocks_loopback_under_public_only() {
        let mut bridge = HostRealtimeBridge::new(IpFilterPolicy::PublicOnly);
        let err = bridge
            .open_websocket(1, "default", None, "ws://127.0.0.1:8080/ws")
            .await;
        assert!(err.is_err());
        assert_eq!(bridge.active_ws_count(), 0);
    }

    #[test]
    fn sse_chunk_parser_handles_split_multiline_events() -> Result<(), HostError> {
        let mut bridge = HostRealtimeBridge::new(IpFilterPolicy::PublicOnly);
        let first = bridge.parse_sse_chunk(7, b"retry: 1500\nid: e-1\nevent: tick\ndata: a\n")?;
        assert!(first.is_empty());
        let second = bridge.parse_sse_chunk(7, b"data: b\n\n")?;
        assert_eq!(
            second,
            vec![HostSseEvent {
                event_type: "tick".to_owned(),
                data: "a\nb".to_owned(),
                last_event_id: Some("e-1".to_owned()),
                retry_ms: Some(1500),
            }]
        );
        assert!(bridge.close_sse_session(7));
        assert_eq!(bridge.active_sse_count(), 0);
        Ok(())
    }

    #[tokio::test]
    async fn webtransport_origin_enforces_https_and_ssrf() -> Result<(), HostError> {
        let mut public_bridge = HostRealtimeBridge::new(IpFilterPolicy::PublicOnly);
        assert!(
            public_bridge
                .validate_webtransport_origin(1, "http://127.0.0.1:443/wt")
                .await
                .is_err()
        );
        assert!(
            public_bridge
                .validate_webtransport_origin(1, "https://127.0.0.1:443/wt")
                .await
                .is_err()
        );

        let mut loopback_bridge = HostRealtimeBridge::new(IpFilterPolicy::AllowLoopback);
        let info = loopback_bridge
            .validate_webtransport_origin(2, "https://127.0.0.1:8443/wt")
            .await?;
        assert_eq!(info.origin, "https://127.0.0.1:8443");
        assert!(!info.addrs.is_empty());
        assert_eq!(loopback_bridge.active_wt_count(), 1);
        assert!(loopback_bridge.close_webtransport(2));
        assert_eq!(loopback_bridge.active_wt_count(), 0);
        Ok(())
    }

    #[test]
    fn sse_session_cap_is_enforced() -> Result<(), HostError> {
        let mut bridge = HostRealtimeBridge::new(IpFilterPolicy::PublicOnly);
        for id in 0..MAX_HOST_SSE_SESSIONS as u64 {
            let _ = bridge.parse_sse_chunk(id, b": keepalive\n")?;
        }
        assert!(
            bridge
                .parse_sse_chunk(MAX_HOST_SSE_SESSIONS as u64, b": overflow\n")
                .is_err()
        );
        Ok(())
    }
}
