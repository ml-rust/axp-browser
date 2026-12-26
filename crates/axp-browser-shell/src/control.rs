//! Authenticated two-tier shell control protocol, async transport, and command tracking.

use std::collections::HashSet;
use std::fmt;
use std::net::SocketAddr;
#[cfg(unix)]
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use axp_browser_proto::ProtoError;
pub use axp_browser_proto::{
    ControlPrivilege, MAX_CONTROL_FRAME_BYTES, ShellControlCommand, ShellControlRequest,
    ShellControlResponse,
};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::sync::mpsc;

use crate::error::ShellError;

/// Bounded outbound queue capacity for `ControlSender`.
pub const CONTROL_QUEUE_CAPACITY: usize = 128;

/// Maximum time allowed to establish a local control connection.
pub const CONTROL_CONNECT_TIMEOUT: Duration = Duration::from_millis(250);

/// Maximum time allowed for reading or writing a control frame (aligned with `SHELL_CONTROL_IO_TIMEOUT`).
pub const CONTROL_IO_TIMEOUT: Duration = Duration::from_secs(5);

/// Delay before surfacing a subtle busy indicator for an unacknowledged command.
pub const PENDING_BUSY_THRESHOLD: Duration = Duration::from_millis(100);

/// Default expiration window for unacknowledged [`PendingCommand`] entries.
pub const PENDING_COMMAND_TIMEOUT: Duration = Duration::from_secs(5);

const FRAME_PREFIX_BYTES: usize = 4;

fn map_proto_error(err: ProtoError) -> ShellError {
    match err {
        ProtoError::ControlFrameTooLarge { len, max } => {
            ShellError::ControlFrameTooLarge { len, max }
        }
        ProtoError::Unauthorized(msg) => ShellError::Unauthorized(msg),
        ProtoError::PrivilegedActionDenied(msg) => ShellError::PrivilegedActionDenied(msg),
        ProtoError::Serialization(msg) => ShellError::Serialization(msg),
        other => ShellError::InvalidState(other.to_string()),
    }
}

/// Authenticator holding the shell's minted CSPRNG token with redacted [`fmt::Debug`].
pub struct ShellControlAuth {
    inner: axp_browser_proto::ShellControlAuth,
}

impl fmt::Debug for ShellControlAuth {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.inner.fmt(f)
    }
}

impl ShellControlAuth {
    /// Construct a [`ShellControlAuth`] from a minted non-empty CSPRNG token.
    pub fn new(token: Vec<u8>) -> Result<Self, ShellError> {
        axp_browser_proto::ShellControlAuth::new(token)
            .map(|inner| Self { inner })
            .map_err(map_proto_error)
    }

    /// Check the presented token in constant time and authorize `cmd`.
    pub fn authorize(
        &self,
        token: Option<&[u8]>,
        cmd: &ShellControlCommand,
    ) -> Result<ControlPrivilege, ShellError> {
        self.inner.authorize(token, cmd).map_err(map_proto_error)
    }
}

/// Encode a [`ShellControlCommand`] as a 4-byte big-endian length prefix followed by JSON bytes.
pub fn encode_control_frame(cmd: &ShellControlCommand) -> Result<Vec<u8>, ShellError> {
    axp_browser_proto::encode_control_frame(cmd).map_err(map_proto_error)
}

/// Decode a length-prefixed JSON control frame, enforcing [`MAX_CONTROL_FRAME_BYTES`].
pub fn decode_control_frame(frame: &[u8]) -> Result<ShellControlCommand, ShellError> {
    axp_browser_proto::decode_control_frame(frame).map_err(map_proto_error)
}

/// Encode a [`ShellControlRequest`] as a length-prefixed JSON frame.
pub fn encode_control_request(req: &ShellControlRequest) -> Result<Vec<u8>, ShellError> {
    axp_browser_proto::encode_control_request(req).map_err(map_proto_error)
}

/// Decode a length-prefixed JSON [`ShellControlRequest`] frame.
pub fn decode_control_request(frame: &[u8]) -> Result<ShellControlRequest, ShellError> {
    axp_browser_proto::decode_control_request(frame).map_err(map_proto_error)
}

/// Encode a [`ShellControlResponse`] as a length-prefixed JSON frame.
pub fn encode_control_response(resp: &ShellControlResponse) -> Result<Vec<u8>, ShellError> {
    axp_browser_proto::encode_control_response(resp).map_err(map_proto_error)
}

