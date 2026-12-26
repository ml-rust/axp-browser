//! Cross-OS single-instance profile lock and authenticated URL handoff.

use std::fmt;
use std::fs::{self, File, OpenOptions};
use std::path::{Path, PathBuf};
use std::sync::{Arc, mpsc};
use std::time::Duration;

use axp_browser_host::mint_surface_token;
use axp_browser_proto::{check_path_not_symlink, unique_temp_path, write_and_sync_temp};
use serde::{Deserialize, Serialize};
use subtle::ConstantTimeEq as _;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::sync::watch;

/// Maximum time a secondary instance waits to connect to the primary listener.
pub const HANDOFF_CONNECT_TIMEOUT: Duration = Duration::from_millis(500);

/// Maximum time a secondary instance waits for a [`HandoffResponse`].
pub const HANDOFF_RESPONSE_TIMEOUT: Duration = Duration::from_millis(1000);

/// Maximum serialized JSON payload size permitted for a handoff frame (`64 KiB`).
pub const MAX_HANDOFF_FRAME_BYTES: usize = 64 * 1024;

const FRAME_PREFIX_BYTES: usize = 4;
const LOCK_FILE_NAME: &str = "instance.lock";
const TOKEN_FILE_NAME: &str = "instance.token";
const TOKEN_TMP_PREFIX: &str = ".instance.token.tmp.";

/// Callback invoked on the primary instance when a secondary instance forwards URLs.
pub type HandoffCallback = Arc<dyn Fn(Vec<String>, bool) + Send + Sync>;

/// Typed error returned by single-instance lock acquisition and handoff.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SingleInstanceError {
    /// Filesystem or local socket/pipe I/O error.
    Io(String),
    /// Frame encoding or JSON serialization error.
    Serialization(String),
    /// CSPRNG token generation error.
    Entropy(String),
    /// Symlink detected on a security-sensitive lock, token, or socket path.
    SymlinkRejected(String),
    /// Primary instance rejected the secondary handoff request.
    HandoffRejected(String),
    /// Secondary connect or response exceeded its bounded timeout.
    HandoffTimeout(String),
    /// Listener background runtime or thread initialization failed.
    RuntimeInit(String),
}

impl fmt::Display for SingleInstanceError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(msg) => write!(f, "single-instance I/O error: {msg}"),
            Self::Serialization(msg) => write!(f, "single-instance serialization error: {msg}"),
            Self::Entropy(msg) => write!(f, "single-instance entropy error: {msg}"),
            Self::SymlinkRejected(msg) => write!(f, "single-instance symlink rejected: {msg}"),
            Self::HandoffRejected(msg) => write!(f, "single-instance handoff rejected: {msg}"),
            Self::HandoffTimeout(msg) => write!(f, "single-instance handoff timed out: {msg}"),
            Self::RuntimeInit(msg) => write!(f, "single-instance runtime init error: {msg}"),
        }
    }
}

impl std::error::Error for SingleInstanceError {}

/// Authenticated request sent from a secondary launch to the running primary instance.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HandoffRequest {
    /// Hex-encoded CSPRNG token read from `<profile_data_dir>/instance.token`.
    pub token: String,
    /// Target URLs to open in the running primary instance.
    pub urls: Vec<String>,
    /// Whether the primary instance should raise and focus its active window.
    pub activate_window: bool,
}

impl fmt::Debug for HandoffRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("HandoffRequest")
            .field("token", &"<redacted>")
            .field("urls", &self.urls)
            .field("activate_window", &self.activate_window)
            .finish()
    }
}

/// Response returned by the primary instance after evaluating a [`HandoffRequest`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum HandoffResponse {
    /// Token verified and URLs dispatched to the primary instance callback.
    Accepted,
    /// Token invalid or request malformed.
    Rejected {
        /// Diagnostic rejection reason.
        reason: String,
    },
}

/// Outcome of [`acquire_or_handoff`].
#[derive(Debug)]
pub enum InstanceOutcome {
    /// This process acquired the profile lock and owns the active handoff listener.
    Primary(SingleInstanceGuard),
    /// An existing primary instance accepted the handoff; caller can exit `0`.
    HandedOff,
}

