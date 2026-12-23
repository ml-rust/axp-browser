//! Authenticated `AF_UNIX` `memfd` presentation sideband for visual viewers.

#[cfg(target_os = "linux")]
use axp_browser_proto::{HostEvent, MAX_HOST_EVENT_BYTES};

#[cfg(target_os = "linux")]
use crate::sideband_protocol::{
    SIDEBAND_AUTH_TIMEOUT, SidebandFrameMeta, SidebandHello, SidebandHostPacket,
    SidebandHostPacketRef, SidebandReceivedPacket, ViewerInputEvent,
};

#[cfg(target_os = "linux")]
use std::collections::VecDeque;
#[cfg(target_os = "linux")]
use std::fs::File;
#[cfg(target_os = "linux")]
use std::os::fd::{AsRawFd, OwnedFd, RawFd};
#[cfg(target_os = "linux")]
use std::os::unix::fs::{FileTypeExt, MetadataExt};
#[cfg(target_os = "linux")]
use std::path::Path;
#[cfg(target_os = "linux")]
use std::sync::Arc;
#[cfg(target_os = "linux")]
use std::time::Duration;

#[cfg(target_os = "linux")]
use axp_browser_ipc::{SealedMemfdMap, peer_uid, recv_with_fds, send_with_fds};
#[cfg(target_os = "linux")]
use subtle::ConstantTimeEq;
#[cfg(target_os = "linux")]
use tokio::net::UnixStream;

#[cfg(target_os = "linux")]
use crate::capture::validate_canvas_budget;
#[cfg(target_os = "linux")]
use crate::error::PresentError;

/// Byte length of the `u32` little-endian frame length prefix.
#[cfg(target_os = "linux")]
const FRAME_LEN_BYTES: usize = 4;

/// Maximum JSON control or metadata payload size on the viewer sideband (64 KiB).
#[cfg(target_os = "linux")]
const MAX_SIDEBAND_MSG_BYTES: usize = 64 * 1024;

/// Maximum buffered unread bytes allowed per sideband connection.
#[cfg(target_os = "linux")]
const MAX_SIDEBAND_READ_BUF: usize = MAX_SIDEBAND_MSG_BYTES + 16;

/// Maximum queued `SCM_RIGHTS` file descriptors allowed per sideband connection.
#[cfg(target_os = "linux")]
const MAX_SIDEBAND_PENDING_FDS: usize = 4;

/// Extract the effective UID (second column of `Uid:`) from `/proc/self/status`.
#[cfg(target_os = "linux")]
fn parse_effective_uid(status: &str) -> Result<u32, PresentError> {
    for line in status.lines() {
        if let Some(rest) = line.strip_prefix("Uid:") {
            let euid = rest
                .split_whitespace()
                .nth(1)
                .ok_or(PresentError::AuthFailed(
                    "malformed Uid line in /proc/self/status",
                ))?
                .parse::<u32>()
                .map_err(|_| {
                    PresentError::AuthFailed("invalid effective uid in /proc/self/status")
                })?;
            return Ok(euid);
        }
    }
    Err(PresentError::AuthFailed(
        "missing Uid line in /proc/self/status",
    ))
}

/// Check that a sideband socket parent directory is a non-symlink, owned by the
/// current effective UID, and restricted to mode `0o700`.
#[cfg(target_os = "linux")]
pub fn validate_sideband_dir(dir: &Path) -> Result<(), PresentError> {
    let meta = std::fs::symlink_metadata(dir)
        .map_err(|e| PresentError::Io(format!("stat sideband dir {}: {e}", dir.display())))?;
    let file_type = meta.file_type();
    if file_type.is_symlink() {
        return Err(PresentError::AuthFailed(
            "sideband directory must not be a symlink",
        ));
    }
    if !file_type.is_dir() {
        return Err(PresentError::AuthFailed(
            "sideband path must be a directory",
        ));
    }

    let status = std::fs::read_to_string("/proc/self/status")
        .map_err(|e| PresentError::Io(format!("read /proc/self/status: {e}")))?;
    let euid = parse_effective_uid(&status)?;
    if meta.uid() != euid {
        return Err(PresentError::AuthFailed(
            "sideband directory owner does not match effective uid",
        ));
    }

    if (meta.mode() & 0o7777) != 0o700 {
        return Err(PresentError::AuthFailed(
            "sideband directory permissions must be 0700",
        ));
    }

    Ok(())
}