/// Decode a length-prefixed JSON [`ShellControlResponse`] frame.
pub fn decode_control_response(frame: &[u8]) -> Result<ShellControlResponse, ShellError> {
    axp_browser_proto::decode_control_response(frame).map_err(map_proto_error)
}

/// Cross-OS endpoint for reaching the host shell control server.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ControlEndpoint {
    /// Local Unix domain socket path on Unix targets.
    #[cfg(unix)]
    Unix(PathBuf),
    /// Loopback TCP socket address usable on Linux, macOS, and Windows.
    Tcp(SocketAddr),
}

/// Typed failure payload emitted when a control command cannot be delivered or is rejected.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ControlCommandFailure {
    /// Monotonic command identifier assigned when the command was enqueued.
    pub command_id: u64,
    /// Static variant label from [`ShellControlCommand::kind_name`].
    pub command_kind: &'static str,
    /// Human-readable error detail surfaced to the shell.
    pub reason: String,
}

/// Outcome emitted by `ControlSender` for every dispatched control command.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ControlCommandOutcome {
    /// Host accepted and acknowledged the control command.
    Ack {
        /// Monotonic command identifier.
        command_id: u64,
    },
    /// Command failed before or during transport, or was rejected by the host.
    Failed(ControlCommandFailure),
}

/// Callback invoked by `ControlSender` to deliver acknowledgements and failures.
pub type ControlOutcomeCallback = Arc<dyn Fn(ControlCommandOutcome) + Send + Sync>;

/// Shared tombstone set for dropping queued commands targeting closed tabs or windows.
#[derive(Debug, Default)]
pub struct CanceledTargets {
    closed_tabs: HashSet<u64>,
    closed_windows: HashSet<u64>,
}

impl CanceledTargets {
    /// Record `tab_id` as closed so queued commands for it are dropped before transport.
    pub fn cancel_tab(&mut self, tab_id: u64) {
        self.closed_tabs.insert(tab_id);
    }

    /// Record `window_id` as closed so queued commands for it are dropped before transport.
    pub fn cancel_window(&mut self, window_id: u64) {
        self.closed_windows.insert(window_id);
    }

    /// Return `true` if `tab_id` has been marked closed.
    #[must_use]
    pub fn is_tab_canceled(&self, tab_id: u64) -> bool {
        self.closed_tabs.contains(&tab_id)
    }

    /// Return `true` if `window_id` has been marked closed.
    #[must_use]
    pub fn is_window_canceled(&self, window_id: u64) -> bool {
        self.closed_windows.contains(&window_id)
    }

    /// Return `true` when `command` targets a closed tab or window and must be dropped.
    ///
    /// [`ShellControlCommand::CloseTab`] itself is never dropped so the close request
    /// still reaches the host.
    #[must_use]
    pub fn is_command_canceled(&self, command: &ShellControlCommand) -> bool {
        match command {
            ShellControlCommand::CloseTab { .. } => false,
            ShellControlCommand::TakeOver { tab_id }
            | ShellControlCommand::ResumeAgent { tab_id }
            | ShellControlCommand::Navigate { tab_id, .. }
            | ShellControlCommand::Back { tab_id }
            | ShellControlCommand::Forward { tab_id }
            | ShellControlCommand::Reload { tab_id }
            | ShellControlCommand::ActivateTab { tab_id }
            | ShellControlCommand::SetZoom { tab_id, .. } => self.closed_tabs.contains(tab_id),
            ShellControlCommand::SetSitePermission {
                tab_id: Some(tab_id),
                ..
            }
            | ShellControlCommand::SwitchWorkspace {
                tab_id: Some(tab_id),
                ..
            } => self.closed_tabs.contains(tab_id),
            ShellControlCommand::ToggleSplitPane { window_id } => {
                self.closed_windows.contains(window_id)
            }
            _ => false,
        }
    }
}

/// In-flight control command awaiting authoritative host state reconciliation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingCommand {
    /// Monotonic command identifier returned by `ControlSender::send`.
    pub command_id: u64,
    /// Static command variant label.
    pub command_kind: &'static str,
    /// Optional state URI expected to advance when the command commits.
    pub expected_uri: Option<String>,
    /// Authoritative host revision observed when the command was dispatched.
    pub base_revision: u64,
    /// Monotonic timestamp when the command was sent.
    pub sent_at: Instant,
}

/// Tracks unacknowledged [`PendingCommand`]s for busy-indicator and revision reconciliation.
#[derive(Debug, Default)]
pub struct PendingCommandTracker {
    pending: Vec<PendingCommand>,
}