/// RAII guard owning the profile lock, handoff token file, and listener thread.
pub struct SingleInstanceGuard {
    _lock_file: File,
    token_path: PathBuf,
    #[cfg(unix)]
    socket_path: PathBuf,
    #[cfg(windows)]
    pipe_name: String,
    shutdown_tx: Option<watch::Sender<bool>>,
    worker: Option<std::thread::JoinHandle<()>>,
}

impl fmt::Debug for SingleInstanceGuard {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut s = f.debug_struct("SingleInstanceGuard");
        s.field("token_path", &self.token_path);
        #[cfg(unix)]
        s.field("socket_path", &self.socket_path);
        #[cfg(windows)]
        s.field("pipe_name", &self.pipe_name);
        s.finish()
    }
}

impl SingleInstanceGuard {
    /// Return the path to the active owner-only `instance.token` file.
    #[must_use]
    pub fn token_path(&self) -> &Path {
        &self.token_path
    }

    /// Return the bound Unix domain socket path for this profile.
    #[cfg(unix)]
    #[must_use]
    pub fn socket_path(&self) -> &Path {
        &self.socket_path
    }

    /// Return the bound Windows Named Pipe path for this profile.
    #[cfg(windows)]
    #[must_use]
    pub fn pipe_name(&self) -> &str {
        &self.pipe_name
    }
}

impl Drop for SingleInstanceGuard {
    fn drop(&mut self) {
        if let Some(tx) = self.shutdown_tx.take() {
            let _ = tx.send(true);
        }
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
        #[cfg(unix)]
        {
            let _ = fs::remove_file(&self.socket_path);
        }
        let _ = fs::remove_file(&self.token_path);
    }
}

/// Acquire the per-profile single-instance lock or hand off `urls` to the running primary.
pub fn acquire_or_handoff(
    profile_data_dir: &Path,
    runtime_dir: &Path,
    urls: Vec<String>,
    on_handoff: HandoffCallback,
) -> Result<InstanceOutcome, SingleInstanceError> {
    ensure_dir(profile_data_dir)?;
    ensure_dir(runtime_dir)?;

    let lock_file = open_lock_file(profile_data_dir)?;
    match lock_file.try_lock() {
        Ok(()) => {
            let guard = start_primary(lock_file, profile_data_dir, runtime_dir, on_handoff)?;
            Ok(InstanceOutcome::Primary(guard))
        }
        Err(fs::TryLockError::WouldBlock) => {
            match run_secondary_handoff(profile_data_dir, runtime_dir, urls) {
                Ok(()) => Ok(InstanceOutcome::HandedOff),
                Err(handoff_err) => {
                    if matches!(handoff_err, SingleInstanceError::HandoffRejected(_)) {
                        return Err(handoff_err);
                    }
                    if lock_file.try_lock().is_ok() {
                        let guard =
                            start_primary(lock_file, profile_data_dir, runtime_dir, on_handoff)?;
                        Ok(InstanceOutcome::Primary(guard))
                    } else {
                        Err(handoff_err)
                    }
                }
            }
        }
        Err(fs::TryLockError::Error(err)) => Err(SingleInstanceError::Io(format!(
            "acquire profile lock failed: {err}"
        ))),
    }
}

fn ensure_dir(dir: &Path) -> Result<(), SingleInstanceError> {
    let exists = check_path_not_symlink(dir).map_err(map_proto_err)?;
    if !exists {
        fs::create_dir_all(dir).map_err(|err| {
            SingleInstanceError::Io(format!("create dir {}: {err}", dir.display()))
        })?;
    }
    Ok(())
}