/// Verify that the connected Unix peer's kernel `SO_PEERCRED` UID matches `expected_uid`.
#[cfg(target_os = "linux")]
pub fn verify_peer_uid(stream: &UnixStream, expected_uid: u32) -> Result<(), PresentError> {
    let actual_uid = peer_uid(stream).map_err(|e| PresentError::Ipc(e.to_string()))?;
    if actual_uid != expected_uid {
        return Err(PresentError::AuthFailed("peer uid mismatch"));
    }
    Ok(())
}

/// Validate the parent directory of `path` with [`validate_sideband_dir`], reject symlinks or
/// non-socket files at `path`, unlink any stale Unix socket at `path`, and bind a
/// `tokio::net::UnixListener`.
#[cfg(target_os = "linux")]
pub fn bind_validated_listener(path: &Path) -> Result<tokio::net::UnixListener, PresentError> {
    let parent =
        path.parent()
            .filter(|p| !p.as_os_str().is_empty())
            .ok_or(PresentError::AuthFailed(
                "sideband socket path must have a parent directory",
            ))?;
    validate_sideband_dir(parent)?;
    match std::fs::symlink_metadata(path) {
        Ok(meta) => {
            let file_type = meta.file_type();
            if file_type.is_symlink() {
                return Err(PresentError::AuthFailed(
                    "sideband socket path must not be a symlink",
                ));
            }
            if file_type.is_socket() {
                std::fs::remove_file(path).map_err(|e| {
                    PresentError::Io(format!(
                        "remove stale sideband socket {}: {e}",
                        path.display()
                    ))
                })?;
            } else {
                return Err(PresentError::AuthFailed(
                    "sideband socket path exists and is not a unix socket",
                ));
            }
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
        Err(err) => {
            return Err(PresentError::Io(format!(
                "stat sideband socket {}: {err}",
                path.display()
            )));
        }
    }
    tokio::net::UnixListener::bind(path)
        .map_err(|e| PresentError::Io(format!("bind sideband listener {}: {e}", path.display())))
}

/// Allocate an anonymous Linux `memfd`, write `rgba`, rewind to offset 0, and
/// apply `SEAL_SHRINK | SEAL_GROW | SEAL_WRITE | SEAL_SEAL`.
#[cfg(target_os = "linux")]
pub fn create_frame_memfd(rgba: &[u8]) -> Result<OwnedFd, PresentError> {
    SealedMemfdMap::create_sealed(c"axp-frame", rgba).map_err(|e| PresentError::Io(e.to_string()))
}

#[cfg(target_os = "linux")]
struct SidebandChannel {
    stream: Arc<UnixStream>,
    read_buf: Vec<u8>,
    read_scratch: Vec<u8>,
    pending_fds: VecDeque<OwnedFd>,
}

#[cfg(target_os = "linux")]
impl SidebandChannel {
    fn new(stream: UnixStream) -> Self {
        Self {
            stream: Arc::new(stream),
            read_buf: Vec::new(),
            read_scratch: Vec::new(),
            pending_fds: VecDeque::new(),
        }
    }

    fn split_writer(&self) -> SidebandWriter {
        SidebandWriter {
            stream: Arc::clone(&self.stream),
        }
    }

    async fn write_framed(&self, payload: &[u8], fds: &[RawFd]) -> Result<(), PresentError> {
        write_framed_unix(&self.stream, payload, fds).await
    }

    async fn read_into_buf(&mut self) -> Result<(), PresentError> {
        if self.read_buf.len() >= MAX_SIDEBAND_READ_BUF {
            self.pending_fds.clear();
            return Err(PresentError::Protocol(format!(
                "sideband read buffer cap exceeded ({MAX_SIDEBAND_READ_BUF} bytes)"
            )));
        }
        if self.pending_fds.len() > MAX_SIDEBAND_PENDING_FDS {
            self.pending_fds.clear();
            return Err(PresentError::Protocol(format!(
                "sideband pending fd cap exceeded ({MAX_SIDEBAND_PENDING_FDS})"
            )));
        }
        let remaining = MAX_SIDEBAND_READ_BUF - self.read_buf.len();
        let chunk_len = remaining.min(MAX_SIDEBAND_MSG_BYTES);
        if self.read_scratch.len() < chunk_len {
            self.read_scratch.resize(chunk_len, 0);
        }
        let (n, fds) = recv_with_fds(&self.stream, &mut self.read_scratch[..chunk_len])
            .await
            .map_err(|e| PresentError::Ipc(e.to_string()))?;
        if n == 0 {
            drop(fds);
            return Err(PresentError::Io("sideband closed".to_string()));
        }
        let total_fds = self.pending_fds.len().saturating_add(fds.len());
        if total_fds > MAX_SIDEBAND_PENDING_FDS {
            drop(fds);
            self.pending_fds.clear();
            return Err(PresentError::Protocol(format!(
                "sideband pending fd cap exceeded: {total_fds} > {MAX_SIDEBAND_PENDING_FDS}"
            )));
        }
        if self.read_buf.len().saturating_add(n) > MAX_SIDEBAND_READ_BUF {
            drop(fds);
            self.pending_fds.clear();
            return Err(PresentError::Protocol(format!(
                "sideband read buffer cap exceeded ({MAX_SIDEBAND_READ_BUF} bytes)"
            )));
        }
        self.read_buf.extend_from_slice(&self.read_scratch[..n]);
        self.pending_fds.extend(fds);
        Ok(())
    }

    async fn read_framed_payload(&mut self) -> Result<Vec<u8>, PresentError> {
        while self.read_buf.len() < FRAME_LEN_BYTES {
            self.read_into_buf().await?;
        }

        let len_bytes = [
            self.read_buf[0],
            self.read_buf[1],
            self.read_buf[2],
            self.read_buf[3],
        ];
        let payload_len = u32::from_le_bytes(len_bytes) as usize;
        if payload_len == 0 || payload_len > MAX_SIDEBAND_MSG_BYTES {
            return Err(PresentError::Io(format!(
                "invalid sideband frame length: {payload_len}"
            )));
        }

        let total_len = FRAME_LEN_BYTES + payload_len;
        while self.read_buf.len() < total_len {
            self.read_into_buf().await?;
        }

        let payload = self.read_buf[FRAME_LEN_BYTES..total_len].to_vec();
        self.read_buf.drain(..total_len);
        Ok(payload)
    }

    async fn read_framed(
        &mut self,
        expected_fds: usize,
    ) -> Result<(Vec<u8>, Vec<OwnedFd>), PresentError> {
        let payload = self.read_framed_payload().await?;

        if expected_fds == 0 {
            if !self.pending_fds.is_empty() {
                let actual = self.pending_fds.len();
                self.pending_fds.clear();
                return Err(PresentError::Ipc(format!(
                    "unexpected attached fds: {actual}"
                )));
            }
            return Ok((payload, Vec::new()));
        }

        if self.pending_fds.len() < expected_fds {
            return Err(PresentError::Ipc(format!(
                "expected at least {expected_fds} attached fd(s), got {}",
                self.pending_fds.len()
            )));
        }

        let mut fds = Vec::with_capacity(expected_fds);
        for _ in 0..expected_fds {
            if let Some(fd) = self.pending_fds.pop_front() {
                fds.push(fd);
            }
        }
        Ok((payload, fds))
    }
}

/// Host-side authenticated presentation sideband endpoint.
#[cfg(target_os = "linux")]
pub struct SidebandServer {
    channel: SidebandChannel,
}

#[cfg(target_os = "linux")]
impl SidebandServer {
    /// Authenticate an incoming viewer socket using kernel `SO_PEERCRED` UID
    /// checks and constant-time `surface_token` matching within [`SIDEBAND_AUTH_TIMEOUT`].
    pub async fn authenticate_viewer(
        stream: UnixStream,
        expected_token: &str,
        expected_uid: u32,
    ) -> Result<Self, PresentError> {
        Self::authenticate_with_timeout(stream, expected_token, expected_uid, SIDEBAND_AUTH_TIMEOUT)
            .await
    }

    /// Authenticate an incoming viewer socket using kernel `SO_PEERCRED` UID
    /// checks and constant-time `surface_token` matching with an explicit `timeout`.
    pub async fn authenticate_with_timeout(
        stream: UnixStream,
        expected_token: &str,
        expected_uid: u32,
        timeout: Duration,
    ) -> Result<Self, PresentError> {
        if expected_token.is_empty() {
            return Err(PresentError::AuthFailed("empty expected token"));
        }

        verify_peer_uid(&stream, expected_uid)?;

        let mut channel = SidebandChannel::new(stream);
        let (payload, _) = tokio::time::timeout(timeout, channel.read_framed(0))
            .await
            .map_err(|_| PresentError::AuthFailed("sideband authentication timed out"))?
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

        Ok(Self { channel })
    }

    /// Authenticate an incoming viewer socket using kernel `SO_PEERCRED` UID checks and
    /// constant-time matching against `candidates`, returning `(server, matched_id)`.
    pub async fn authenticate_viewer_matching<T>(
        stream: UnixStream,
        candidates: &[(T, String)],
        expected_uid: u32,
    ) -> Result<(Self, T), PresentError>
    where
        T: Clone,
    {
        Self::authenticate_matching_with_timeout(
            stream,
            candidates,
            expected_uid,
            SIDEBAND_AUTH_TIMEOUT,
        )
        .await
    }

    /// Authenticate an incoming viewer socket against `candidates` with an explicit `timeout`.
    pub async fn authenticate_matching_with_timeout<T>(
        stream: UnixStream,
        candidates: &[(T, String)],
        expected_uid: u32,
        timeout: Duration,
    ) -> Result<(Self, T), PresentError>
    where
        T: Clone,
    {
        if candidates.is_empty() {
            return Err(PresentError::AuthFailed("no active surface tokens"));
        }

        verify_peer_uid(&stream, expected_uid)?;

        let mut channel = SidebandChannel::new(stream);
        let (payload, _) = tokio::time::timeout(timeout, channel.read_framed(0))
            .await
            .map_err(|_| PresentError::AuthFailed("sideband authentication timed out"))?
            .map_err(|_| PresentError::AuthFailed("invalid or unexpected hello frame"))?;

        let hello: SidebandHello = serde_json::from_slice(&payload)
            .map_err(|e| PresentError::Io(format!("invalid sideband hello: {e}")))?;
        let presented = hello.surface_token.as_bytes();
        let mut matched: Option<T> = None;
        for (id, expected_token) in candidates {
            let is_eq = bool::from(presented.ct_eq(expected_token.as_bytes()));
            if !expected_token.is_empty() && is_eq && matched.is_none() {
                matched = Some(id.clone());
            }
        }
        let Some(id) = matched else {
            return Err(PresentError::AuthFailed("surface token mismatch"));
        };

        Ok((Self { channel }, id))
    }

    /// Create a sealed `memfd` containing `rgba` and transmit `meta` alongside
    /// the descriptor over `SCM_RIGHTS`.
    pub async fn send_frame(
        &self,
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

        let fd = create_frame_memfd(rgba)?;
        let packet = SidebandHostPacketRef::Frame(meta);
        let payload = serde_json::to_vec(&packet)
            .map_err(|e| PresentError::Io(format!("failed to encode frame packet: {e}")))?;
        self.channel.write_framed(&payload, &[fd.as_raw_fd()]).await
    }

    /// Transmit an asynchronous [`HostEvent`] over the sideband without attaching any fd.
    pub async fn send_event(&self, event: &HostEvent) -> Result<(), PresentError> {
        let packet = SidebandHostPacketRef::Event(event);
        let payload = serde_json::to_vec(&packet)
            .map_err(|e| PresentError::Io(format!("failed to encode host event: {e}")))?;
        if payload.len() > MAX_HOST_EVENT_BYTES {
            return Err(PresentError::Protocol(format!(
                "host event payload exceeds {MAX_HOST_EVENT_BYTES} bytes: {}",
                payload.len()
            )));
        }
        self.channel.write_framed(&payload, &[]).await
    }

    /// Receive the next input event or frame acknowledgement from the viewer.
    pub async fn recv_input(&mut self) -> Result<ViewerInputEvent, PresentError> {
        let (payload, _) = self.channel.read_framed(0).await?;
        serde_json::from_slice(&payload)
            .map_err(|e| PresentError::Io(format!("invalid viewer input event: {e}")))
    }
}

/// Viewer-side authenticated presentation sideband endpoint.
#[cfg(target_os = "linux")]
pub struct SidebandClient {
    channel: SidebandChannel,
}

/// Read-half of a split [`SidebandClient`] for concurrent frame reception.
#[cfg(target_os = "linux")]
pub struct SidebandReader {
    channel: SidebandChannel,
}

#[cfg(target_os = "linux")]
impl SidebandReader {
    /// Receive the next host packet (either a frame with sealed `memfd` or a [`HostEvent`]).
    pub async fn recv_packet(&mut self) -> Result<SidebandReceivedPacket, PresentError> {
        recv_packet_from_channel(&mut self.channel).await
    }

    /// Receive the next frame metadata and its attached sealed `memfd`.
    pub async fn recv_frame(&mut self) -> Result<(SidebandFrameMeta, OwnedFd), PresentError> {
        match self.recv_packet().await? {
            SidebandReceivedPacket::Frame(meta, fd) => Ok((meta, fd)),
            SidebandReceivedPacket::Event(_) => Err(PresentError::Protocol(
                "expected frame packet, received host event".to_string(),
            )),
        }
    }
}

/// Write-half of a split [`SidebandClient`] for concurrent input transmission.
#[cfg(target_os = "linux")]
pub struct SidebandWriter {
    stream: Arc<UnixStream>,
}

#[cfg(target_os = "linux")]
impl SidebandWriter {
    /// Send an input event or frame acknowledgement back to the host.
    pub async fn send_input(&self, event: &ViewerInputEvent) -> Result<(), PresentError> {
        let payload = serde_json::to_vec(event)
            .map_err(|e| PresentError::Io(format!("failed to encode viewer input: {e}")))?;
        write_framed_unix(&self.stream, &payload, &[]).await
    }
}

#[cfg(target_os = "linux")]
async fn write_framed_unix(
    stream: &UnixStream,
    payload: &[u8],
    fds: &[RawFd],
) -> Result<(), PresentError> {
    if payload.is_empty() || payload.len() > MAX_SIDEBAND_MSG_BYTES {
        return Err(PresentError::Io(format!(
            "invalid sideband payload length: {}",
            payload.len()
        )));
    }

    let len_prefix = (payload.len() as u32).to_le_bytes();
    let mut frame = Vec::with_capacity(FRAME_LEN_BYTES + payload.len());
    frame.extend_from_slice(&len_prefix);
    frame.extend_from_slice(payload);

    let mut offset = 0usize;
    let mut attach_fds = fds;
    while offset < frame.len() {
        let sent = send_with_fds(stream, &frame[offset..], attach_fds)
            .await
            .map_err(|e| PresentError::Ipc(e.to_string()))?;
        if sent == 0 {
            return Err(PresentError::Io("sideband closed during write".to_string()));
        }
        offset += sent;
        attach_fds = &[];
    }
    Ok(())
}

#[cfg(target_os = "linux")]
async fn recv_packet_from_channel(
    channel: &mut SidebandChannel,
) -> Result<SidebandReceivedPacket, PresentError> {
    let payload = channel.read_framed_payload().await?;
    let packet: SidebandHostPacket = serde_json::from_slice(&payload)
        .map_err(|e| PresentError::Io(format!("invalid host packet: {e}")))?;
    match packet {
        SidebandHostPacket::Event(event) => {
            let unexpected_fd = if channel.read_buf.is_empty() {
                true
            } else if channel.read_buf.len() >= FRAME_LEN_BYTES {
                let next_len = u32::from_le_bytes([
                    channel.read_buf[0],
                    channel.read_buf[1],
                    channel.read_buf[2],
                    channel.read_buf[3],
                ]) as usize;
                let frame_end = FRAME_LEN_BYTES.saturating_add(next_len);
                channel.read_buf.len() >= frame_end
                    && !serde_json::from_slice::<SidebandHostPacket>(
                        &channel.read_buf[FRAME_LEN_BYTES..frame_end],
                    )
                    .is_ok_and(|pkt| matches!(pkt, SidebandHostPacket::Frame(_)))
            } else {
                false
            };
            if !channel.pending_fds.is_empty() && unexpected_fd {
                channel.pending_fds.clear();
                return Err(PresentError::Ipc(
                    "unexpected attached fd on host event packet".to_string(),
                ));
            }
            if payload.len() > MAX_HOST_EVENT_BYTES {
                return Err(PresentError::Protocol(format!(
                    "host event payload exceeds {MAX_HOST_EVENT_BYTES} bytes: {}",
                    payload.len()
                )));
            }
            Ok(SidebandReceivedPacket::Event(event))
        }
        SidebandHostPacket::Frame(meta) => {
            while channel.pending_fds.is_empty() {
                channel.read_into_buf().await?;
            }
            let fd = channel
                .pending_fds
                .pop_front()
                .ok_or_else(|| PresentError::Ipc("missing frame memfd".to_string()))?;

            let expected_bytes = validate_canvas_budget(meta.width, meta.height)?;
            if meta.byte_len != expected_bytes {
                drop(fd);
                return Err(PresentError::InvalidBufferSize {
                    expected: expected_bytes as usize,
                    actual: meta.byte_len as usize,
                });
            }

            let file = File::from(fd);
            let actual_len = file
                .metadata()
                .map_err(|e| PresentError::Io(e.to_string()))?
                .len();
            if actual_len != meta.byte_len {
                return Err(PresentError::InvalidBufferSize {
                    expected: meta.byte_len as usize,
                    actual: actual_len as usize,
                });
            }
            Ok(SidebandReceivedPacket::Frame(meta, OwnedFd::from(file)))
        }
    }
}

#[cfg(target_os = "linux")]
impl SidebandClient {
    /// Send the initial `SidebandHello` token greeting over `stream`.
    pub async fn connect_authenticated(
        stream: UnixStream,
        surface_token: &str,
    ) -> Result<Self, PresentError> {
        let hello = SidebandHello {
            surface_token: surface_token.to_string(),
        };
        let payload = serde_json::to_vec(&hello)
            .map_err(|e| PresentError::Io(format!("failed to encode sideband hello: {e}")))?;
        let channel = SidebandChannel::new(stream);
        channel.write_framed(&payload, &[]).await?;
        Ok(Self { channel })
    }

    /// Split this client into independent read and write halves for cancel-safe concurrent I/O.
    #[must_use]
    pub fn into_split(self) -> (SidebandReader, SidebandWriter) {
        let writer = self.channel.split_writer();
        (
            SidebandReader {
                channel: self.channel,
            },
            writer,
        )
    }

    /// Receive the next host packet (either a frame with sealed `memfd` or a [`HostEvent`]).
    pub async fn recv_packet(&mut self) -> Result<SidebandReceivedPacket, PresentError> {
        recv_packet_from_channel(&mut self.channel).await
    }

    /// Receive the next frame metadata and its attached sealed `memfd`.
    pub async fn recv_frame(&mut self) -> Result<(SidebandFrameMeta, OwnedFd), PresentError> {
        match self.recv_packet().await? {
            SidebandReceivedPacket::Frame(meta, fd) => Ok((meta, fd)),
            SidebandReceivedPacket::Event(_) => Err(PresentError::Protocol(
                "expected frame packet, received host event".to_string(),
            )),
        }
    }

    /// Send an input event or frame acknowledgement back to the host.
    pub async fn send_input(&self, event: &ViewerInputEvent) -> Result<(), PresentError> {
        let payload = serde_json::to_vec(event)
            .map_err(|e| PresentError::Io(format!("failed to encode viewer input: {e}")))?;
        self.channel.write_framed(&payload, &[]).await
    }
}

#[cfg(test)]
mod tests {
    #[cfg(target_os = "linux")]
    use super::*;
    #[cfg(target_os = "linux")]
    use crate::{DamageRect, MemfdSurfaceTransport, SealedMemfdMap, SharedSurfaceTransport};

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn sideband_frame_maps_via_reexported_sealed_memfd() {
        let (server_stream, client_stream) = UnixStream::pair().expect("socketpair");
        let uid = peer_uid(&server_stream).expect("peer uid");
        let token = "unit-5-sideband-token";

        let server_task = tokio::spawn(async move {
            SidebandServer::authenticate_viewer(server_stream, token, uid).await
        });
        let mut client = SidebandClient::connect_authenticated(client_stream, token)
            .await
            .expect("client auth");
        let server = server_task.await.expect("join").expect("server auth");

        let rgba = [0xAAu8, 0xBB, 0xCC, 0xFF, 0x11, 0x22, 0x33, 0xFF];
        let meta = SidebandFrameMeta {
            frame_id: 7,
            viewport_revision: 3,
            width: 2,
            height: 1,
            damage: DamageRect {
                x: 0,
                y: 0,
                width: 2,
                height: 1,
            },
            byte_len: rgba.len() as u64,
            devtools: None,
        };
        server.send_frame(&meta, &rgba).await.expect("send frame");
        let (recv_meta, fd) = client.recv_frame().await.expect("recv frame");
        assert_eq!(recv_meta, meta);

        let mapped = SealedMemfdMap::from_fd(fd, rgba.len()).expect("map sealed frame");
        assert_eq!(mapped.as_slice(), &rgba);

        let transport = MemfdSurfaceTransport;
        let round_trip_fd = transport.create_sealed(&rgba).expect("create via trait");
        let round_trip_map = transport
            .map_read_only(round_trip_fd, rgba.len())
            .expect("map via trait");
        assert_eq!(round_trip_map.as_slice(), &rgba);
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn bind_validated_listener_unlinks_stale_socket_and_rejects_symlink() {
        use std::os::unix::fs::PermissionsExt as _;
        use std::time::{SystemTime, UNIX_EPOCH};

        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("clock")
            .as_nanos();
        let dir =
            std::env::temp_dir().join(format!("axp-sideband-stale-{}-{nonce}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("mkdir");
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700)).expect("chmod");

        let sock_path = dir.join("sideband.sock");
        let first = bind_validated_listener(&sock_path).expect("first bind");
        drop(first);
        assert!(
            std::fs::symlink_metadata(&sock_path)
                .expect("stale socket exists")
                .file_type()
                .is_socket()
        );

        let rebound = bind_validated_listener(&sock_path).expect("rebind after stale socket");
        drop(rebound);

        let link_path = dir.join("sideband-link.sock");
        std::os::unix::fs::symlink(&sock_path, &link_path).expect("symlink");
        let link_err = bind_validated_listener(&link_path).expect_err("symlink rejected");
        assert!(matches!(link_err, PresentError::AuthFailed(_)));

        let regular_path = dir.join("not-a-socket");
        std::fs::write(&regular_path, b"hello").expect("write regular file");
        let regular_err =
            bind_validated_listener(&regular_path).expect_err("regular file rejected");
        assert!(matches!(regular_err, PresentError::AuthFailed(_)));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn read_into_buf_rejects_excess_pending_fds_with_protocol_error() {
        let (server_stream, client_stream) = UnixStream::pair().expect("socketpair");
        let mut channel = SidebandChannel::new(server_stream);

        let memfds: Vec<OwnedFd> = (0..=MAX_SIDEBAND_PENDING_FDS)
            .map(|i| create_frame_memfd(&[i as u8; 4]).expect("memfd"))
            .collect();
        let raw_fds: Vec<RawFd> = memfds.iter().map(AsRawFd::as_raw_fd).collect();

        send_with_fds(&client_stream, b"a", &raw_fds[0..2])
            .await
            .expect("send first 2 fds");
        channel.read_into_buf().await.expect("first 2 fds fit");

        send_with_fds(&client_stream, b"b", &raw_fds[2..4])
            .await
            .expect("send next 2 fds");
        channel.read_into_buf().await.expect("4 fds fit at cap");

        send_with_fds(&client_stream, b"c", &raw_fds[4..5])
            .await
            .expect("send 5th fd");
        let err = channel
            .read_into_buf()
            .await
            .expect_err("5th pending fd must fail");
        assert!(matches!(err, PresentError::Protocol(_)));
        assert!(channel.pending_fds.is_empty());
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn sideband_event_round_trips_and_rejects_oversized_or_attached_fd() {
        let (server_stream, client_stream) = UnixStream::pair().expect("socketpair");
        let uid = peer_uid(&server_stream).expect("peer uid");
        let token = "unit-event-sideband-token";

        let server_task = tokio::spawn(async move {
            SidebandServer::authenticate_viewer(server_stream, token, uid).await
        });
        let mut client = SidebandClient::connect_authenticated(client_stream, token)
            .await
            .expect("client auth");
        let server = server_task.await.expect("join").expect("server auth");

        let ev = HostEvent::UpdateReady {
            version: "2.0.0".to_owned(),
            channel: "stable".to_owned(),
        };
        server.send_event(&ev).await.expect("send event");
        match client.recv_packet().await.expect("recv packet") {
            SidebandReceivedPacket::Event(got) => assert_eq!(got, ev),
            SidebandReceivedPacket::Frame(_, _) => panic!("expected event packet"),
        }

        let oversized = HostEvent::RendererCrashed {
            tab_id: 1,
            report_id: "x".repeat(MAX_HOST_EVENT_BYTES),
            crash_count: 1,
            can_auto_restart: false,
        };
        let err = server
            .send_event(&oversized)
            .await
            .expect_err("oversized event must fail");
        assert!(matches!(err, PresentError::Protocol(_)));

        let fd = create_frame_memfd(&[1, 2, 3, 4]).expect("memfd");
        let encoded = serde_json::to_vec(&SidebandHostPacket::Event(ev)).expect("encode event");
        server
            .channel
            .write_framed(&encoded, &[fd.as_raw_fd()])
            .await
            .expect("write event with fd");
        let fd_err = client
            .recv_packet()
            .await
            .expect_err("fd attached to event must fail");
        assert!(matches!(fd_err, PresentError::Ipc(_)));
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn sideband_pipelined_event_then_frame_preserves_fd_attribution() {
        let (server_stream, client_stream) = UnixStream::pair().expect("socketpair");
        let uid = peer_uid(&server_stream).expect("peer uid");
        let token = "unit-pipelined-event-frame-token";

        let server_task = tokio::spawn(async move {
            SidebandServer::authenticate_viewer(server_stream, token, uid).await
        });
        let mut client = SidebandClient::connect_authenticated(client_stream, token)
            .await
            .expect("client auth");
        let server = server_task.await.expect("join").expect("server auth");

        let ev = HostEvent::UpdateReady {
            version: "2.1.0".to_owned(),
            channel: "stable".to_owned(),
        };
        let rgba = [
            10u8, 20, 30, 255, 40, 50, 60, 255, 70, 80, 90, 255, 100, 110, 120, 255,
        ];
        let meta = SidebandFrameMeta {
            frame_id: 7,
            viewport_revision: 3,
            width: 2,
            height: 2,
            damage: crate::surface::DamageRect {
                x: 0,
                y: 0,
                width: 2,
                height: 2,
            },
            byte_len: rgba.len() as u64,
            devtools: None,
        };

        server.send_event(&ev).await.expect("send event");
        server.send_frame(&meta, &rgba).await.expect("send frame");

        match client.recv_packet().await.expect("recv pipelined event") {
            SidebandReceivedPacket::Event(got) => assert_eq!(got, ev),
            SidebandReceivedPacket::Frame(_, _) => panic!("expected event packet first"),
        }

        match client.recv_packet().await.expect("recv pipelined frame") {
            SidebandReceivedPacket::Frame(got_meta, fd) => {
                assert_eq!(got_meta, meta);
                let len = File::from(fd).metadata().expect("fd metadata").len();
                assert_eq!(len, rgba.len() as u64);
            }
            SidebandReceivedPacket::Event(_) => panic!("expected frame packet second"),
        }
    }
}
