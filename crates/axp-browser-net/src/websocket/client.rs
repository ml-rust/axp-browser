//! Live RFC 6455 WebSocket client stream over plain TCP (`ws://`) or TLS (`wss://`).

use std::sync::Arc;
use std::time::Duration;

use rustls::ClientConfig;
use rustls_pki_types::ServerName;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::time::timeout;
use tokio_rustls::TlsConnector;
use tokio_rustls::client::TlsStream;
use url::{Host, Url};

use crate::error::NetError;
use crate::websocket::broker::WsConnectionTicket;
use crate::websocket::crypto::generate_client_key;
use crate::websocket::frame::{WsFrame, WsOpcode, decode_server_frame, encode_client_frame_random};
use crate::websocket::handshake::{build_upgrade_request, validate_upgrade_response};

const MAX_HANDSHAKE_BYTES: usize = 16 * 1024;
const DEFAULT_CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
const READ_CHUNK_BYTES: usize = 4096;

enum WsTransport {
    Plain(TcpStream),
    Tls(Box<TlsStream<TcpStream>>),
}

impl WsTransport {
    async fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        match self {
            Self::Plain(stream) => stream.read(buf).await,
            Self::Tls(stream) => stream.read(buf).await,
        }
    }

    async fn write_all(&mut self, buf: &[u8]) -> std::io::Result<()> {
        match self {
            Self::Plain(stream) => stream.write_all(buf).await,
            Self::Tls(stream) => stream.write_all(buf).await,
        }
    }

    async fn flush(&mut self) -> std::io::Result<()> {
        match self {
            Self::Plain(stream) => stream.flush().await,
            Self::Tls(stream) => stream.flush().await,
        }
    }
}

/// Active RFC 6455 WebSocket client stream backed by TCP (`ws://`) or TLS (`wss://`).
pub struct WsClientStream {
    transport: WsTransport,
    read_buf: Vec<u8>,
}

impl WsClientStream {
    /// Connect using the crate's cached HTTP/1.1-only default TLS configuration.
    ///
    /// Returns the connected stream and any negotiated `Sec-WebSocket-Protocol` value.
    pub async fn connect_default_tls(
        ticket: &WsConnectionTicket,
        origin: Option<&str>,
        protocol: Option<&str>,
    ) -> Result<(Self, Option<String>), NetError> {
        let (_, tls_config) = crate::client_tls::default_tls_configs()?;
        Self::connect(ticket, origin, protocol, tls_config).await
    }

    /// Connect to `ticket.addrs`, perform TLS (when `ticket.is_tls`), and complete the RFC 6455 upgrade.
    ///
    /// Returns the connected stream and any negotiated `Sec-WebSocket-Protocol` value.
    pub async fn connect(
        ticket: &WsConnectionTicket,
        origin: Option<&str>,
        protocol: Option<&str>,
        tls_config: Arc<ClientConfig>,
    ) -> Result<(Self, Option<String>), NetError> {
        let tcp = dial_addrs(ticket).await?;
        let mut transport = if ticket.is_tls {
            let server_name = extract_server_name(&ticket.url)?;
            let connector = TlsConnector::from(tls_config);
            let tls = connector
                .connect(server_name, tcp)
                .await
                .map_err(|err| NetError::Http(format!("WebSocket TLS handshake failed: {err}")))?;
            WsTransport::Tls(Box::new(tls))
        } else {
            WsTransport::Plain(tcp)
        };

        let client_key = generate_client_key()?;
        let req = build_upgrade_request(&ticket.url, &client_key, origin, protocol)?;
        transport
            .write_all(req.as_bytes())
            .await
            .map_err(|err| NetError::Http(format!("WebSocket upgrade write failed: {err}")))?;
        transport
            .flush()
            .await
            .map_err(|err| NetError::Http(format!("WebSocket upgrade flush failed: {err}")))?;

        let (header_bytes, read_buf) = read_handshake_response(&mut transport).await?;
        let header_str = std::str::from_utf8(&header_bytes).map_err(|_| {
            NetError::Http("WebSocket upgrade response headers are not valid UTF-8".to_owned())
        })?;
        let selected_protocol = validate_upgrade_response(header_str, &client_key)?;

        Ok((
            Self {
                transport,
                read_buf,
            },
            selected_protocol,
        ))
    }

