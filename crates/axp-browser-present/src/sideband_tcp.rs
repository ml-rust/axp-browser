//! Cross-OS loopback TCP presentation sideband for visual viewers on Linux, macOS, and Windows.

use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4};
use std::time::Duration;

use subtle::ConstantTimeEq;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::tcp::{OwnedReadHalf, OwnedWriteHalf};
use tokio::net::{TcpListener, TcpStream};

use crate::capture::validate_canvas_budget;
use crate::error::PresentError;
use crate::sideband::{SIDEBAND_AUTH_TIMEOUT, SidebandFrameMeta, SidebandHello, ViewerInputEvent};

/// Byte length of the `u32` little-endian payload length prefix.
const FRAME_LEN_BYTES: usize = 4;

/// Maximum JSON control or metadata payload size on the TCP viewer sideband (256 KiB).
const MAX_TCP_SIDEBAND_META_BYTES: usize = 256 * 1024;

/// Host-side loopback TCP sideband listener and authenticated viewer session.
pub struct TcpSidebandServer {
    listener: TcpListener,
    local_addr: SocketAddr,
}

impl TcpSidebandServer {
    /// Bind strictly to `127.0.0.1:0` for loopback-only viewer connections.
    pub async fn bind_loopback() -> Result<Self, PresentError> {
        let addr = SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::LOCALHOST, 0));
        let listener = TcpListener::bind(addr)
            .await
            .map_err(|e| PresentError::Io(format!("bind tcp sideband listener: {e}")))?;
        let local_addr = listener
            .local_addr()
            .map_err(|e| PresentError::Io(format!("tcp sideband local_addr: {e}")))?;
        Ok(Self {
            listener,
            local_addr,
        })
    }

    /// Return the bound loopback socket address.
    #[must_use]
    pub fn local_addr(&self) -> SocketAddr {
        self.local_addr
    }

    /// Accept one loopback connection and authenticate `surface_token` in constant time
    /// within [`SIDEBAND_AUTH_TIMEOUT`].
    pub async fn accept_authenticated(
        &self,
        expected_token: &str,
    ) -> Result<TcpSidebandSession, PresentError> {
        self.accept_authenticated_with_timeout(expected_token, SIDEBAND_AUTH_TIMEOUT)
            .await
    }

    /// Accept one loopback connection and authenticate `surface_token` in constant time
    /// with an explicit `timeout`.
    pub async fn accept_authenticated_with_timeout(
        &self,
        expected_token: &str,
        timeout: Duration,
    ) -> Result<TcpSidebandSession, PresentError> {
        if expected_token.is_empty() {
            return Err(PresentError::AuthFailed("empty expected token"));
        }

        let (mut stream, peer) = self
            .listener
            .accept()
            .await
            .map_err(|e| PresentError::Io(format!("accept tcp sideband: {e}")))?;
        if !peer.ip().is_loopback() {
            return Err(PresentError::AuthFailed(
                "non-loopback sideband peer rejected",
            ));
        }

        let payload = tokio::time::timeout(timeout, read_len_prefixed(&mut stream))
            .await
            .map_err(|_| PresentError::AuthFailed("tcp sideband authentication timed out"))?
            .map_err(|_| PresentError::AuthFailed("invalid or unexpected hello frame"))?;

        let hello: SidebandHello = serde_json::from_slice(&payload)
            .map_err(|e| PresentError::Io(format!("invalid sideband hello: {e}")))?;
        let token_matches = bool::from(
            hello
                .surface_token
                .as_bytes()
                .ct_eq(expected_token.as_bytes()),
        );
        if !token_matches {
            return Err(PresentError::AuthFailed("surface token mismatch"));
        }

        let _ = stream.set_nodelay(true);
        Ok(TcpSidebandSession { stream })
    }
}

/// Authenticated host-side TCP sideband session for streaming frames and receiving input.
pub struct TcpSidebandSession {
    stream: TcpStream,
}

impl TcpSidebandSession {
    /// Transmit a frame header (`u32` LE len + JSON [`SidebandFrameMeta`]) followed by raw RGBA bytes.
    pub async fn send_frame(
        &mut self,
        meta: &SidebandFrameMeta,
        rgba: &[u8],
    ) -> Result<(), PresentError> {
        let expected_bytes = validate_canvas_budget(meta.width, meta.height)?;
        if meta.byte_len != expected_bytes || rgba.len() as u64 != expected_bytes {
            return Err(PresentError::InvalidBufferSize {
                expected: expected_bytes as usize,
                actual: rgba.len(),
            });
        }

        let meta_bytes = serde_json::to_vec(meta)
            .map_err(|e| PresentError::Io(format!("failed to encode frame meta: {e}")))?;
        write_len_prefixed(&mut self.stream, &meta_bytes).await?;
        self.stream
            .write_all(rgba)
            .await
            .map_err(|e| PresentError::Io(format!("write tcp sideband rgba: {e}")))?;
        self.stream
            .flush()
            .await
            .map_err(|e| PresentError::Io(format!("flush tcp sideband frame: {e}")))
    }

