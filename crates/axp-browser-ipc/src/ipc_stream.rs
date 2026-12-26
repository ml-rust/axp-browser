//! Cross-OS async IPC stream abstraction (`UnixStream` on Unix, Named Pipe on Windows).

#[cfg(windows)]
#[allow(unsafe_code)]
mod windows_pipe {
    use std::future::Future;
    use std::io;
    use std::os::windows::io::RawHandle;
    use std::pin::Pin;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::task::{Context, Poll, Waker};

    use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
    use tokio::net::windows::named_pipe::{
        ClientOptions, NamedPipeClient, NamedPipeServer, ServerOptions,
    };

    static PIPE_SEQ: AtomicU64 = AtomicU64::new(1);

    pub(crate) fn connect_accepted_server(server: &NamedPipeServer) -> io::Result<()> {
        let mut cx = Context::from_waker(Waker::noop());
        let mut fut = std::pin::pin!(server.connect());
        match fut.as_mut().poll(&mut cx) {
            Poll::Ready(res) => res,
            Poll::Pending => Err(io::Error::new(
                io::ErrorKind::WouldBlock,
                "named pipe server connect did not complete immediately after client open",
            )),
        }
    }

    pub(super) enum WindowsPipeInner {
        Server(NamedPipeServer),
        Client(NamedPipeClient),
    }

    impl WindowsPipeInner {
        pub(super) fn from_server(server: NamedPipeServer) -> Self {
            Self::Server(server)
        }

        pub(super) fn from_client(client: NamedPipeClient) -> Self {
            Self::Client(client)
        }

        pub(super) fn from_raw_pipe_handle(handle: RawHandle) -> io::Result<Self> {
            // SAFETY: Caller transferred ownership of a valid overlapped Named Pipe
            // client handle created with `FILE_FLAG_OVERLAPPED`.
            let client = unsafe { NamedPipeClient::from_raw_handle(handle)? };
            Ok(Self::Client(client))
        }

        pub(super) fn pair() -> io::Result<(Self, Self)> {
            let seq = PIPE_SEQ.fetch_add(1, Ordering::Relaxed);
            let pipe_name = format!(r"\\.\pipe\axp-browser-ipc-{}-{seq}", std::process::id());
            let server = ServerOptions::new()
                .first_pipe_instance(true)
                .reject_remote_clients(true)
                .create(&pipe_name)?;
            let client = ClientOptions::new().open(&pipe_name)?;
            connect_accepted_server(&server)?;
            Ok((Self::Server(server), Self::Client(client)))
        }
    }

    impl AsyncRead for WindowsPipeInner {
        fn poll_read(
            self: Pin<&mut Self>,
            cx: &mut Context<'_>,
            buf: &mut ReadBuf<'_>,
        ) -> Poll<io::Result<()>> {
            match self.get_mut() {
                Self::Server(server) => Pin::new(server).poll_read(cx, buf),
                Self::Client(client) => Pin::new(client).poll_read(cx, buf),
            }
        }
    }

    impl AsyncWrite for WindowsPipeInner {
        fn poll_write(
            self: Pin<&mut Self>,
            cx: &mut Context<'_>,
            buf: &[u8],
        ) -> Poll<io::Result<usize>> {
            match self.get_mut() {
                Self::Server(server) => Pin::new(server).poll_write(cx, buf),
                Self::Client(client) => Pin::new(client).poll_write(cx, buf),
            }
        }

        fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
            match self.get_mut() {
                Self::Server(server) => Pin::new(server).poll_flush(cx),
                Self::Client(client) => Pin::new(client).poll_flush(cx),
            }
        }

        fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
            match self.get_mut() {
                Self::Server(server) => Pin::new(server).poll_shutdown(cx),
                Self::Client(client) => Pin::new(client).poll_shutdown(cx),
            }
        }
    }
}

use std::io;
use std::pin::Pin;
use std::task::{Context, Poll};

use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};

#[cfg(windows)]
pub(crate) use windows_pipe::connect_accepted_server;

/// Cross-OS bidirectional async IPC stream.
///
/// Wraps `tokio::net::UnixStream` on Unix targets, overlapped Windows Named Pipes
/// (`NamedPipeServer` / `NamedPipeClient`) on Windows, and loopback `TcpStream` on
/// other targets.
pub struct IpcStream {
    #[cfg(unix)]
    inner: tokio::net::UnixStream,
    #[cfg(windows)]
    inner: windows_pipe::WindowsPipeInner,
    #[cfg(not(any(unix, windows)))]
    inner: tokio::net::TcpStream,
}

/// Read half returned by [`IpcStream::into_split`].
pub struct IpcReadHalf {
    #[cfg(unix)]
    inner: tokio::net::unix::OwnedReadHalf,
    #[cfg(windows)]
    inner: tokio::io::ReadHalf<IpcStream>,
    #[cfg(not(any(unix, windows)))]
    inner: tokio::net::tcp::OwnedReadHalf,
}

/// Write half returned by [`IpcStream::into_split`].
pub struct IpcWriteHalf {
    #[cfg(unix)]
    inner: tokio::net::unix::OwnedWriteHalf,
    #[cfg(windows)]
    inner: tokio::io::WriteHalf<IpcStream>,
    #[cfg(not(any(unix, windows)))]
    inner: tokio::net::tcp::OwnedWriteHalf,
}

#[cfg(unix)]
impl From<tokio::net::UnixStream> for IpcStream {
    fn from(inner: tokio::net::UnixStream) -> Self {
        Self { inner }
    }
}