fn open_lock_file(profile_data_dir: &Path) -> Result<File, SingleInstanceError> {
    let lock_path = profile_data_dir.join(LOCK_FILE_NAME);
    let _ = check_path_not_symlink(&lock_path).map_err(map_proto_err)?;
    let mut opts = OpenOptions::new();
    opts.read(true).write(true).create(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    opts.open(&lock_path).map_err(|err| {
        SingleInstanceError::Io(format!("open lock file {}: {err}", lock_path.display()))
    })
}

fn write_token_file(profile_data_dir: &Path, token: &str) -> Result<PathBuf, SingleInstanceError> {
    let token_path = profile_data_dir.join(TOKEN_FILE_NAME);
    let _ = check_path_not_symlink(&token_path).map_err(map_proto_err)?;
    let tmp_path = unique_temp_path(profile_data_dir, TOKEN_TMP_PREFIX);
    if let Err(err) = write_and_sync_temp(&tmp_path, token.as_bytes()) {
        let _ = fs::remove_file(&tmp_path);
        return Err(map_proto_err(err));
    }
    if let Err(err) = fs::rename(&tmp_path, &token_path) {
        let _ = fs::remove_file(&tmp_path);
        return Err(SingleInstanceError::Io(format!(
            "rename handoff token failed: {err}"
        )));
    }
    Ok(token_path)
}

fn read_token_file(profile_data_dir: &Path) -> Result<String, SingleInstanceError> {
    let token_path = profile_data_dir.join(TOKEN_FILE_NAME);
    if !check_path_not_symlink(&token_path).map_err(map_proto_err)? {
        return Err(SingleInstanceError::Io(format!(
            "handoff token not found: {}",
            token_path.display()
        )));
    }
    let raw = fs::read_to_string(&token_path).map_err(|err| {
        SingleInstanceError::Io(format!(
            "read handoff token {}: {err}",
            token_path.display()
        ))
    })?;
    let trimmed = raw.trim().to_owned();
    if trimmed.is_empty() {
        return Err(SingleInstanceError::Io(
            "handoff token file is empty".to_owned(),
        ));
    }
    Ok(trimmed)
}

fn hash_bytes_fnv1a(parts: &[&[u8]]) -> String {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for part in parts {
        for &byte in *part {
            hash ^= u64::from(byte);
            hash = hash.wrapping_mul(0x0100_0000_01b3);
        }
        hash ^= 0xff;
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    format!("{hash:016x}")
}

fn hash_profile_dir(profile_data_dir: &Path) -> String {
    let canonical =
        fs::canonicalize(profile_data_dir).unwrap_or_else(|_| profile_data_dir.to_path_buf());
    let text = canonical.to_string_lossy();
    hash_bytes_fnv1a(&[text.as_bytes()])
}

#[cfg(unix)]
fn unix_socket_path(profile_data_dir: &Path, runtime_dir: &Path) -> PathBuf {
    let hash = hash_profile_dir(profile_data_dir);
    runtime_dir.join(format!("axp-browser-{hash}.sock"))
}

#[cfg(any(target_os = "windows", test))]
fn format_windows_pipe_name(profile_data_dir: &Path, user_domain: &str, user_name: &str) -> String {
    let user_hash = hash_bytes_fnv1a(&[user_domain.as_bytes(), user_name.as_bytes()]);
    let profile_hash = hash_profile_dir(profile_data_dir);
    format!(r"\\.\pipe\axp-browser-{user_hash}-{profile_hash}")
}

#[cfg(windows)]
fn windows_pipe_name(profile_data_dir: &Path) -> String {
    let domain = std::env::var("USERDOMAIN").unwrap_or_default();
    let user = std::env::var("USERNAME").unwrap_or_default();
    format_windows_pipe_name(profile_data_dir, &domain, &user)
}

fn constant_time_eq(lhs: &[u8], rhs: &[u8]) -> bool {
    bool::from(lhs.ct_eq(rhs))
}

fn encode_frame<T: Serialize>(value: &T) -> Result<Vec<u8>, SingleInstanceError> {
    let payload = serde_json::to_vec(value)
        .map_err(|err| SingleInstanceError::Serialization(err.to_string()))?;
    if payload.len() > MAX_HANDOFF_FRAME_BYTES {
        return Err(SingleInstanceError::Serialization(format!(
            "handoff frame {} exceeds limit {MAX_HANDOFF_FRAME_BYTES}",
            payload.len()
        )));
    }
    let len = u32::try_from(payload.len()).map_err(|_| {
        SingleInstanceError::Serialization("handoff frame length overflow".to_owned())
    })?;
    let mut frame = Vec::with_capacity(FRAME_PREFIX_BYTES + payload.len());
    frame.extend_from_slice(&len.to_be_bytes());
    frame.extend_from_slice(&payload);
    Ok(frame)
}

async fn write_frame_async<S>(stream: &mut S, frame: &[u8]) -> Result<(), SingleInstanceError>
where
    S: AsyncWrite + Unpin,
{
    tokio::time::timeout(HANDOFF_RESPONSE_TIMEOUT, async {
        stream.write_all(frame).await?;
        stream.flush().await
    })
    .await
    .map_err(|_| SingleInstanceError::HandoffTimeout("write handoff frame timed out".to_owned()))?
    .map_err(|err| SingleInstanceError::Io(format!("write handoff frame failed: {err}")))
}

async fn read_frame_async<S, T>(stream: &mut S) -> Result<T, SingleInstanceError>
where
    S: AsyncRead + Unpin,
    T: serde::de::DeserializeOwned,
{
    let payload =
        tokio::time::timeout(HANDOFF_RESPONSE_TIMEOUT, async {
            let mut prefix = [0u8; FRAME_PREFIX_BYTES];
            stream.read_exact(&mut prefix).await.map_err(|err| {
                SingleInstanceError::Io(format!("read handoff header failed: {err}"))
            })?;
            let payload_len = usize::try_from(u32::from_be_bytes(prefix)).map_err(|_| {
                SingleInstanceError::Serialization("handoff frame length overflow".to_owned())
            })?;
            if payload_len > MAX_HANDOFF_FRAME_BYTES {
                return Err(SingleInstanceError::Serialization(format!(
                    "handoff frame {payload_len} exceeds limit {MAX_HANDOFF_FRAME_BYTES}"
                )));
            }
            let mut buf = vec![0u8; payload_len];
            stream.read_exact(&mut buf).await.map_err(|err| {
                SingleInstanceError::Io(format!("read handoff body failed: {err}"))
            })?;
            Ok::<Vec<u8>, SingleInstanceError>(buf)
        })
        .await
        .map_err(|_| {
            SingleInstanceError::HandoffTimeout("read handoff frame timed out".to_owned())
        })??;

    serde_json::from_slice(&payload)
        .map_err(|err| SingleInstanceError::Serialization(err.to_string()))
}

async fn handle_incoming_stream<S>(
    mut stream: S,
    expected_token: &str,
    on_handoff: &HandoffCallback,
) where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let response = match read_frame_async::<_, HandoffRequest>(&mut stream).await {
        Ok(req) => {
            if constant_time_eq(req.token.as_bytes(), expected_token.as_bytes()) {
                on_handoff(req.urls, req.activate_window);
                HandoffResponse::Accepted
            } else {
                HandoffResponse::Rejected {
                    reason: "invalid handoff token".to_owned(),
                }
            }
        }
        Err(err) => HandoffResponse::Rejected {
            reason: err.to_string(),
        },
    };

    if let Ok(encoded) = encode_frame(&response) {
        let _ = write_frame_async(&mut stream, &encoded).await;
    }
}

fn start_primary(
    lock_file: File,
    profile_data_dir: &Path,
    runtime_dir: &Path,
    on_handoff: HandoffCallback,
) -> Result<SingleInstanceGuard, SingleInstanceError> {
    let token =
        mint_surface_token().map_err(|err| SingleInstanceError::Entropy(err.to_string()))?;
    let token_path = write_token_file(profile_data_dir, &token)?;
    let (shutdown_tx, shutdown_rx) = watch::channel(false);
    let (ready_tx, ready_rx) = mpsc::sync_channel::<Result<(), SingleInstanceError>>(1);

    #[cfg(unix)]
    let socket_path = unix_socket_path(profile_data_dir, runtime_dir);
    #[cfg(unix)]
    let worker_socket = socket_path.clone();

    #[cfg(windows)]
    let pipe_name = windows_pipe_name(profile_data_dir);
    #[cfg(windows)]
    let worker_pipe = pipe_name.clone();
    #[cfg(windows)]
    let _ = runtime_dir;

    let worker = std::thread::Builder::new()
        .name("axp-single-instance".to_owned())
        .spawn(move || {
            let runtime = match tokio::runtime::Builder::new_current_thread()
                .enable_io()
                .enable_time()
                .build()
            {
                Ok(rt) => rt,
                Err(err) => {
                    let _ = ready_tx.send(Err(SingleInstanceError::RuntimeInit(err.to_string())));
                    return;
                }
            };
            #[cfg(unix)]
            runtime.block_on(run_unix_listener(
                worker_socket,
                token,
                on_handoff,
                shutdown_rx,
                ready_tx,
            ));
            #[cfg(windows)]
            runtime.block_on(run_windows_listener(
                worker_pipe,
                token,
                on_handoff,
                shutdown_rx,
                ready_tx,
            ));
        })
        .map_err(|err| SingleInstanceError::RuntimeInit(err.to_string()))?;

    match ready_rx.recv() {
        Ok(Ok(())) => Ok(SingleInstanceGuard {
            _lock_file: lock_file,
            token_path,
            #[cfg(unix)]
            socket_path,
            #[cfg(windows)]
            pipe_name,
            shutdown_tx: Some(shutdown_tx),
            worker: Some(worker),
        }),
        Ok(Err(err)) => {
            let _ = worker.join();
            let _ = fs::remove_file(&token_path);
            Err(err)
        }
        Err(_) => {
            let _ = worker.join();
            let _ = fs::remove_file(&token_path);
            Err(SingleInstanceError::RuntimeInit(
                "listener thread exited before binding".to_owned(),
            ))
        }
    }
}

#[cfg(unix)]
async fn run_unix_listener(
    socket_path: PathBuf,
    expected_token: String,
    on_handoff: HandoffCallback,
    mut shutdown_rx: watch::Receiver<bool>,
    ready_tx: mpsc::SyncSender<Result<(), SingleInstanceError>>,
) {
    use std::os::unix::fs::PermissionsExt;

    if let Err(err) = prepare_unix_socket_path(&socket_path) {
        let _ = ready_tx.send(Err(err));
        return;
    }

    let listener = match tokio::net::UnixListener::bind(&socket_path) {
        Ok(l) => l,
        Err(err) => {
            let _ = ready_tx.send(Err(SingleInstanceError::Io(format!(
                "bind handoff socket {}: {err}",
                socket_path.display()
            ))));
            return;
        }
    };

    if let Err(err) = fs::set_permissions(&socket_path, fs::Permissions::from_mode(0o600)) {
        let _ = fs::remove_file(&socket_path);
        let _ = ready_tx.send(Err(SingleInstanceError::Io(format!(
            "chmod handoff socket {}: {err}",
            socket_path.display()
        ))));
        return;
    }

    let _ = ready_tx.send(Ok(()));

    loop {
        tokio::select! {
            _ = shutdown_rx.changed() => {
                if *shutdown_rx.borrow() {
                    break;
                }
            }
            accepted = listener.accept() => {
                if let Ok((stream, _)) = accepted {
                    handle_incoming_stream(stream, &expected_token, &on_handoff).await;
                }
            }
        }
    }
}

#[cfg(unix)]
fn prepare_unix_socket_path(socket_path: &Path) -> Result<(), SingleInstanceError> {
    if check_path_not_symlink(socket_path).map_err(map_proto_err)? {
        fs::remove_file(socket_path).map_err(|err| {
            SingleInstanceError::Io(format!(
                "remove stale handoff socket {}: {err}",
                socket_path.display()
            ))
        })?;
    }
    Ok(())
}

#[cfg(windows)]
async fn run_windows_listener(
    pipe_name: String,
    expected_token: String,
    on_handoff: HandoffCallback,
    mut shutdown_rx: watch::Receiver<bool>,
    ready_tx: mpsc::SyncSender<Result<(), SingleInstanceError>>,
) {
    use tokio::net::windows::named_pipe::ServerOptions;

    let mut server = match ServerOptions::new()
        .first_pipe_instance(true)
        .reject_remote_clients(true)
        .create(&pipe_name)
    {
        Ok(pipe) => pipe,
        Err(err) => {
            let _ = ready_tx.send(Err(SingleInstanceError::Io(format!(
                "create handoff pipe {pipe_name}: {err}"
            ))));
            return;
        }
    };

    let _ = ready_tx.send(Ok(()));

    loop {
        let connected = tokio::select! {
            _ = shutdown_rx.changed() => {
                if *shutdown_rx.borrow() {
                    break;
                }
                continue;
            }
            res = server.connect() => res,
        };
        if connected.is_ok() {
            handle_incoming_stream(server, &expected_token, &on_handoff).await;
        } else {
            drop(server);
        }
        match ServerOptions::new()
            .reject_remote_clients(true)
            .create(&pipe_name)
        {
            Ok(next) => server = next,
            Err(_) => break,
        }
    }
}

fn run_secondary_handoff(
    profile_data_dir: &Path,
    runtime_dir: &Path,
    urls: Vec<String>,
) -> Result<(), SingleInstanceError> {
    let token = read_token_file(profile_data_dir)?;
    let request = HandoffRequest {
        token,
        urls,
        activate_window: true,
    };
    send_handoff_request(profile_data_dir, runtime_dir, &request)
}

/// Send a [`HandoffRequest`] to an active primary listener for `profile_data_dir`.
pub fn send_handoff_request(
    profile_data_dir: &Path,
    runtime_dir: &Path,
    request: &HandoffRequest,
) -> Result<(), SingleInstanceError> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_io()
        .enable_time()
        .build()
        .map_err(|err| SingleInstanceError::RuntimeInit(err.to_string()))?;

    runtime.block_on(send_handoff_request_async(
        profile_data_dir,
        runtime_dir,
        request,
    ))
}

