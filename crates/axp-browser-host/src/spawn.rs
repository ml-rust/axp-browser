//! Out-of-process renderer child spawning over an inherited Unix `socketpair`.

use std::io;
use std::os::fd::AsRawFd as _;
use std::path::PathBuf;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::time::Duration;

use axp_browser_ipc::FramedTransport;

use crate::error::HostError;
use crate::socket_adapter::SocketPairAdapter;

/// Default build identifier exchanged during the host/renderer IPC handshake.
pub const DEFAULT_RENDERER_BUILD_ID: &str = concat!("axp-browser-", env!("CARGO_PKG_VERSION"));

/// Configuration for spawning a standalone renderer child process.
#[derive(Debug, Clone)]
pub struct ChildRendererConfig {
    /// Path to the `axp-browser` binary supporting the `renderer-child` subcommand.
    pub binary: PathBuf,
    /// Whether the child must apply the strict Linux sandbox before serving IPC.
    pub sandbox: bool,
    /// Timeout enforced while waiting for the child to complete its IPC handshake.
    pub open_timeout: Duration,
    /// Whether the host adapter may fetch loopback `http://` targets for local fixtures/tests.
    pub allow_loopback: bool,
}

/// Handle owning a spawned renderer child process.
///
/// Kills and reaps the child on drop if it is still running so no zombie processes leak.
#[derive(Debug)]
pub struct ChildRendererHandle {
    child: Child,
    pid: u32,
}

impl ChildRendererHandle {
    /// Return the OS process ID of the spawned renderer child.
    #[must_use]
    pub fn pid(&self) -> u32 {
        self.pid
    }

    /// Wait for the renderer child to exit and return its exit status.
    pub fn wait_exit(&mut self) -> io::Result<ExitStatus> {
        self.child.wait()
    }

    /// Check whether the renderer child has exited without blocking.
    pub fn try_exited(&mut self) -> io::Result<Option<ExitStatus>> {
        self.child.try_wait()
    }

    /// Terminate the renderer child process immediately and reap it.
    pub fn kill_now(&mut self) -> io::Result<()> {
        if self.child.try_wait()?.is_none() {
            match self.child.kill() {
                Ok(()) => {}
                Err(err)
                    if matches!(
                        err.kind(),
                        io::ErrorKind::InvalidInput | io::ErrorKind::NotFound
                    ) => {}
                Err(err) => return Err(err),
            }
            let _ = self.child.wait()?;
        }
        Ok(())
    }
}

impl Drop for ChildRendererHandle {
    fn drop(&mut self) {
        if matches!(self.child.try_wait(), Ok(None)) {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }
}

/// Spawn a renderer child process, perform the IPC handshake, and return its adapter and handle.
///
/// Must be called inside a Tokio runtime context so the adopted IPC stream can be
/// registered with the async reactor and response multiplexer.
pub async fn spawn_renderer_child(
    config: &ChildRendererConfig,
) -> Result<(SocketPairAdapter, ChildRendererHandle), HostError> {
    let (parent_stream, child_fd) = axp_browser_ipc::inheritable_socketpair()
        .map_err(|err| HostError::Ipc(format!("failed to create inheritable socketpair: {err}")))?;

    let mut cmd = Command::new(&config.binary);
    cmd.arg("renderer-child")
        .arg("--ipc-fd")
        .arg(child_fd.as_raw_fd().to_string())
        .arg("--parent-pid")
        .arg(std::process::id().to_string())
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::inherit());
    if config.sandbox {
        cmd.arg("--sandbox");
    }

    let child = cmd.spawn().map_err(|err| {
        HostError::Server(format!(
            "failed to spawn renderer child {}: {err}",
            config.binary.display()
        ))
    })?;
    drop(child_fd);

    let pid = child.id();
    let handle = ChildRendererHandle { child, pid };

    parent_stream
        .set_nonblocking(true)
        .map_err(|err| HostError::Ipc(err.to_string()))?;
    let tokio_stream = tokio::net::UnixStream::from_std(parent_stream)
        .map_err(|err| HostError::Ipc(err.to_string()))?;
    let mut transport = FramedTransport::new(tokio_stream);

    tokio::time::timeout(
        config.open_timeout,
        transport.handshake_host(DEFAULT_RENDERER_BUILD_ID),
    )
    .await
    .map_err(|_| {
        HostError::Ipc(format!(
            "renderer handshake timed out after {:?}",
            config.open_timeout
        ))
    })?
    .map_err(|err| HostError::Ipc(err.to_string()))?;

    let adapter = if config.allow_loopback {
        SocketPairAdapter::for_loopback(transport)
    } else {
        SocketPairAdapter::new(transport)
    };
    Ok((adapter, handle))
}
