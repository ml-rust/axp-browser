//! Blocking length-capped framed IPC transport over `std::os::unix::net::UnixStream`.
//!
//! Used inside sandboxed renderer child processes where `seccomp-bpf` denies
//! `socketpair`, preventing async runtimes from constructing signal pipes.

use std::fs::File;
use std::io::{ErrorKind, Read, Write};
use std::os::fd::OwnedFd;
use std::os::unix::net::UnixStream;

use crate::error::IpcError;
use crate::frame::{FrameHeader, Handshake, MessageTag};
use crate::limits::FRAME_HEADER_BYTES;
use crate::messages::{WireRequest, WireResponse};

/// Bidirectional blocking framed IPC transport over a Unix domain stream.
///
/// Wraps the socket descriptor as a [`File`] so I/O issues `read`/`write`
/// syscalls rather than `recvfrom`/`sendto`, staying within the renderer's
/// minimal `seccomp-bpf` allowlist.
pub struct SyncFramedTransport {
    stream: File,
}

impl SyncFramedTransport {
    /// Wrap an existing connected `std::os::unix::net::UnixStream`.
    #[must_use]
    pub fn new(stream: UnixStream) -> Self {
        Self {
            stream: File::from(OwnedFd::from(stream)),
        }
    }

    /// Encode and send a length-capped frame with `tag` and `payload`.
    pub fn send_frame(&mut self, tag: MessageTag, payload: &[u8]) -> Result<(), IpcError> {
        let header = FrameHeader::new(payload.len(), tag, 0)?;
        self.stream
            .write_all(&header.encode())
            .map_err(map_io_error)?;
        if !payload.is_empty() {
            self.stream.write_all(payload).map_err(map_io_error)?;
        }
        self.stream.flush().map_err(map_io_error)
    }

    /// Read a frame header, check limits before allocating, and read the payload.
    pub fn recv_frame(&mut self) -> Result<(FrameHeader, Vec<u8>), IpcError> {
        let mut raw_header = [0u8; FRAME_HEADER_BYTES];
        self.stream
            .read_exact(&mut raw_header)
            .map_err(map_io_error)?;
        let header = FrameHeader::decode(raw_header, 0)?;
        let mut payload = vec![0u8; header.payload_len as usize];
        if !payload.is_empty() {
            self.stream.read_exact(&mut payload).map_err(map_io_error)?;
        }
        Ok((header, payload))
    }

    /// Perform the renderer side of the bidirectional session handshake.
    pub fn handshake_renderer(&mut self, build_id: &str) -> Result<(), IpcError> {
        let (header, incoming_bytes) = self.recv_frame()?;
        expect_tag(MessageTag::Handshake, header.tag)?;
        let incoming = Handshake::decode_checked(&incoming_bytes)?;
        incoming.check_against(build_id, "host")?;
        let reply = Handshake::new(build_id, "renderer");
        let payload = reply.encode()?;
        self.send_frame(MessageTag::Handshake, &payload)
    }

    /// Receive, `bytecheck`-verify, and decode a `WireRequest`.
    pub fn recv_request(&mut self) -> Result<WireRequest, IpcError> {
        let (header, payload) = self.recv_frame()?;
        expect_tag(MessageTag::HostCommand, header.tag)?;
        WireRequest::decode_checked(&payload)
    }

    /// Serialize and send a checked `WireResponse`.
    pub fn send_response(&mut self, response: &WireResponse) -> Result<(), IpcError> {
        let payload = response.encode_checked()?;
        self.send_frame(MessageTag::RendererReply, &payload)
    }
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