    /// Encode and send a masked client-to-server WebSocket frame.
    pub async fn send_frame(&mut self, frame: &WsFrame) -> Result<(), NetError> {
        let encoded = encode_client_frame_random(frame)?;
        self.transport
            .write_all(&encoded)
            .await
            .map_err(|err| NetError::Http(format!("WebSocket frame write failed: {err}")))?;
        self.transport
            .flush()
            .await
            .map_err(|err| NetError::Http(format!("WebSocket frame flush failed: {err}")))?;
        Ok(())
    }

    /// Receive the next server-to-client WebSocket frame, bounded by `max_frame_bytes`.
    ///
    /// Automatically replies with a matching `Pong` frame on incoming `Ping` frames.
    /// Returns `Ok(None)` on clean EOF with no partial trailing frame bytes.
    pub async fn recv_frame(
        &mut self,
        max_frame_bytes: usize,
    ) -> Result<Option<WsFrame>, NetError> {
        let mut chunk = [0u8; READ_CHUNK_BYTES];
        loop {
            if let Some((frame, consumed)) = decode_server_frame(&self.read_buf, max_frame_bytes)? {
                self.read_buf.drain(..consumed);
                if frame.opcode == WsOpcode::Ping {
                    let pong = WsFrame {
                        fin: true,
                        opcode: WsOpcode::Pong,
                        payload: frame.payload,
                    };
                    self.send_frame(&pong).await?;
                    continue;
                }
                return Ok(Some(frame));
            }

            let read = self
                .transport
                .read(&mut chunk)
                .await
                .map_err(|err| NetError::Http(format!("WebSocket frame read failed: {err}")))?;
            if read == 0 {
                if self.read_buf.is_empty() {
                    return Ok(None);
                }
                return Err(NetError::Http(
                    "unexpected EOF while reading WebSocket frame".to_owned(),
                ));
            }
            self.read_buf.extend_from_slice(&chunk[..read]);
        }
    }
}

async fn dial_addrs(ticket: &WsConnectionTicket) -> Result<TcpStream, NetError> {
    if ticket.addrs.is_empty() {
        return Err(NetError::Http(format!(
            "no resolved addresses available for WebSocket `{}`",
            ticket.url
        )));
    }
    let mut last_err = None;
    for addr in &ticket.addrs {
        match timeout(DEFAULT_CONNECT_TIMEOUT, TcpStream::connect(*addr)).await {
            Ok(Ok(stream)) => return Ok(stream),
            Ok(Err(err)) => last_err = Some(err.to_string()),
            Err(_) => last_err = Some(format!("connection to {addr} timed out")),
        }
    }
    let reason = last_err.unwrap_or_else(|| "unknown connection error".to_owned());
    Err(NetError::Http(format!(
        "WebSocket TCP connect failed for `{}`: {reason}",
        ticket.url
    )))
}

fn extract_server_name(raw_url: &str) -> Result<ServerName<'static>, NetError> {
    let url = Url::parse(raw_url).map_err(|err| NetError::InvalidUrl {
        url: raw_url.to_owned(),
        reason: err.to_string(),
    })?;
    let host_str = match url.host() {
        Some(Host::Domain(domain)) => domain.to_ascii_lowercase(),
        Some(Host::Ipv4(v4)) => v4.to_string(),
        Some(Host::Ipv6(v6)) => v6.to_string(),
        None => {
            return Err(NetError::InvalidUrl {
                url: raw_url.to_owned(),
                reason: "missing host for WebSocket TLS SNI".to_owned(),
            });
        }
    };
    ServerName::try_from(host_str).map_err(|err| NetError::InvalidUrl {
        url: raw_url.to_owned(),
        reason: format!("invalid TLS server name: {err}"),
    })
}

