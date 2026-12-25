//! Async length-capped framed IPC transport over `tokio::net::UnixStream` (Unix)
//! or loopback `tokio::net::TcpStream` (non-Unix).

use std::io::ErrorKind;

use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
#[cfg(not(unix))]
use tokio::net::TcpStream as IpcStream;
#[cfg(unix)]
use tokio::net::UnixStream as IpcStream;
#[cfg(not(unix))]
use tokio::net::tcp::{OwnedReadHalf, OwnedWriteHalf};
#[cfg(unix)]
use tokio::net::unix::{OwnedReadHalf, OwnedWriteHalf};

use crate::error::IpcError;
use crate::frame::{FrameHeader, Handshake, MessageTag};
use crate::limits::FRAME_HEADER_BYTES;
use crate::messages::{WireRequest, WireResponse};

/// Bidirectional framed IPC transport over a Unix domain `socketpair` (Unix)
/// or loopback TCP socket pair (non-Unix).
pub struct FramedTransport {
    stream: IpcStream,
}

/// Read half of a split `FramedTransport`.
pub struct FramedReader {
    reader: OwnedReadHalf,
}

/// Write half of a split `FramedTransport`.
pub struct FramedWriter {
    writer: OwnedWriteHalf,
}

impl FramedTransport {
    /// Wrap an existing connected IPC stream (`UnixStream` on Unix, `TcpStream` otherwise).
    #[must_use]
    pub fn new(stream: IpcStream) -> Self {
        Self { stream }
    }

    /// Create a connected `(host, renderer)` `UnixStream::pair()` wrapped as transports.
    #[cfg(unix)]
    pub fn pair() -> Result<(Self, Self), IpcError> {
        let (a, b) = IpcStream::pair().map_err(map_io_error)?;
        Ok((Self::new(a), Self::new(b)))
    }

    /// Create a connected `(host, renderer)` loopback TCP stream pair wrapped as transports.
    #[cfg(not(unix))]
    pub fn pair() -> Result<(Self, Self), IpcError> {
        let std_listener = std::net::TcpListener::bind("127.0.0.1:0").map_err(map_io_error)?;
        let addr = std_listener.local_addr().map_err(map_io_error)?;
        let client_std = std::net::TcpStream::connect(addr).map_err(map_io_error)?;
        let (server_std, _) = std_listener.accept().map_err(map_io_error)?;
        client_std.set_nodelay(true).map_err(map_io_error)?;
        server_std.set_nodelay(true).map_err(map_io_error)?;
        client_std.set_nonblocking(true).map_err(map_io_error)?;
        server_std.set_nonblocking(true).map_err(map_io_error)?;
        let a = IpcStream::from_std(client_std).map_err(map_io_error)?;
        let b = IpcStream::from_std(server_std).map_err(map_io_error)?;
        Ok((Self::new(a), Self::new(b)))
    }

    /// Split into independent read and write halves for concurrent multiplexing.
    #[must_use]
    pub fn into_split(self) -> (FramedReader, FramedWriter) {
        let (reader, writer) = self.stream.into_split();
        (FramedReader { reader }, FramedWriter { writer })
    }

    /// Encode and send a length-capped frame with `tag` and `payload`.
    pub async fn send_frame(&mut self, tag: MessageTag, payload: &[u8]) -> Result<(), IpcError> {
        write_frame_to(&mut self.stream, tag, payload).await
    }

    /// Read a frame header, check limits before allocating, and read the payload.
    pub async fn recv_frame(&mut self) -> Result<(FrameHeader, Vec<u8>), IpcError> {
        read_frame_from(&mut self.stream).await
    }

    /// Perform the host side of the bidirectional session handshake.
    pub async fn handshake_host(&mut self, build_id: &str) -> Result<(), IpcError> {
        let hello = Handshake::new(build_id, "host");
        let payload = hello.encode()?;
        self.send_frame(MessageTag::Handshake, &payload).await?;
        let (header, reply_bytes) = self.recv_frame().await?;
        expect_tag(MessageTag::Handshake, header.tag)?;
        let reply = Handshake::decode_checked(&reply_bytes)?;
        reply.check_against(build_id, "renderer")
    }

    /// Perform the renderer side of the bidirectional session handshake.
    pub async fn handshake_renderer(&mut self, build_id: &str) -> Result<(), IpcError> {
        let (header, incoming_bytes) = self.recv_frame().await?;
        expect_tag(MessageTag::Handshake, header.tag)?;
        let incoming = Handshake::decode_checked(&incoming_bytes)?;
        incoming.check_against(build_id, "host")?;
        let reply = Handshake::new(build_id, "renderer");
        let payload = reply.encode()?;
        self.send_frame(MessageTag::Handshake, &payload).await
    }