    /// Receive the next [`ViewerInputEvent`] sent by the viewer.
    pub async fn recv_input(&mut self) -> Result<ViewerInputEvent, PresentError> {
        let payload = read_len_prefixed(&mut self.stream).await?;
        serde_json::from_slice(&payload)
            .map_err(|e| PresentError::Io(format!("invalid viewer input event: {e}")))
    }
}

/// Viewer-side cross-OS loopback TCP presentation sideband client.
pub struct TcpSidebandClient {
    stream: TcpStream,
}

/// Read-half of a split [`TcpSidebandClient`] for concurrent frame reception.
pub struct TcpSidebandReader {
    stream: OwnedReadHalf,
}

impl TcpSidebandReader {
    /// Receive the next frame metadata and its raw RGBA8 pixel buffer.
    pub async fn recv_frame(&mut self) -> Result<(SidebandFrameMeta, Vec<u8>), PresentError> {
        recv_tcp_frame(&mut self.stream).await
    }
}

/// Write-half of a split [`TcpSidebandClient`] for concurrent input transmission.
pub struct TcpSidebandWriter {
    stream: OwnedWriteHalf,
}

impl TcpSidebandWriter {
    /// Send a [`ViewerInputEvent`] back to the host.
    pub async fn send_input(&mut self, event: &ViewerInputEvent) -> Result<(), PresentError> {
        send_tcp_input(&mut self.stream, event).await
    }
}

impl TcpSidebandClient {
    /// Connect to a loopback `addr` and send the initial `SidebandHello` token greeting.
    pub async fn connect_authenticated(
        addr: SocketAddr,
        surface_token: &str,
    ) -> Result<Self, PresentError> {
        if !addr.ip().is_loopback() {
            return Err(PresentError::AuthFailed(
                "tcp sideband target must be loopback",
            ));
        }
        if surface_token.is_empty() {
            return Err(PresentError::AuthFailed("empty surface token"));
        }

        let mut stream = TcpStream::connect(addr)
            .await
            .map_err(|e| PresentError::Io(format!("connect tcp sideband {addr}: {e}")))?;
        let _ = stream.set_nodelay(true);

        let hello = SidebandHello {
            surface_token: surface_token.to_owned(),
        };
        let payload = serde_json::to_vec(&hello)
            .map_err(|e| PresentError::Io(format!("failed to encode sideband hello: {e}")))?;
        write_len_prefixed(&mut stream, &payload).await?;
        stream
            .flush()
            .await
            .map_err(|e| PresentError::Io(format!("flush tcp sideband hello: {e}")))?;
        Ok(Self { stream })
    }

    /// Split this client into independent read and write halves for cancel-safe concurrent I/O.
    #[must_use]
    pub fn into_split(self) -> (TcpSidebandReader, TcpSidebandWriter) {
        let (read_half, write_half) = self.stream.into_split();
        (
            TcpSidebandReader { stream: read_half },
            TcpSidebandWriter { stream: write_half },
        )
    }

    /// Receive the next frame metadata and its raw RGBA8 pixel buffer.
    pub async fn recv_frame(&mut self) -> Result<(SidebandFrameMeta, Vec<u8>), PresentError> {
        recv_tcp_frame(&mut self.stream).await
    }

    /// Send a [`ViewerInputEvent`] back to the host.
    pub async fn send_input(&mut self, event: &ViewerInputEvent) -> Result<(), PresentError> {
        send_tcp_input(&mut self.stream, event).await
    }
}

async fn recv_tcp_frame<R: AsyncReadExt + Unpin>(
    stream: &mut R,
) -> Result<(SidebandFrameMeta, Vec<u8>), PresentError> {
    let meta_bytes = read_len_prefixed(stream).await?;
    let meta: SidebandFrameMeta = serde_json::from_slice(&meta_bytes)
        .map_err(|e| PresentError::Io(format!("invalid frame meta: {e}")))?;
    let expected_bytes = validate_canvas_budget(meta.width, meta.height)?;
    if meta.byte_len != expected_bytes {
        return Err(PresentError::InvalidBufferSize {
            expected: expected_bytes as usize,
            actual: meta.byte_len as usize,
        });
    }
    let expected_len = usize::try_from(expected_bytes)
        .map_err(|_| PresentError::Io("frame byte length overflow".to_owned()))?;
    let mut rgba = vec![0u8; expected_len];
    stream
        .read_exact(&mut rgba)
        .await
        .map_err(|e| PresentError::Io(format!("read tcp sideband rgba: {e}")))?;
    Ok((meta, rgba))
}