async fn read_handshake_response(
    transport: &mut WsTransport,
) -> Result<(Vec<u8>, Vec<u8>), NetError> {
    let mut buf = Vec::new();
    let mut chunk = [0u8; 1024];
    loop {
        if let Some(pos) = find_header_end(&buf) {
            let split = pos + 4;
            let remainder = buf.split_off(split);
            return Ok((buf, remainder));
        }
        if buf.len() >= MAX_HANDSHAKE_BYTES {
            return Err(NetError::ResponseTooLarge {
                limit: MAX_HANDSHAKE_BYTES,
            });
        }
        let read = transport
            .read(&mut chunk)
            .await
            .map_err(|err| NetError::Http(format!("WebSocket upgrade read failed: {err}")))?;
        if read == 0 {
            return Err(NetError::Http(
                "unexpected EOF during WebSocket upgrade handshake".to_owned(),
            ));
        }
        let remaining = MAX_HANDSHAKE_BYTES.saturating_sub(buf.len());
        if read > remaining {
            // Check whether `\r\n\r\n` finishes within the remaining header budget.
            buf.extend_from_slice(&chunk[..remaining]);
            if let Some(pos) = find_header_end(&buf) {
                let split = pos + 4;
                let mut remainder = buf.split_off(split);
                remainder.extend_from_slice(&chunk[remaining..read]);
                return Ok((buf, remainder));
            }
            return Err(NetError::ResponseTooLarge {
                limit: MAX_HANDSHAKE_BYTES,
            });
        }
        buf.extend_from_slice(&chunk[..read]);
    }
}