impl PendingCommandTracker {
    /// Record a newly dispatched command awaiting host confirmation.
    pub fn record(&mut self, command: PendingCommand) {
        self.pending.push(command);
    }

    /// Return `true` if any pending command has waited at least [`PENDING_BUSY_THRESHOLD`].
    #[must_use]
    pub fn is_busy(&self, now: Instant) -> bool {
        self.pending
            .iter()
            .any(|cmd| now.saturating_duration_since(cmd.sent_at) >= PENDING_BUSY_THRESHOLD)
    }

    /// Clear pending commands reconciled or superseded by an authoritative host state update.
    ///
    /// Returns the cleared `command_id` values.
    pub fn reconcile_state_event(&mut self, uri: &str, revision: u64) -> Vec<u64> {
        let mut cleared = Vec::new();
        self.pending.retain(|cmd| {
            let uri_matches = cmd
                .expected_uri
                .as_deref()
                .is_none_or(|expected| expected == uri);
            if uri_matches && revision != cmd.base_revision {
                cleared.push(cmd.command_id);
                false
            } else {
                true
            }
        });
        cleared
    }

    /// Remove a pending command whose delivery or authorization failed.
    pub fn clear_failed(&mut self, command_id: u64) -> bool {
        let before = self.pending.len();
        self.pending.retain(|cmd| cmd.command_id != command_id);
        self.pending.len() != before
    }

    /// Remove and return all pending commands older than `timeout`.
    pub fn expire_timed_out(&mut self, now: Instant, timeout: Duration) -> Vec<PendingCommand> {
        let mut expired = Vec::new();
        let mut retained = Vec::with_capacity(self.pending.len());
        for cmd in self.pending.drain(..) {
            if now.saturating_duration_since(cmd.sent_at) >= timeout {
                expired.push(cmd);
            } else {
                retained.push(cmd);
            }
        }
        self.pending = retained;
        expired
    }

    /// Return the number of tracked pending commands.
    #[must_use]
    pub fn len(&self) -> usize {
        self.pending.len()
    }

    /// Return `true` when no commands are pending.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.pending.is_empty()
    }
}

/// Send a framed [`ShellControlRequest`] asynchronously over `endpoint` with bounded timeouts.
pub async fn send_control_request_endpoint_async(
    endpoint: &ControlEndpoint,
    request: &ShellControlRequest,
) -> Result<(), String> {
    match endpoint {
        #[cfg(unix)]
        ControlEndpoint::Unix(path) => {
            let stream = tokio::time::timeout(
                CONTROL_CONNECT_TIMEOUT,
                tokio::net::UnixStream::connect(path),
            )
            .await
            .map_err(|_| "control unix connect timed out".to_owned())?
            .map_err(|err| format!("control unix connect failed: {err}"))?;
            exchange_control_stream(stream, request).await
        }
        ControlEndpoint::Tcp(addr) => {
            if !addr.ip().is_loopback() {
                return Err("control tcp endpoint must be loopback".to_owned());
            }
            let stream = tokio::time::timeout(
                CONTROL_CONNECT_TIMEOUT,
                tokio::net::TcpStream::connect(addr),
            )
            .await
            .map_err(|_| "control tcp connect timed out".to_owned())?
            .map_err(|err| format!("control tcp connect failed: {err}"))?;
            exchange_control_stream(stream, request).await
        }
    }
}

/// Exchange one framed [`ShellControlRequest`] and [`ShellControlResponse`] over an async stream.
pub async fn exchange_control_stream<S>(
    mut stream: S,
    request: &ShellControlRequest,
) -> Result<(), String>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let encoded = encode_control_request(request).map_err(|err| err.to_string())?;
    tokio::time::timeout(CONTROL_IO_TIMEOUT, async {
        stream.write_all(&encoded).await?;
        stream.flush().await
    })
    .await
    .map_err(|_| "control request write timed out".to_owned())?
    .map_err(|err| format!("control request write failed: {err}"))?;

    let frame = tokio::time::timeout(CONTROL_IO_TIMEOUT, read_control_frame_async(&mut stream))
        .await
        .map_err(|_| "control response read timed out".to_owned())??;

    let resp = decode_control_response(&frame).map_err(|err| err.to_string())?;
    if !resp.ok {
        let detail = resp.error.unwrap_or_else(|| "request rejected".to_owned());
        return Err(format!("control request rejected: {detail}"));
    }
    Ok(())
}