async fn send_handoff_request_async(
    profile_data_dir: &Path,
    runtime_dir: &Path,
    request: &HandoffRequest,
) -> Result<(), SingleInstanceError> {
    let encoded = encode_frame(request)?;

    #[cfg(unix)]
    let response = {
        let socket_path = unix_socket_path(profile_data_dir, runtime_dir);
        let mut stream = tokio::time::timeout(
            HANDOFF_CONNECT_TIMEOUT,
            tokio::net::UnixStream::connect(&socket_path),
        )
        .await
        .map_err(|_| {
            SingleInstanceError::HandoffTimeout("connect to handoff socket timed out".to_owned())
        })?
        .map_err(|err| {
            SingleInstanceError::Io(format!(
                "connect handoff socket {}: {err}",
                socket_path.display()
            ))
        })?;
        write_frame_async(&mut stream, &encoded).await?;
        read_frame_async::<_, HandoffResponse>(&mut stream).await?
    };

    #[cfg(windows)]
    let response = {
        let _ = runtime_dir;
        let pipe_name = windows_pipe_name(profile_data_dir);
        let mut client = tokio::time::timeout(HANDOFF_CONNECT_TIMEOUT, async {
            loop {
                match tokio::net::windows::named_pipe::ClientOptions::new().open(&pipe_name) {
                    Ok(pipe) => return Ok(pipe),
                    Err(err) if err.raw_os_error() == Some(231) => {
                        tokio::time::sleep(Duration::from_millis(10)).await;
                    }
                    Err(err) => {
                        return Err(SingleInstanceError::Io(format!(
                            "open handoff pipe {pipe_name}: {err}"
                        )));
                    }
                }
            }
        })
        .await
        .map_err(|_| {
            SingleInstanceError::HandoffTimeout("connect to handoff pipe timed out".to_owned())
        })??;
        write_frame_async(&mut client, &encoded).await?;
        read_frame_async::<_, HandoffResponse>(&mut client).await?
    };

    match response {
        HandoffResponse::Accepted => Ok(()),
        HandoffResponse::Rejected { reason } => Err(SingleInstanceError::HandoffRejected(reason)),
    }
}