#[cfg(not(any(unix, windows)))]
impl From<tokio::net::TcpStream> for IpcStream {
    fn from(inner: tokio::net::TcpStream) -> Self {
        Self { inner }
    }
}

impl IpcStream {
    /// Wrap a standard non-blocking Unix domain stream as an [`IpcStream`].
    #[cfg(unix)]
    pub fn from_std_unix(stream: std::os::unix::net::UnixStream) -> io::Result<Self> {
        let inner = tokio::net::UnixStream::from_std(stream)?;
        Ok(Self { inner })
    }

    /// Extract the underlying `tokio::net::UnixStream`.
    #[cfg(unix)]
    #[must_use]
    pub fn into_unix(self) -> tokio::net::UnixStream {
        self.inner
    }

    /// Borrow the underlying `tokio::net::UnixStream`.
    #[cfg(unix)]
    #[must_use]
    pub fn as_unix(&self) -> &tokio::net::UnixStream {
        &self.inner
    }

    /// Wrap a connected Windows [`tokio::net::windows::named_pipe::NamedPipeServer`].
    #[cfg(windows)]
    #[must_use]
    pub fn from_named_pipe_server(
        server: tokio::net::windows::named_pipe::NamedPipeServer,
    ) -> Self {
        Self {
            inner: windows_pipe::WindowsPipeInner::from_server(server),
        }
    }

    /// Wrap a connected Windows [`tokio::net::windows::named_pipe::NamedPipeClient`].
    #[cfg(windows)]
    #[must_use]
    pub fn from_named_pipe_client(
        client: tokio::net::windows::named_pipe::NamedPipeClient,
    ) -> Self {
        Self {
            inner: windows_pipe::WindowsPipeInner::from_client(client),
        }
    }

    /// Adopt a raw overlapped Windows Named Pipe client handle.
    #[cfg(windows)]
    pub fn from_raw_pipe_handle(handle: std::os::windows::io::RawHandle) -> io::Result<Self> {
        let inner = windows_pipe::WindowsPipeInner::from_raw_pipe_handle(handle)?;
        Ok(Self { inner })
    }

    /// Create a connected local IPC stream pair.
    pub fn pair() -> io::Result<(Self, Self)> {
        #[cfg(unix)]
        {
            let (a, b) = tokio::net::UnixStream::pair()?;
            Ok((Self { inner: a }, Self { inner: b }))
        }
        #[cfg(windows)]
        {
            let (a, b) = windows_pipe::WindowsPipeInner::pair()?;
            Ok((Self { inner: a }, Self { inner: b }))
        }
        #[cfg(not(any(unix, windows)))]
        {
            let std_listener = std::net::TcpListener::bind("127.0.0.1:0")?;
            let addr = std_listener.local_addr()?;
            let client_std = std::net::TcpStream::connect(addr)?;
            let (server_std, _) = std_listener.accept()?;
            client_std.set_nodelay(true)?;
            server_std.set_nodelay(true)?;
            client_std.set_nonblocking(true)?;
            server_std.set_nonblocking(true)?;
            let a = tokio::net::TcpStream::from_std(client_std)?;
            let b = tokio::net::TcpStream::from_std(server_std)?;
            Ok((Self { inner: a }, Self { inner: b }))
        }
    }

    /// Split into independent read and write halves.
    #[must_use]
    pub fn into_split(self) -> (IpcReadHalf, IpcWriteHalf) {
        #[cfg(unix)]
        {
            let (read, write) = self.inner.into_split();
            (IpcReadHalf { inner: read }, IpcWriteHalf { inner: write })
        }
        #[cfg(windows)]
        {
            let (read, write) = tokio::io::split(self);
            (IpcReadHalf { inner: read }, IpcWriteHalf { inner: write })
        }
        #[cfg(not(any(unix, windows)))]
        {
            let (read, write) = self.inner.into_split();
            (IpcReadHalf { inner: read }, IpcWriteHalf { inner: write })
        }
    }
}

impl AsyncRead for IpcStream {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        Pin::new(&mut self.get_mut().inner).poll_read(cx, buf)
    }
}

impl AsyncWrite for IpcStream {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        Pin::new(&mut self.get_mut().inner).poll_write(cx, buf)
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.get_mut().inner).poll_flush(cx)
    }

    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.get_mut().inner).poll_shutdown(cx)
    }
}

impl AsyncRead for IpcReadHalf {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        Pin::new(&mut self.get_mut().inner).poll_read(cx, buf)
    }
}

impl AsyncWrite for IpcWriteHalf {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        Pin::new(&mut self.get_mut().inner).poll_write(cx, buf)
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.get_mut().inner).poll_flush(cx)
    }

    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.get_mut().inner).poll_shutdown(cx)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    #[tokio::test]
    async fn ipc_stream_pair_round_trips_bytes() {
        let (a, b) = IpcStream::pair().expect("create ipc stream pair");
        let (mut ra, mut wa) = a.into_split();
        let (mut rb, mut wb) = b.into_split();

        wa.write_all(b"ping").await.expect("write ping");
        wa.flush().await.expect("flush ping");
        let mut buf = [0u8; 4];
        rb.read_exact(&mut buf).await.expect("read ping");
        assert_eq!(&buf, b"ping");

        wb.write_all(b"pong").await.expect("write pong");
        wb.flush().await.expect("flush pong");
        ra.read_exact(&mut buf).await.expect("read pong");
        assert_eq!(&buf, b"pong");
    }
}