    /// Serialize and send a checked `WireRequest`.
    pub async fn send_request(&mut self, request: &WireRequest) -> Result<(), IpcError> {
        let payload = request.encode_checked()?;
        self.send_frame(MessageTag::HostCommand, &payload).await
    }

    /// Receive, `bytecheck`-verify, and decode a `WireRequest`.
    pub async fn recv_request(&mut self) -> Result<WireRequest, IpcError> {
        let (header, payload) = self.recv_frame().await?;
        expect_tag(MessageTag::HostCommand, header.tag)?;
        WireRequest::decode_checked(&payload)
    }

    /// Serialize and send a checked `WireResponse`.
    pub async fn send_response(&mut self, response: &WireResponse) -> Result<(), IpcError> {
        let payload = response.encode_checked()?;
        self.send_frame(MessageTag::RendererReply, &payload).await
    }

    /// Receive, `bytecheck`-verify, and decode a `WireResponse`.
    pub async fn recv_response(&mut self) -> Result<WireResponse, IpcError> {
        let (header, payload) = self.recv_frame().await?;
        expect_tag(MessageTag::RendererReply, header.tag)?;
        WireResponse::decode_checked(&payload)
    }
}

impl FramedReader {
    /// Read a frame header, check limits before allocating, and read the payload.
    pub async fn recv_frame(&mut self) -> Result<(FrameHeader, Vec<u8>), IpcError> {
        read_frame_from(&mut self.reader).await
    }

    /// Receive, `bytecheck`-verify, and decode a `WireRequest`.
    pub async fn recv_request(&mut self) -> Result<WireRequest, IpcError> {
        let (header, payload) = self.recv_frame().await?;
        expect_tag(MessageTag::HostCommand, header.tag)?;
        WireRequest::decode_checked(&payload)
    }

    /// Receive, `bytecheck`-verify, and decode a `WireResponse`.
    pub async fn recv_response(&mut self) -> Result<WireResponse, IpcError> {
        let (header, payload) = self.recv_frame().await?;
        expect_tag(MessageTag::RendererReply, header.tag)?;
        WireResponse::decode_checked(&payload)
    }
}

impl FramedWriter {
    /// Encode and send a length-capped frame with `tag` and `payload`.
    pub async fn send_frame(&mut self, tag: MessageTag, payload: &[u8]) -> Result<(), IpcError> {
        write_frame_to(&mut self.writer, tag, payload).await
    }

    /// Serialize and send a checked `WireRequest`.
    pub async fn send_request(&mut self, request: &WireRequest) -> Result<(), IpcError> {
        let payload = request.encode_checked()?;
        self.send_frame(MessageTag::HostCommand, &payload).await
    }

    /// Serialize and send a checked `WireResponse`.
    pub async fn send_response(&mut self, response: &WireResponse) -> Result<(), IpcError> {
        let payload = response.encode_checked()?;
        self.send_frame(MessageTag::RendererReply, &payload).await
    }
}

async fn write_frame_to<W: AsyncWrite + Unpin>(
    writer: &mut W,
    tag: MessageTag,
    payload: &[u8],
) -> Result<(), IpcError> {
    let header = FrameHeader::new(payload.len(), tag, 0)?;
    writer
        .write_all(&header.encode())
        .await
        .map_err(map_io_error)?;
    if !payload.is_empty() {
        writer.write_all(payload).await.map_err(map_io_error)?;
    }
    writer.flush().await.map_err(map_io_error)
}

async fn read_frame_from<R: AsyncRead + Unpin>(
    reader: &mut R,
) -> Result<(FrameHeader, Vec<u8>), IpcError> {
    let mut raw_header = [0u8; FRAME_HEADER_BYTES];
    reader
        .read_exact(&mut raw_header)
        .await
        .map_err(map_io_error)?;
    // Check header bounds before allocating payload storage.
    let header = FrameHeader::decode(raw_header, 0)?;
    let mut payload = vec![0u8; header.payload_len as usize];
    if !payload.is_empty() {
        reader
            .read_exact(&mut payload)
            .await
            .map_err(map_io_error)?;
    }
    Ok((header, payload))
}

fn expect_tag(expected: MessageTag, actual: MessageTag) -> Result<(), IpcError> {
    if expected != actual {
        return Err(IpcError::UnexpectedTag {
            expected: expected as u32,
            actual: actual as u32,
        });
    }
    Ok(())
}

fn map_io_error(err: std::io::Error) -> IpcError {
    match err.kind() {
        ErrorKind::UnexpectedEof | ErrorKind::BrokenPipe | ErrorKind::ConnectionReset => {
            IpcError::TransportClosed
        }
        _ => IpcError::Io(err.to_string()),
    }
}