async fn read_control_frame_async<S>(stream: &mut S) -> Result<Vec<u8>, String>
where
    S: AsyncRead + Unpin,
{
    let mut prefix = [0u8; FRAME_PREFIX_BYTES];
    stream
        .read_exact(&mut prefix)
        .await
        .map_err(|err| format!("control response header read failed: {err}"))?;
    let payload_len = usize::try_from(u32::from_be_bytes(prefix))
        .map_err(|_| "control response length overflow".to_owned())?;
    if payload_len > MAX_CONTROL_FRAME_BYTES {
        return Err("control response exceeds max frame size".to_owned());
    }
    let mut frame = vec![0u8; FRAME_PREFIX_BYTES + payload_len];
    frame[..FRAME_PREFIX_BYTES].copy_from_slice(&prefix);
    stream
        .read_exact(&mut frame[FRAME_PREFIX_BYTES..])
        .await
        .map_err(|err| format!("control response body read failed: {err}"))?;
    Ok(frame)
}

/// Send a framed [`ShellControlRequest`] over `endpoint` with bounded I/O timeouts.
pub fn send_control_request_endpoint(
    endpoint: &ControlEndpoint,
    request: &ShellControlRequest,
) -> Result<(), String> {
    match endpoint {
        #[cfg(unix)]
        ControlEndpoint::Unix(path) => send_control_request_blocking(path, request),
        ControlEndpoint::Tcp(addr) => send_control_request_tcp(*addr, request),
    }
}

/// Send a framed [`ShellControlRequest`] over a loopback TCP connection with bounded timeouts.
pub fn send_control_request_tcp(
    addr: SocketAddr,
    request: &ShellControlRequest,
) -> Result<(), String> {
    use std::net::TcpStream;

    if !addr.ip().is_loopback() {
        return Err("control tcp endpoint must be loopback".to_owned());
    }
    let stream = TcpStream::connect_timeout(&addr, CONTROL_CONNECT_TIMEOUT)
        .map_err(|err| err.to_string())?;
    stream
        .set_read_timeout(Some(CONTROL_IO_TIMEOUT))
        .map_err(|err| err.to_string())?;
    stream
        .set_write_timeout(Some(CONTROL_IO_TIMEOUT))
        .map_err(|err| err.to_string())?;
    exchange_control_stream_blocking(stream, request)
}

#[cfg(unix)]
pub(crate) fn send_control_request_blocking(
    socket_path: &std::path::Path,
    request: &ShellControlRequest,
) -> Result<(), String> {
    use std::os::unix::net::UnixStream;

    let stream = UnixStream::connect(socket_path).map_err(|err| err.to_string())?;
    stream
        .set_read_timeout(Some(CONTROL_IO_TIMEOUT))
        .map_err(|err| err.to_string())?;
    stream
        .set_write_timeout(Some(CONTROL_IO_TIMEOUT))
        .map_err(|err| err.to_string())?;
    exchange_control_stream_blocking(stream, request)
}

fn exchange_control_stream_blocking<S: std::io::Read + std::io::Write>(
    mut stream: S,
    request: &ShellControlRequest,
) -> Result<(), String> {
    let encoded = encode_control_request(request).map_err(|err| err.to_string())?;
    stream.write_all(&encoded).map_err(|err| err.to_string())?;
    stream.flush().map_err(|err| err.to_string())?;

    let mut prefix = [0u8; FRAME_PREFIX_BYTES];
    stream
        .read_exact(&mut prefix)
        .map_err(|err| err.to_string())?;
    let payload_len = usize::try_from(u32::from_be_bytes(prefix))
        .map_err(|_| "control response length overflow".to_owned())?;
    if payload_len > MAX_CONTROL_FRAME_BYTES {
        return Err("control response exceeds max frame size".to_owned());
    }
    let mut frame = vec![0u8; FRAME_PREFIX_BYTES + payload_len];
    frame[..FRAME_PREFIX_BYTES].copy_from_slice(&prefix);
    stream
        .read_exact(&mut frame[FRAME_PREFIX_BYTES..])
        .map_err(|err| err.to_string())?;
    let resp = decode_control_response(&frame).map_err(|err| err.to_string())?;
    if !resp.ok {
        let detail = resp.error.unwrap_or_else(|| "request rejected".to_owned());
        return Err(format!("control request rejected: {detail}"));
    }
    Ok(())
}

