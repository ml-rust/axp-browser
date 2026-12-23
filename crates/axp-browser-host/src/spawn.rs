//! Out-of-process renderer child spawning over an inherited Unix `socketpair`.

use std::io;
use std::path::PathBuf;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axp_browser_ipc::FramedTransport;
use axp_browser_net::{CookieJar, PartitionedStorage};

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
    /// Whether the sandboxed child may continue in degraded mode if Landlock is unsupported.
    pub allow_degraded_sandbox: bool,
    /// Whether the sandboxed child permits JIT compilation (under strict W^X rules).
    pub allow_jit: bool,
    /// Timeout enforced while waiting for the child to complete its IPC handshake.
    pub open_timeout: Duration,
    /// Whether the host adapter may fetch loopback `http://` targets for local fixtures/tests.
    pub allow_loopback: bool,
    /// Optional outbound HTTP proxy URL (`http://[user:pass@]host:port`).
    pub proxy_url: Option<String>,
    /// Whether the host network client emits standard browser request headers when absent.
    pub browser_headers: bool,
}

/// Process exit status captured from a reaped renderer child.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ChildExitStatus {
    /// Process exit code when terminated normally.
    pub exit_code: Option<i32>,
    /// Unix signal number when terminated by a signal.
    pub signal: Option<i32>,
}

impl ChildExitStatus {
    /// Convert a standard library [`ExitStatus`] into [`ChildExitStatus`].
    #[must_use]
    pub fn from_std_exit_status(status: ExitStatus) -> Self {
        #[cfg(unix)]
        let signal = std::os::unix::process::ExitStatusExt::signal(&status);
        #[cfg(not(unix))]
        let signal = None;
        Self {
            exit_code: status.code(),
            signal,
        }
    }
}

/// Handle owning a spawned renderer child process.
///
/// Kills and reaps the child on drop if it is still running so no zombie processes leak.
#[derive(Debug)]
pub struct ChildRendererHandle {
    child: Child,
    pid: u32,
    reaped_status: Option<ChildExitStatus>,
}

impl ChildRendererHandle {
    /// Return the OS process ID of the spawned renderer child.
    #[must_use]
    pub fn pid(&self) -> u32 {
        self.pid
    }

    /// Return the captured exit status once the child has been observed or reaped.
    #[must_use]
    pub fn last_exit_status(&self) -> Option<ChildExitStatus> {
        self.reaped_status
    }

    /// Wait for the renderer child to exit and return its exit status.
    pub fn wait_exit(&mut self) -> io::Result<ExitStatus> {
        let status = self.child.wait()?;
        self.reaped_status = Some(ChildExitStatus::from_std_exit_status(status));
        Ok(status)
    }

    /// Check whether the renderer child has exited without blocking.
    pub fn try_exited(&mut self) -> io::Result<Option<ExitStatus>> {
        let status = self.child.try_wait()?;
        if let Some(exited) = status {
            self.reaped_status = Some(ChildExitStatus::from_std_exit_status(exited));
        }
        Ok(status)
    }

    /// Check whether the child has exited without double-waiting once reaped.
    pub fn try_exited_status(&mut self) -> io::Result<Option<ChildExitStatus>> {
        if let Some(status) = self.reaped_status {
            return Ok(Some(status));
        }
        match self.child.try_wait()? {
            Some(status) => {
                let captured = ChildExitStatus::from_std_exit_status(status);
                self.reaped_status = Some(captured);
                Ok(Some(captured))
            }
            None => Ok(None),
        }
    }

    /// Terminate the renderer child process immediately and reap it.
    pub fn kill_now(&mut self) -> io::Result<()> {
        if self.reaped_status.is_some() {
            return Ok(());
        }
        if let Some(status) = self.child.try_wait()? {
            self.reaped_status = Some(ChildExitStatus::from_std_exit_status(status));
            return Ok(());
        }
        match self.child.kill() {
            Ok(()) => {}
            Err(err)
                if matches!(
                    err.kind(),
                    io::ErrorKind::InvalidInput | io::ErrorKind::NotFound
                ) => {}
            Err(err) => return Err(err),
        }
        let status = self.child.wait()?;
        self.reaped_status = Some(ChildExitStatus::from_std_exit_status(status));
        Ok(())
    }
}