fn map_proto_err(err: axp_browser_proto::ProtoError) -> SingleInstanceError {
    match err {
        axp_browser_proto::ProtoError::SymlinkRejected(path) => {
            SingleInstanceError::SymlinkRejected(path)
        }
        other => SingleInstanceError::Io(other.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicU64, Ordering};

    static TEST_SEQ: AtomicU64 = AtomicU64::new(0);

    fn unique_dirs(label: &str) -> (PathBuf, PathBuf) {
        let pid = std::process::id();
        let seq = TEST_SEQ.fetch_add(1, Ordering::Relaxed);
        let base = std::env::temp_dir().join(format!("axp-si-{label}-{pid}-{seq}"));
        let profile = base.join("profile");
        let runtime = base.join("run");
        fs::create_dir_all(&profile).expect("create profile dir");
        fs::create_dir_all(&runtime).expect("create runtime dir");
        (profile, runtime)
    }

    #[test]
    fn redacts_token_in_handoff_request_debug() {
        let req = HandoffRequest {
            token: "secret-handoff-token".to_owned(),
            urls: vec!["https://example.com".to_owned()],
            activate_window: true,
        };
        let rendered = format!("{req:?}");
        assert!(rendered.contains("<redacted>"));
        assert!(!rendered.contains("secret-handoff-token"));
    }

    #[test]
    fn acquires_primary_and_hands_off_from_secondary() {
        let (profile, runtime) = unique_dirs("handoff");
        let received = Arc::new(Mutex::new(Vec::<(Vec<String>, bool)>::new()));
        let sink = Arc::clone(&received);
        let cb: HandoffCallback = Arc::new(move |urls, activate| {
            if let Ok(mut guard) = sink.lock() {
                guard.push((urls, activate));
            }
        });

        let primary = acquire_or_handoff(&profile, &runtime, Vec::new(), Arc::clone(&cb))
            .expect("acquire primary");
        let guard = match primary {
            InstanceOutcome::Primary(g) => g,
            InstanceOutcome::HandedOff => panic!("expected primary"),
        };

        let secondary = acquire_or_handoff(
            &profile,
            &runtime,
            vec!["https://example.org/docs".to_owned()],
            cb,
        )
        .expect("secondary handoff");
        assert!(matches!(secondary, InstanceOutcome::HandedOff));

        let events = received.lock().expect("lock received");
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].0, vec!["https://example.org/docs".to_owned()]);
        assert!(events[0].1);
        drop(events);
        drop(guard);

        let _ = fs::remove_dir_all(profile.parent().expect("base dir"));
    }

    #[test]
    fn rejects_wrong_handoff_token() {
        let (profile, runtime) = unique_dirs("wrong-token");
        let called = Arc::new(Mutex::new(false));
        let sink = Arc::clone(&called);
        let cb: HandoffCallback = Arc::new(move |_urls, _activate| {
            if let Ok(mut guard) = sink.lock() {
                *guard = true;
            }
        });

        let primary =
            acquire_or_handoff(&profile, &runtime, Vec::new(), cb).expect("acquire primary");
        let guard = match primary {
            InstanceOutcome::Primary(g) => g,
            InstanceOutcome::HandedOff => panic!("expected primary"),
        };

        let bad_req = HandoffRequest {
            token: "0".repeat(64),
            urls: vec!["https://evil.example".to_owned()],
            activate_window: true,
        };
        let err = send_handoff_request(&profile, &runtime, &bad_req)
            .expect_err("wrong token must be rejected");
        assert!(matches!(err, SingleInstanceError::HandoffRejected(_)));
        assert!(!*called.lock().expect("lock called"));

        drop(guard);
        let _ = fs::remove_dir_all(profile.parent().expect("base dir"));
    }

    #[cfg(unix)]
    #[test]
    fn recovers_from_stale_socket_and_token_files() {
        let (profile, runtime) = unique_dirs("stale");
        let stale_sock = unix_socket_path(&profile, &runtime);
        fs::write(&stale_sock, b"stale").expect("write stale socket marker");
        fs::write(profile.join(TOKEN_FILE_NAME), "stale-token").expect("write stale token");

        let cb: HandoffCallback = Arc::new(|_, _| {});
        let outcome =
            acquire_or_handoff(&profile, &runtime, Vec::new(), cb).expect("recover stale socket");
        let guard = match outcome {
            InstanceOutcome::Primary(g) => g,
            InstanceOutcome::HandedOff => panic!("expected primary recovery"),
        };
        assert!(guard.socket_path().exists());
        assert!(guard.token_path().exists());

        drop(guard);
        let _ = fs::remove_dir_all(profile.parent().expect("base dir"));
    }

    #[test]
    fn constant_time_eq_uses_subtle_semantics() {
        assert!(constant_time_eq(b"abc123", b"abc123"));
        assert!(!constant_time_eq(b"abc123", b"abc124"));
        assert!(!constant_time_eq(b"abc123", b"abc12"));
        assert!(constant_time_eq(b"", b""));
    }

    #[test]
    fn windows_pipe_name_isolates_user_identity_and_profile() {
        let profile = Path::new("/tmp/axp-profile-a");
        let alice = format_windows_pipe_name(profile, "WORKGROUP", "alice");
        let bob = format_windows_pipe_name(profile, "WORKGROUP", "bob");
        let domain_b = format_windows_pipe_name(profile, "CORP", "alice");
        assert!(alice.starts_with(r"\\.\pipe\axp-browser-"));
        assert_ne!(alice, bob);
        assert_ne!(alice, domain_b);
    }
}