#[derive(Debug)]
struct QueuedControlCommand {
    command_id: u64,
    command: ShellControlCommand,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CoalesceKey {
    SetZoom(u64),
}

fn coalesce_key(command: &ShellControlCommand) -> Option<CoalesceKey> {
    match command {
        ShellControlCommand::SetZoom { tab_id, .. } => Some(CoalesceKey::SetZoom(*tab_id)),
        _ => None,
    }
}

fn coalesce_batch(batch: Vec<QueuedControlCommand>) -> Vec<QueuedControlCommand> {
    let mut out: Vec<QueuedControlCommand> = Vec::with_capacity(batch.len());
    for item in batch {
        if let Some(key) = coalesce_key(&item.command)
            && let Some(existing) = out
                .iter_mut()
                .rev()
                .find(|entry| coalesce_key(&entry.command) == Some(key))
        {
            *existing = item;
            continue;
        }
        out.push(item);
    }
    out
}

fn notify_outcome(callback: Option<&ControlOutcomeCallback>, outcome: ControlCommandOutcome) {
    if let Some(cb) = callback {
        cb(outcome);
    } else if let ControlCommandOutcome::Failed(failure) = outcome {
        eprintln!(
            "axp-browser shell control command {} ({}) failed: {}",
            failure.command_id, failure.command_kind, failure.reason
        );
    }
}

fn is_target_canceled(
    canceled_targets: &Arc<Mutex<CanceledTargets>>,
    command: &ShellControlCommand,
) -> bool {
    canceled_targets
        .lock()
        .map(|guard| guard.is_command_canceled(command))
        .unwrap_or(false)
}

async fn run_control_worker(
    endpoint: ControlEndpoint,
    control_token: String,
    mut rx: mpsc::Receiver<QueuedControlCommand>,
    canceled_targets: Arc<Mutex<CanceledTargets>>,
    on_outcome: Option<ControlOutcomeCallback>,
) {
    while let Some(first) = rx.recv().await {
        let mut batch = vec![first];
        while let Ok(next) = rx.try_recv() {
            batch.push(next);
        }
        for item in coalesce_batch(batch) {
            if is_target_canceled(&canceled_targets, &item.command) {
                continue;
            }
            let command_kind = item.command.kind_name();
            let request = ShellControlRequest {
                token: Some(control_token.clone()),
                command: item.command,
            };
            let outcome = match send_control_request_endpoint_async(&endpoint, &request).await {
                Ok(()) => ControlCommandOutcome::Ack {
                    command_id: item.command_id,
                },
                Err(reason) => ControlCommandOutcome::Failed(ControlCommandFailure {
                    command_id: item.command_id,
                    command_kind,
                    reason,
                }),
            };
            notify_outcome(on_outcome.as_ref(), outcome);
        }
    }
}

/// Off-UI-thread control command dispatcher backed by a single-threaded Tokio runtime.
pub struct ControlSender {
    tx: Option<mpsc::Sender<QueuedControlCommand>>,
    worker: Option<std::thread::JoinHandle<()>>,
    next_command_id: AtomicU64,
    on_outcome: Option<ControlOutcomeCallback>,
    unconfigured_reason: Option<String>,
}

impl fmt::Debug for ControlSender {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ControlSender")
            .field("configured", &self.unconfigured_reason.is_none())
            .field(
                "next_command_id",
                &self.next_command_id.load(Ordering::Relaxed),
            )
            .finish()
    }
}

impl ControlSender {
    /// Spawn a [`ControlSender`] with explicit cancellation state and outcome callback.
    ///
    /// When `endpoint` or `control_token` is missing or empty, returns a sender that
    /// reports a typed [`ControlCommandFailure`] on every [`Self::send`] instead of
    /// silently dropping commands.
    pub fn spawn_with_callbacks(
        endpoint: Option<ControlEndpoint>,
        control_token: Option<String>,
        canceled_targets: Arc<Mutex<CanceledTargets>>,
        on_outcome: Option<ControlOutcomeCallback>,
    ) -> Option<Self> {
        let (endpoint, control_token) = match (endpoint, control_token) {
            (Some(ep), Some(tok)) if !tok.is_empty() => (ep, tok),
            (None, _) => {
                return Some(Self::unconfigured(
                    on_outcome,
                    "shell control endpoint is not configured".to_owned(),
                ));
            }
            (_, _) => {
                return Some(Self::unconfigured(
                    on_outcome,
                    "shell control token is missing or empty".to_owned(),
                ));
            }
        };

        let (tx, rx) = mpsc::channel::<QueuedControlCommand>(CONTROL_QUEUE_CAPACITY);
        let worker_outcome = on_outcome.clone();
        let worker = match std::thread::Builder::new()
            .name("axp-shell-control-tx".to_owned())
            .spawn(move || {
                let runtime = match tokio::runtime::Builder::new_current_thread()
                    .enable_io()
                    .enable_time()
                    .build()
                {
                    Ok(rt) => rt,
                    Err(err) => {
                        notify_outcome(
                            worker_outcome.as_ref(),
                            ControlCommandOutcome::Failed(ControlCommandFailure {
                                command_id: 0,
                                command_kind: "ControlWorkerInit",
                                reason: format!("control runtime init failed: {err}"),
                            }),
                        );
                        return;
                    }
                };
                runtime.block_on(run_control_worker(
                    endpoint,
                    control_token,
                    rx,
                    canceled_targets,
                    worker_outcome,
                ));
            }) {
            Ok(handle) => handle,
            Err(err) => {
                notify_outcome(
                    on_outcome.as_ref(),
                    ControlCommandOutcome::Failed(ControlCommandFailure {
                        command_id: 0,
                        command_kind: "ControlWorkerSpawn",
                        reason: format!("control worker spawn failed: {err}"),
                    }),
                );
                return None;
            }
        };

        Some(Self {
            tx: Some(tx),
            worker: Some(worker),
            next_command_id: AtomicU64::new(1),
            on_outcome,
            unconfigured_reason: None,
        })
    }