impl Drop for ChildRendererHandle {
    fn drop(&mut self) {
        if self.reaped_status.is_some() {
            return;
        }
        match self.child.try_wait() {
            Ok(Some(status)) => {
                self.reaped_status = Some(ChildExitStatus::from_std_exit_status(status));
            }
            Ok(None) => {
                let _ = self.child.kill();
                if let Ok(status) = self.child.wait() {
                    self.reaped_status = Some(ChildExitStatus::from_std_exit_status(status));
                }
            }
            Err(_) => {}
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
    spawn_renderer_child_with_cookie_jar(config, Arc::new(Mutex::new(CookieJar::new()))).await
}

/// Spawn a renderer child process sharing `cookie_jar` across its host network client.
///
/// Must be called inside a Tokio runtime context so the adopted IPC stream can be
/// registered with the async reactor and response multiplexer.
pub async fn spawn_renderer_child_with_cookie_jar(
    config: &ChildRendererConfig,
    cookie_jar: Arc<Mutex<CookieJar>>,
) -> Result<(SocketPairAdapter, ChildRendererHandle), HostError> {
    spawn_renderer_child_with_profile(config, cookie_jar, "default").await
}

/// Spawn a renderer child process sharing `cookie_jar` and tagging ephemeral
/// cookie contexts with `profile_id` when no persistent profile is attached.
///
/// Must be called inside a Tokio runtime context so the adopted IPC stream can be
/// registered with the async reactor and response multiplexer.
pub async fn spawn_renderer_child_with_profile(
    config: &ChildRendererConfig,
    cookie_jar: Arc<Mutex<CookieJar>>,
    profile_id: &str,
) -> Result<(SocketPairAdapter, ChildRendererHandle), HostError> {
    spawn_renderer_child_with_profile_and_storage(config, cookie_jar, profile_id, None).await
}

/// Spawn a renderer child process sharing `cookie_jar`, tagging contexts with
/// `profile_id`, and optionally persisting `localStorage` via `web_storage`.
///
/// Must be called inside a Tokio runtime context so the adopted IPC stream can be
/// registered with the async reactor and response multiplexer.
pub async fn spawn_renderer_child_with_profile_and_storage(
    config: &ChildRendererConfig,
    cookie_jar: Arc<Mutex<CookieJar>>,
    profile_id: &str,
    web_storage: Option<Arc<PartitionedStorage>>,
) -> Result<(SocketPairAdapter, ChildRendererHandle), HostError> {
    let (parent_stream, child_fd) = axp_browser_ipc::inheritable_socketpair()
        .map_err(|err| HostError::Ipc(format!("failed to create inheritable socketpair: {err}")))?;

    let mut cmd = Command::new(&config.binary);
    cmd.arg("renderer-child");
    axp_browser_ipc::configure_child_ipc_fd(&mut cmd, &child_fd);
    cmd.arg("--parent-pid")
        .arg(std::process::id().to_string())
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::inherit());
    if config.sandbox {
        cmd.arg("--sandbox");
        if config.allow_degraded_sandbox {
            cmd.arg("--allow-degraded-sandbox");
        }
    }
    if config.allow_jit {
        cmd.arg("--allow-jit");
    }

    let child = cmd.spawn().map_err(|err| {
        HostError::Server(format!(
            "failed to spawn renderer child {}: {err}",
            config.binary.display()
        ))
    })?;
    drop(child_fd);

    let pid = child.id();
    let handle = ChildRendererHandle {
        child,
        pid,
        reaped_status: None,
    };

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

    let mut adapter = SocketPairAdapter::with_cookie_jar_and_options(
        transport,
        config.allow_loopback,
        cookie_jar,
        config.proxy_url.as_deref(),
        config.browser_headers,
    )
    .with_profile_id(profile_id);
    if let Some(storage) = web_storage {
        adapter = adapter.with_web_storage(storage);
    }
    Ok((adapter, handle))
}