async fn send_tcp_input<W: AsyncWriteExt + Unpin>(
    stream: &mut W,
    event: &ViewerInputEvent,
) -> Result<(), PresentError> {
    let payload = serde_json::to_vec(event)
        .map_err(|e| PresentError::Io(format!("failed to encode viewer input: {e}")))?;
    write_len_prefixed(stream, &payload).await?;
    stream
        .flush()
        .await
        .map_err(|e| PresentError::Io(format!("flush tcp sideband input: {e}")))
}

async fn write_len_prefixed<W: AsyncWriteExt + Unpin>(
    stream: &mut W,
    payload: &[u8],
) -> Result<(), PresentError> {
    if payload.is_empty() || payload.len() > MAX_TCP_SIDEBAND_META_BYTES {
        return Err(PresentError::Io(format!(
            "invalid tcp sideband payload length: {}",
            payload.len()
        )));
    }
    let len = u32::try_from(payload.len())
        .map_err(|_| PresentError::Io("tcp sideband payload length overflow".to_owned()))?;
    stream
        .write_all(&len.to_le_bytes())
        .await
        .map_err(|e| PresentError::Io(format!("write tcp sideband len: {e}")))?;
    stream
        .write_all(payload)
        .await
        .map_err(|e| PresentError::Io(format!("write tcp sideband payload: {e}")))
}

async fn read_len_prefixed<R: AsyncReadExt + Unpin>(
    stream: &mut R,
) -> Result<Vec<u8>, PresentError> {
    let mut prefix = [0u8; FRAME_LEN_BYTES];
    stream
        .read_exact(&mut prefix)
        .await
        .map_err(|e| PresentError::Io(format!("read tcp sideband len: {e}")))?;
    let payload_len = usize::try_from(u32::from_le_bytes(prefix))
        .map_err(|_| PresentError::Io("tcp sideband frame length overflow".to_owned()))?;
    if payload_len == 0 || payload_len > MAX_TCP_SIDEBAND_META_BYTES {
        return Err(PresentError::Io(format!(
            "invalid tcp sideband frame length: {payload_len}"
        )));
    }
    let mut payload = vec![0u8; payload_len];
    stream
        .read_exact(&mut payload)
        .await
        .map_err(|e| PresentError::Io(format!("read tcp sideband payload: {e}")))?;
    Ok(payload)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::surface::DamageRect;
    use axp_browser_proto::{DevToolsPerfMetrics, DevToolsSnapshot};

    #[tokio::test]
    async fn tcp_sideband_authenticates_and_round_trips_frame_devtools_and_input() {
        let server = TcpSidebandServer::bind_loopback().await.expect("bind");
        let addr = server.local_addr();
        assert!(addr.ip().is_loopback());

        let token = "unit-21-tcp-token";
        let accept_task = tokio::spawn(async move { server.accept_authenticated(token).await });

        let mut client = TcpSidebandClient::connect_authenticated(addr, token)
            .await
            .expect("client connect");
        let mut session = accept_task.await.expect("join").expect("server accept");

        let rgba = [0x10u8, 0x20, 0x30, 0xFF, 0x40, 0x50, 0x60, 0xFF];
        let mut snap = DevToolsSnapshot {
            url: "https://example.com".to_owned(),
            title: "Example".to_owned(),
            perf: DevToolsPerfMetrics {
                dom_nodes: 4,
                layout_us: 120,
                paint_us: 240,
                script_us: 15,
                frame_bytes: rgba.len() as u64,
            },
            ..DevToolsSnapshot::default()
        };
        snap.push_css_rule("body { color: black; }".to_owned());

        let meta = SidebandFrameMeta {
            frame_id: 9,
            viewport_revision: 2,
            width: 2,
            height: 1,
            damage: DamageRect {
                x: 0,
                y: 0,
                width: 2,
                height: 1,
            },
            byte_len: rgba.len() as u64,
            devtools: Some(snap.clone()),
        };

        session.send_frame(&meta, &rgba).await.expect("send frame");
        let (recv_meta, recv_rgba) = client.recv_frame().await.expect("recv frame");
        assert_eq!(recv_meta, meta);
        assert_eq!(recv_rgba, rgba);
        assert_eq!(recv_meta.devtools, Some(snap));

        let ev = ViewerInputEvent::PointerDown {
            x: 12,
            y: 34,
            button: 0,
        };
        client.send_input(&ev).await.expect("send input");
        let recv_ev = session.recv_input().await.expect("recv input");
        assert_eq!(recv_ev, ev);
    }

    #[tokio::test]
    async fn tcp_sideband_rejects_wrong_token() {
        let server = TcpSidebandServer::bind_loopback().await.expect("bind");
        let addr = server.local_addr();

        let accept_task = tokio::spawn(async move {
            server
                .accept_authenticated_with_timeout("expected-secret", Duration::from_secs(2))
                .await
        });
        let _client = TcpSidebandClient::connect_authenticated(addr, "wrong-secret")
            .await
            .expect("connect");

        let res = accept_task.await.expect("join");
        assert!(matches!(res, Err(PresentError::AuthFailed(_))));
    }
}