    fn unconfigured(on_outcome: Option<ControlOutcomeCallback>, reason: String) -> Self {
        Self {
            tx: None,
            worker: None,
            next_command_id: AtomicU64::new(1),
            on_outcome,
            unconfigured_reason: Some(reason),
        }
    }

    /// Enqueue `command` for delivery and return its monotonic `command_id`.
    ///
    /// Missing endpoint/token configuration, queue saturation, or disconnected worker
    /// errors are surfaced through [`ControlOutcomeCallback`] rather than dropped.
    pub fn send(&self, command: ShellControlCommand) -> u64 {
        let command_id = self.next_command_id.fetch_add(1, Ordering::Relaxed);
        let command_kind = command.kind_name();

        if let Some(reason) = self.unconfigured_reason.as_ref() {
            notify_outcome(
                self.on_outcome.as_ref(),
                ControlCommandOutcome::Failed(ControlCommandFailure {
                    command_id,
                    command_kind,
                    reason: reason.clone(),
                }),
            );
            return command_id;
        }

        let Some(tx) = self.tx.as_ref() else {
            notify_outcome(
                self.on_outcome.as_ref(),
                ControlCommandOutcome::Failed(ControlCommandFailure {
                    command_id,
                    command_kind,
                    reason: "shell control sender is closed".to_owned(),
                }),
            );
            return command_id;
        };

        if let Err(err) = tx.try_send(QueuedControlCommand {
            command_id,
            command,
        }) {
            notify_outcome(
                self.on_outcome.as_ref(),
                ControlCommandOutcome::Failed(ControlCommandFailure {
                    command_id,
                    command_kind,
                    reason: format!("shell control queue rejected command: {err}"),
                }),
            );
        }
        command_id
    }
}