fn find_header_end(buf: &[u8]) -> Option<usize> {
    buf.windows(4).position(|w| w == b"\r\n\r\n")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::client_tls::default_tls_configs;
    use crate::websocket::broker::WsConnectionId;
    use crate::websocket::crypto::compute_accept_key;
    use tokio::net::TcpListener;

    fn encode_server_frame(opcode: WsOpcode, payload: &[u8]) -> Vec<u8> {
        let first = 0x80
            | match opcode {
                WsOpcode::Continuation => 0x0,
                WsOpcode::Text => 0x1,
                WsOpcode::Binary => 0x2,
                WsOpcode::Close => 0x8,
                WsOpcode::Ping => 0x9,
                WsOpcode::Pong => 0xA,
            };
        let mut out = vec![first, u8::try_from(payload.len()).unwrap_or(125)];
        out.extend_from_slice(payload);
        out
    }

    async fn read_masked_client_frame(stream: &mut TcpStream) -> (WsOpcode, Vec<u8>) {
        let mut hdr = [0u8; 2];
        let _ = stream.read_exact(&mut hdr).await.expect("read header");
        let opcode = match hdr[0] & 0x0F {
            0x1 => WsOpcode::Text,
            0x2 => WsOpcode::Binary,
            0x8 => WsOpcode::Close,
            0x9 => WsOpcode::Ping,
            0xA => WsOpcode::Pong,
            other => panic!("unexpected opcode {other}"),
        };
        assert_eq!(hdr[1] & 0x80, 0x80, "client frame must be masked");
        let len = usize::from(hdr[1] & 0x7F);
        let mut mask = [0u8; 4];
        let _ = stream.read_exact(&mut mask).await.expect("read mask");
        let mut payload = vec![0u8; len];
        let _ = stream.read_exact(&mut payload).await.expect("read payload");
        for (i, b) in payload.iter_mut().enumerate() {
            *b ^= mask[i % 4];
        }
        (opcode, payload)
    }

    async fn run_mock_ws_server(listener: TcpListener) {
        let (mut sock, _) = listener.accept().await.expect("accept");
        let mut req_buf = Vec::new();
        let mut tmp = [0u8; 1024];
        loop {
            let n = sock.read(&mut tmp).await.expect("read req");
            assert!(n > 0);
            req_buf.extend_from_slice(&tmp[..n]);
            if req_buf.windows(4).any(|w| w == b"\r\n\r\n") {
                break;
            }
        }
        let req_text = std::str::from_utf8(&req_buf).expect("utf8 req");
        assert!(req_text.contains("Origin: https://app.example\r\n"));
        assert!(req_text.contains("Sec-WebSocket-Protocol: chat\r\n"));
        let key = req_text
            .split("\r\n")
            .find_map(|line| line.strip_prefix("Sec-WebSocket-Key: "))
            .expect("client key");
        let accept = compute_accept_key(key.trim());

        // Send 101 response with a trailing text frame coalesced into the same write.
        let mut resp = format!(
            "HTTP/1.1 101 Switching Protocols\r\n\
             Upgrade: websocket\r\n\
             Connection: Upgrade\r\n\
             Sec-WebSocket-Accept: {accept}\r\n\
             Sec-WebSocket-Protocol: chat\r\n\r\n"
        )
        .into_bytes();
        resp.extend_from_slice(&encode_server_frame(WsOpcode::Text, b"welcome"));
        sock.write_all(&resp).await.expect("write 101 + welcome");

        // Receive text frame from client and echo binary frame back.
        let (op, data) = read_masked_client_frame(&mut sock).await;
        assert_eq!(op, WsOpcode::Text);
        assert_eq!(data, b"hello");
        sock.write_all(&encode_server_frame(WsOpcode::Binary, &[1, 2, 3, 4]))
            .await
            .expect("write binary");

        // Send ping, expect automatic pong, then send close frame.
        sock.write_all(&encode_server_frame(WsOpcode::Ping, b"ping-1"))
            .await
            .expect("write ping");
        let (op, data) = read_masked_client_frame(&mut sock).await;
        assert_eq!(op, WsOpcode::Pong);
        assert_eq!(data, b"ping-1");

        sock.write_all(&encode_server_frame(WsOpcode::Close, &[0x03, 0xE8]))
            .await
            .expect("write close");
        let (op, _) = read_masked_client_frame(&mut sock).await;
        assert_eq!(op, WsOpcode::Close);
    }

    #[tokio::test]
    async fn loopback_ws_handshake_frames_ping_pong_and_close() -> Result<(), NetError> {
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind loopback");
        let addr = listener.local_addr().expect("local addr");
        let server = tokio::spawn(run_mock_ws_server(listener));

        let ticket = WsConnectionTicket {
            id: WsConnectionId(1),
            profile_id: "p1".to_owned(),
            origin: format!("ws://127.0.0.1:{}", addr.port()),
            url: format!("ws://127.0.0.1:{}/ws", addr.port()),
            addrs: vec![addr],
            is_tls: false,
        };
        let (_, tls_config) = default_tls_configs()?;
        let (mut client, proto) = WsClientStream::connect(
            &ticket,
            Some("https://app.example"),
            Some("chat"),
            tls_config,
        )
        .await?;
        assert_eq!(proto.as_deref(), Some("chat"));

        // Coalesced frame read from `read_buf`.
        let welcome = client.recv_frame(1024).await?;
        assert_eq!(
            welcome,
            Some(WsFrame {
                fin: true,
                opcode: WsOpcode::Text,
                payload: b"welcome".to_vec(),
            })
        );

        // Send text, receive binary.
        client
            .send_frame(&WsFrame {
                fin: true,
                opcode: WsOpcode::Text,
                payload: b"hello".to_vec(),
            })
            .await?;
        let bin = client.recv_frame(1024).await?;
        assert_eq!(
            bin,
            Some(WsFrame {
                fin: true,
                opcode: WsOpcode::Binary,
                payload: vec![1, 2, 3, 4],
            })
        );

        // Ping is answered automatically with Pong; recv_frame returns the following Close frame.
        let close = client.recv_frame(1024).await?;
        assert_eq!(
            close,
            Some(WsFrame {
                fin: true,
                opcode: WsOpcode::Close,
                payload: vec![0x03, 0xE8],
            })
        );
        client
            .send_frame(&WsFrame {
                fin: true,
                opcode: WsOpcode::Close,
                payload: vec![0x03, 0xE8],
            })
            .await?;

        // Clean EOF after server closes.
        server.await.expect("server join");
        assert_eq!(client.recv_frame(1024).await?, None);
        Ok(())
    }
}