impl Drop for ControlSender {
    fn drop(&mut self) {
        self.tx.take();
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axp_browser_proto::PermissionKind;

    #[test]
    fn redacts_token_in_debug() {
        let auth = ShellControlAuth::new(b"super-secret-token".to_vec()).expect("valid token");
        let rendered = format!("{auth:?}");
        assert!(rendered.contains("<redacted>"));
        assert!(!rendered.contains("super-secret-token"));
    }

    #[test]
    fn enforces_two_tier_authorization() {
        let token = b"minted-shell-token-0123456789".to_vec();
        let auth = ShellControlAuth::new(token.clone()).expect("valid token");

        let open_cmd = ShellControlCommand::OpenExternalUrl {
            url: "https://example.com".to_owned(),
            activation_token: None,
        };
        assert_eq!(
            auth.authorize(None, &open_cmd).expect("unprivileged open"),
            ControlPrivilege::UnprivilegedCli
        );
        assert_eq!(
            auth.authorize(Some(&token), &open_cmd)
                .expect("privileged open"),
            ControlPrivilege::PrivilegedShell
        );

        let privileged_cmds = [
            ShellControlCommand::GrantAgent {
                session_id: "s1".to_owned(),
                capability: "input".to_owned(),
            },
            ShellControlCommand::ApprovePermission {
                request_id: "r1".to_owned(),
                kind: PermissionKind::Notifications,
                allow: true,
                persist: false,
            },
            ShellControlCommand::FillCredential {
                entry_id: "c1".to_owned(),
                origin: "https://example.com".to_owned(),
            },
            ShellControlCommand::TakeOver { tab_id: 1 },
            ShellControlCommand::ResumeAgent { tab_id: 1 },
            ShellControlCommand::KillRendererSlot { slot_id: 2 },
            ShellControlCommand::SwitchWorkspace {
                profile_id: "default".to_owned(),
                workspace_id: "main".to_owned(),
                tab_id: Some(1),
            },
            ShellControlCommand::SyncConfigure {
                enabled: true,
                backend: "webdav".to_owned(),
                endpoint: None,
                token_ref: None,
                allow_loopback_http: false,
            },
            ShellControlCommand::SyncTrigger,
            ShellControlCommand::ExtensionSetEnabled {
                id: "ublock".to_owned(),
                enabled: true,
            },
            ShellControlCommand::AgentControl {
                action: "takeover".to_owned(),
            },
            ShellControlCommand::SettingsUpdate {
                key: "default_zoom_percent".to_owned(),
                value: "110".to_owned(),
            },
            ShellControlCommand::SetZoom {
                tab_id: 1,
                delta_milli: 100,
            },
            ShellControlCommand::ToggleSplitPane { window_id: 1 },
        ];

        for cmd in &privileged_cmds {
            assert!(matches!(
                auth.authorize(None, cmd),
                Err(ShellError::PrivilegedActionDenied(_))
            ));
            assert!(matches!(
                auth.authorize(Some(b"wrong-token"), cmd),
                Err(ShellError::Unauthorized(_))
            ));
            assert_eq!(
                auth.authorize(Some(&token), cmd).expect("authorized"),
                ControlPrivilege::PrivilegedShell
            );
        }
    }

    #[test]
    fn encodes_and_decodes_control_frame_roundtrip() {
        let cmds = [
            ShellControlCommand::OpenExternalUrl {
                url: "https://example.org/docs".to_owned(),
                activation_token: Some("act-1".to_owned()),
            },
            ShellControlCommand::SyncConfigure {
                enabled: true,
                backend: "local_dir".to_owned(),
                endpoint: None,
                token_ref: None,
                allow_loopback_http: false,
            },
            ShellControlCommand::SyncTrigger,
            ShellControlCommand::ExtensionSetEnabled {
                id: "ext-42".to_owned(),
                enabled: false,
            },
            ShellControlCommand::AgentControl {
                action: "resume".to_owned(),
            },
            ShellControlCommand::SettingsUpdate {
                key: "search_engine".to_owned(),
                value: "DuckDuckGo".to_owned(),
            },
            ShellControlCommand::SetZoom {
                tab_id: 3,
                delta_milli: -50,
            },
            ShellControlCommand::ToggleSplitPane { window_id: 2 },
        ];
        for cmd in cmds {
            let encoded = encode_control_frame(&cmd).expect("encode");
            let decoded = decode_control_frame(&encoded).expect("decode");
            assert_eq!(decoded, cmd);
        }
    }

    #[test]
    fn rejects_oversized_control_frame() {
        let oversized_url = "a".repeat(MAX_CONTROL_FRAME_BYTES + 16);
        let cmd = ShellControlCommand::OpenExternalUrl {
            url: oversized_url,
            activation_token: None,
        };
        assert!(matches!(
            encode_control_frame(&cmd),
            Err(ShellError::ControlFrameTooLarge { .. })
        ));

        let mut raw = Vec::with_capacity(4);
        let too_big = u32::try_from(MAX_CONTROL_FRAME_BYTES + 1).expect("fits u32");
        raw.extend_from_slice(&too_big.to_be_bytes());
        assert!(matches!(
            decode_control_frame(&raw),
            Err(ShellError::ControlFrameTooLarge { .. })
        ));
    }

    #[test]
    fn rejects_empty_token_and_truncated_or_mismatched_frames() {
        assert!(matches!(
            ShellControlAuth::new(Vec::new()),
            Err(ShellError::Unauthorized(_))
        ));

        let auth = ShellControlAuth::new(b"valid-token".to_vec()).expect("valid token");
        let open_cmd = ShellControlCommand::OpenExternalUrl {
            url: "https://example.com".to_owned(),
            activation_token: None,
        };
        assert!(matches!(
            auth.authorize(Some(b""), &open_cmd),
            Err(ShellError::Unauthorized(_))
        ));

        assert!(matches!(
            decode_control_frame(&[0, 1, 2]),
            Err(ShellError::Serialization(_))
        ));

        let mut mismatched = Vec::new();
        mismatched.extend_from_slice(&10u32.to_be_bytes());
        mismatched.extend_from_slice(b"{}");
        assert!(matches!(
            decode_control_frame(&mismatched),
            Err(ShellError::Serialization(_))
        ));
    }

    #[test]
    fn canceled_targets_drops_closed_tab_and_window_commands_but_keeps_close_tab() {
        let mut canceled = CanceledTargets::default();
        canceled.cancel_tab(7);
        canceled.cancel_window(3);

        assert!(canceled.is_tab_canceled(7));
        assert!(canceled.is_window_canceled(3));
        assert!(canceled.is_command_canceled(&ShellControlCommand::SetZoom {
            tab_id: 7,
            delta_milli: 100,
        }));
        assert!(
            canceled.is_command_canceled(&ShellControlCommand::ToggleSplitPane { window_id: 3 })
        );
        assert!(!canceled.is_command_canceled(&ShellControlCommand::CloseTab { tab_id: 7 }));
        assert!(
            !canceled.is_command_canceled(&ShellControlCommand::SetZoom {
                tab_id: 8,
                delta_milli: 100,
            })
        );
    }

    #[test]
    fn coalesce_batch_keeps_latest_zoom_per_tab_and_preserves_order() {
        let batch = vec![
            QueuedControlCommand {
                command_id: 1,
                command: ShellControlCommand::SetZoom {
                    tab_id: 1,
                    delta_milli: 50,
                },
            },
            QueuedControlCommand {
                command_id: 2,
                command: ShellControlCommand::Reload { tab_id: 1 },
            },
            QueuedControlCommand {
                command_id: 3,
                command: ShellControlCommand::SetZoom {
                    tab_id: 1,
                    delta_milli: 150,
                },
            },
            QueuedControlCommand {
                command_id: 4,
                command: ShellControlCommand::SetZoom {
                    tab_id: 2,
                    delta_milli: -50,
                },
            },
        ];

        let coalesced = coalesce_batch(batch);
        assert_eq!(coalesced.len(), 3);
        assert_eq!(coalesced[0].command_id, 3);
        assert_eq!(
            coalesced[0].command,
            ShellControlCommand::SetZoom {
                tab_id: 1,
                delta_milli: 150,
            }
        );
        assert_eq!(coalesced[1].command_id, 2);
        assert_eq!(coalesced[2].command_id, 4);
    }

    #[test]
    fn pending_command_tracker_handles_busy_reconcile_and_expiry() {
        let now = Instant::now();
        let mut tracker = PendingCommandTracker::default();
        tracker.record(PendingCommand {
            command_id: 10,
            command_kind: "Navigate",
            expected_uri: Some("state://browser/tabs".to_owned()),
            base_revision: 5,
            sent_at: now,
        });
        tracker.record(PendingCommand {
            command_id: 11,
            command_kind: "SettingsUpdate",
            expected_uri: Some("state://browser/settings".to_owned()),
            base_revision: 2,
            sent_at: now,
        });

        assert!(!tracker.is_busy(now));
        assert!(tracker.is_busy(now + PENDING_BUSY_THRESHOLD));

        let cleared = tracker.reconcile_state_event("state://browser/tabs", 6);
        assert_eq!(cleared, vec![10]);
        assert_eq!(tracker.len(), 1);

        let expired =
            tracker.expire_timed_out(now + PENDING_COMMAND_TIMEOUT, PENDING_COMMAND_TIMEOUT);
        assert_eq!(expired.len(), 1);
        assert_eq!(expired[0].command_id, 11);
        assert!(tracker.is_empty());
    }

    #[test]
    fn missing_endpoint_or_token_surfaces_typed_failure() {
        let outcomes = Arc::new(Mutex::new(Vec::new()));
        let sink = Arc::clone(&outcomes);
        let cb: ControlOutcomeCallback = Arc::new(move |outcome| {
            if let Ok(mut guard) = sink.lock() {
                guard.push(outcome);
            }
        });

        let sender = ControlSender::spawn_with_callbacks(
            None,
            Some("tok".to_owned()),
            Arc::new(Mutex::new(CanceledTargets::default())),
            Some(cb),
        )
        .expect("unconfigured sender");
        let id = sender.send(ShellControlCommand::SyncTrigger);

        let recorded = outcomes.lock().expect("lock outcomes");
        assert_eq!(recorded.len(), 1);
        assert!(matches!(
            &recorded[0],
            ControlCommandOutcome::Failed(ControlCommandFailure {
                command_id,
                command_kind: "SyncTrigger",
                reason,
            }) if *command_id == id && reason.contains("endpoint")
        ));
    }
}
