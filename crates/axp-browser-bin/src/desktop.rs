//! Live desktop shell launcher pairing an optional host sideband with `axp-browser-shell`.

use std::process::ExitCode;

use axp_browser_shell::{ShellLaunchConfig, run_desktop_shell};

#[cfg(target_os = "linux")]
use std::os::unix::fs::DirBuilderExt as _;
#[cfg(target_os = "linux")]
use std::path::PathBuf;
#[cfg(target_os = "linux")]
use std::sync::Arc;
#[cfg(target_os = "linux")]
use std::sync::atomic::{AtomicBool, Ordering};
#[cfg(target_os = "linux")]
use std::thread::JoinHandle;
#[cfg(target_os = "linux")]
use std::time::{Duration, SystemTime, UNIX_EPOCH};

#[cfg(target_os = "linux")]
use axp_browser_engine_core::CoreRenderer;
#[cfg(target_os = "linux")]
use axp_browser_host::{
    ControlArbiter, EngineAdapter, ShellControlServer, SocketPairAdapter, mint_surface_token,
};
#[cfg(target_os = "linux")]
use axp_browser_ipc::{FramedTransport, WireInputEvent};
#[cfg(target_os = "linux")]
use axp_browser_present::{
    DamageRect, SidebandFrameMeta, SidebandServer, ViewerInputEvent, bind_validated_listener,
    validate_canvas_budget,
};
#[cfg(target_os = "linux")]
use axp_browser_proto::{
    ControlPrivilege, DevToolsPerfMetrics, DevToolsSnapshot, ShellControlAuth, ShellControlCommand,
};

#[cfg(target_os = "linux")]
const DESKTOP_BUILD_ID: &str = concat!("axp-browser-", env!("CARGO_PKG_VERSION"));
#[cfg(target_os = "linux")]
const DESKTOP_TAB_ID: u64 = 1;
#[cfg(target_os = "linux")]
const HOST_POLL_TIMEOUT: Duration = Duration::from_millis(50);

/// Run the `axp-browser desktop` command.
pub fn run_desktop(
    profile: String,
    url: Option<String>,
    width: u32,
    height: u32,
    allow_loopback: bool,
) -> ExitCode {
    #[cfg(target_os = "linux")]
    if let Some(target_url) = url.clone() {
        return run_desktop_with_sideband(profile, target_url, width, height, allow_loopback);
    }

    let _ = allow_loopback;
    let config = ShellLaunchConfig {
        profile,
        initial_url: url,
        width,
        height,
        sideband_socket: None,
        sideband_endpoint: None,
        surface_token: None,
        control_socket: None,
        control_endpoint: None,
        control_token: None,
    };
    match run_desktop_shell(config) {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("desktop shell error: {err}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(target_os = "linux")]
struct HostSessionGuard {
    dir: PathBuf,
    shutdown: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

#[cfg(target_os = "linux")]
impl Drop for HostSessionGuard {
    fn drop(&mut self) {
        self.shutdown.store(true, Ordering::Release);
        if let Some(handle) = self.thread.take() {
            let _ = handle.join();
        }
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

#[cfg(target_os = "linux")]
struct SidebandCredentials {
    dir: PathBuf,
    socket_path: PathBuf,
    control_socket_path: PathBuf,
    surface_token: String,
    control_token: String,
}

#[cfg(target_os = "linux")]
fn prepare_sideband_credentials() -> Result<SidebandCredentials, String> {
    let (dir, socket_path, control_socket_path) = create_private_sideband_dir()?;
    let surface_token = match mint_surface_token() {
        Ok(tok) => tok,
        Err(err) => {
            let _ = std::fs::remove_dir_all(&dir);
            return Err(format!("failed to mint surface token: {err}"));
        }
    };
    let control_token = match mint_surface_token() {
        Ok(tok) => tok,
        Err(err) => {
            let _ = std::fs::remove_dir_all(&dir);
            return Err(format!("failed to mint control token: {err}"));
        }
    };
    Ok(SidebandCredentials {
        dir,
        socket_path,
        control_socket_path,
        surface_token,
        control_token,
    })
}

#[cfg(target_os = "linux")]
fn run_desktop_with_sideband(
    profile: String,
    target_url: String,
    width: u32,
    height: u32,
    allow_loopback: bool,
) -> ExitCode {
    if let Err(err) = validate_canvas_budget(width, height) {
        eprintln!("axp-browser desktop: {err}");
        return ExitCode::from(2);
    }

    let creds = match prepare_sideband_credentials() {
        Ok(creds) => creds,
        Err(err) => {
            eprintln!("axp-browser desktop: {err}");
            return ExitCode::FAILURE;
        }
    };

    let shutdown = Arc::new(AtomicBool::new(false));
    let (ready_tx, ready_rx) = std::sync::mpsc::channel::<Result<(), String>>();
    let host_socket = creds.socket_path.clone();
    let host_control_socket = creds.control_socket_path.clone();
    let host_token = creds.surface_token.clone();
    let host_control_token = creds.control_token.clone();
    let host_url = target_url.clone();
    let host_shutdown = Arc::clone(&shutdown);

    let thread = match std::thread::Builder::new()
        .name("axp-desktop-host".to_owned())
        .spawn(move || {
            run_host_thread(
                host_socket,
                host_control_socket,
                host_token,
                host_control_token,
                host_url,
                width,
                height,
                allow_loopback,
                host_shutdown,
                ready_tx,
            );
        }) {
        Ok(handle) => handle,
        Err(err) => {
            let _ = std::fs::remove_dir_all(&creds.dir);
            eprintln!("axp-browser desktop: failed to spawn host thread: {err}");
            return ExitCode::FAILURE;
        }
    };

    let _guard = HostSessionGuard {
        dir: creds.dir,
        shutdown,
        thread: Some(thread),
    };

    match ready_rx.recv() {
        Ok(Ok(())) => {}
        Ok(Err(err)) => {
            eprintln!("axp-browser desktop: host startup failed: {err}");
            return ExitCode::FAILURE;
        }
        Err(_) => {
            eprintln!("axp-browser desktop: host thread exited before ready");
            return ExitCode::FAILURE;
        }
    }

    let config = ShellLaunchConfig {
        profile,
        initial_url: Some(target_url),
        width,
        height,
        sideband_socket: Some(creds.socket_path),
        sideband_endpoint: None,
        surface_token: Some(creds.surface_token),
        control_socket: Some(creds.control_socket_path),
        control_endpoint: None,
        control_token: Some(creds.control_token),
    };
    match run_desktop_shell(config) {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("desktop shell error: {err}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(target_os = "linux")]
fn create_private_sideband_dir() -> Result<(PathBuf, PathBuf, PathBuf), String> {
    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|err| format!("system clock error: {err}"))?
        .as_nanos();
    let dir = std::env::temp_dir().join(format!("axp-desktop-{}-{nonce}", std::process::id()));
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(&dir)
        .map_err(|err| format!("failed to create sideband dir {}: {err}", dir.display()))?;
    let socket_path = dir.join("sideband.sock");
    let control_socket_path = dir.join("control.sock");
    Ok((dir, socket_path, control_socket_path))
}

#[cfg(target_os = "linux")]
fn current_effective_uid() -> Result<u32, String> {
    let status = std::fs::read_to_string("/proc/self/status")
        .map_err(|err| format!("read /proc/self/status failed: {err}"))?;
    status
        .lines()
        .find_map(|line| line.strip_prefix("Uid:"))
        .and_then(|rest| rest.split_whitespace().nth(1))
        .ok_or_else(|| "missing effective uid in /proc/self/status".to_owned())?
        .parse::<u32>()
        .map_err(|err| format!("invalid effective uid: {err}"))
}

#[cfg(target_os = "linux")]
#[allow(clippy::too_many_arguments)]
fn run_host_thread(
    socket_path: PathBuf,
    control_socket_path: PathBuf,
    surface_token: String,
    control_token: String,
    target_url: String,
    width: u32,
    height: u32,
    allow_loopback: bool,
    shutdown: Arc<AtomicBool>,
    ready_tx: std::sync::mpsc::Sender<Result<(), String>>,
) {
    let runtime = match tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
    {
        Ok(rt) => rt,
        Err(err) => {
            let _ = ready_tx.send(Err(format!("host runtime init failed: {err}")));
            return;
        }
    };

    if let Err(err) = runtime.block_on(host_session_loop(
        socket_path,
        control_socket_path,
        surface_token,
        control_token,
        target_url,
        width,
        height,
        allow_loopback,
        shutdown,
        ready_tx,
    )) {
        eprintln!("axp-browser desktop host error: {err}");
    }
}

#[cfg(target_os = "linux")]
fn bind_host_endpoints(
    socket_path: &std::path::Path,
    control_socket_path: &std::path::Path,
    control_token: String,
) -> Result<(u32, tokio::net::UnixListener, ShellControlServer), String> {
    let expected_uid = current_effective_uid()?;
    let listener = bind_validated_listener(socket_path).map_err(|err| err.to_string())?;
    let control_auth =
        ShellControlAuth::new(control_token.into_bytes()).map_err(|err| err.to_string())?;
    let control_server = ShellControlServer::bind(control_socket_path, control_auth, expected_uid)
        .map_err(|err| err.to_string())?;
    Ok((expected_uid, listener, control_server))
}

#[cfg(target_os = "linux")]
fn spawn_control_accept_task(
    control_server: ShellControlServer,
    ctrl_tx: tokio::sync::mpsc::Sender<ShellControlCommand>,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        loop {
            if ctrl_tx.is_closed() {
                break;
            }
            let res = control_server
                .accept_one(|privilege, command| {
                    if privilege != ControlPrivilege::PrivilegedShell {
                        return Err("privileged shell token required".to_owned());
                    }
                    match &command {
                        ShellControlCommand::TakeOver { .. }
                        | ShellControlCommand::ResumeAgent { .. }
                        | ShellControlCommand::Navigate { .. }
                        | ShellControlCommand::Back { .. }
                        | ShellControlCommand::Forward { .. }
                        | ShellControlCommand::Reload { .. } => ctrl_tx
                            .try_send(command)
                            .map_err(|err| format!("control channel unavailable: {err}")),
                        other => Err(format!(
                            "unsupported desktop control command: {}",
                            other.kind_name()
                        )),
                    }
                })
                .await;
            if let Err(err) = res {
                eprintln!("axp-browser desktop control error: {err}");
            }
        }
    })
}

#[cfg(target_os = "linux")]
struct DesktopNavState {
    active_frame_id: u64,
    history: Vec<String>,
    history_index: usize,
}

#[cfg(target_os = "linux")]
impl DesktopNavState {
    fn new(frame_id: u64, initial_url: String) -> Self {
        Self {
            active_frame_id: frame_id,
            history: vec![initial_url],
            history_index: 0,
        }
    }

    fn record_push(&mut self, url: String) {
        let keep = self.history_index.saturating_add(1);
        self.history.truncate(keep);
        self.history.push(url);
        self.history_index = self.history.len().saturating_sub(1);
    }

    fn back_target(&self) -> Option<(usize, String)> {
        let idx = self.history_index.checked_sub(1)?;
        self.history.get(idx).cloned().map(|url| (idx, url))
    }

    fn forward_target(&self) -> Option<(usize, String)> {
        let idx = self.history_index.checked_add(1)?;
        self.history.get(idx).cloned().map(|url| (idx, url))
    }

    fn current_url(&self) -> Option<String> {
        self.history.get(self.history_index).cloned()
    }
}

#[cfg(target_os = "linux")]
fn viewer_to_wire_input(event: ViewerInputEvent) -> Option<WireInputEvent> {
    match event {
        ViewerInputEvent::AckFrame { .. } => None,
        ViewerInputEvent::PointerMove { x, y } => Some(WireInputEvent::PointerMove { x, y }),
        ViewerInputEvent::PointerDown { x, y, button } => {
            Some(WireInputEvent::PointerDown { x, y, button })
        }
        ViewerInputEvent::PointerUp { x, y, button } => {
            Some(WireInputEvent::PointerUp { x, y, button })
        }
        ViewerInputEvent::Wheel { dx, dy } => Some(WireInputEvent::Wheel { dx, dy }),
        ViewerInputEvent::KeyDown { key } => Some(WireInputEvent::KeyDown { key }),
        ViewerInputEvent::TextInput { text } => Some(WireInputEvent::TextInput { text }),
    }
}

#[cfg(target_os = "linux")]
async fn navigate_and_push_frame(
    server: &SidebandServer,
    adapter: &SocketPairAdapter,
    nav_state: &mut DesktopNavState,
    url: &str,
    size: (u32, u32),
    frame_seq: &mut u64,
    record_history: Option<usize>,
) -> Result<bool, String> {
    let nav = match adapter
        .navigate(DESKTOP_TAB_ID, nav_state.active_frame_id, url)
        .await
    {
        Ok(nav) => nav,
        Err(err) => {
            eprintln!("axp-browser desktop: navigate({url}) failed: {err}");
            return Ok(false);
        }
    };
    nav_state.active_frame_id = nav.frame_id;
    match record_history {
        Some(idx) => nav_state.history_index = idx,
        None => nav_state.record_push(nav.url),
    }
    *frame_seq = frame_seq.saturating_add(1);
    let fid = nav_state.active_frame_id;
    let url = nav_state.current_url().unwrap_or_default();
    send_captured_frame(server, adapter, fid, &url, size.0, size.1, *frame_seq).await?;
    Ok(true)
}

#[cfg(target_os = "linux")]
async fn handle_viewer_input(
    server: &SidebandServer,
    adapter: &SocketPairAdapter,
    nav_state: &mut DesktopNavState,
    event: ViewerInputEvent,
    size: (u32, u32),
    frame_seq: &mut u64,
) -> Result<(), String> {
    if matches!(
        event,
        ViewerInputEvent::AckFrame { .. } | ViewerInputEvent::PointerMove { .. }
    ) {
        return Ok(());
    }
    let Some(wire_event) = viewer_to_wire_input(event) else {
        return Ok(());
    };
    let outcome = match adapter
        .send_input(nav_state.active_frame_id, wire_event)
        .await
    {
        Ok(outcome) => outcome,
        Err(err) => {
            eprintln!("axp-browser desktop: send_input failed: {err}");
            return Ok(());
        }
    };
    if let Some(target_url) = outcome.navigate_url {
        let _ = navigate_and_push_frame(
            server,
            adapter,
            nav_state,
            &target_url,
            size,
            frame_seq,
            None,
        )
        .await?;
        return Ok(());
    }
    if outcome.applied {
        *frame_seq = frame_seq.saturating_add(1);
        let fid = nav_state.active_frame_id;
        let url = nav_state.current_url().unwrap_or_default();
        send_captured_frame(server, adapter, fid, &url, size.0, size.1, *frame_seq).await?;
    }
    Ok(())
}

#[cfg(target_os = "linux")]
async fn handle_desktop_control(
    command: ShellControlCommand,
    arbiter: &mut ControlArbiter,
    server: &SidebandServer,
    adapter: &SocketPairAdapter,
    nav_state: &mut DesktopNavState,
    size: (u32, u32),
    frame_seq: &mut u64,
) -> Result<(), String> {
    let target = match command {
        ShellControlCommand::Navigate { url, .. } => Some((url, None)),
        ShellControlCommand::Back { .. } => nav_state.back_target().map(|(i, u)| (u, Some(i))),
        ShellControlCommand::Forward { .. } => {
            nav_state.forward_target().map(|(i, u)| (u, Some(i)))
        }
        ShellControlCommand::Reload { .. } => nav_state
            .current_url()
            .map(|u| (u, Some(nav_state.history_index))),
        other => {
            if let Some(next_gen) = apply_control_command(arbiter, other)
                && let Err(err) = adapter.push_control_generation(next_gen).await
            {
                eprintln!("axp-browser desktop: push_control_generation({next_gen}) failed: {err}");
            }
            None
        }
    };
    if let Some((url, hist_idx)) = target {
        let _ =
            navigate_and_push_frame(server, adapter, nav_state, &url, size, frame_seq, hist_idx)
                .await?;
    }
    Ok(())
}

#[cfg(target_os = "linux")]
fn apply_control_command(
    arbiter: &mut ControlArbiter,
    command: ShellControlCommand,
) -> Option<u64> {
    match command {
        ShellControlCommand::TakeOver { .. } => {
            let next_gen = arbiter.request_human_control();
            arbiter.finish_takeover();
            Some(next_gen)
        }
        ShellControlCommand::ResumeAgent { .. } => Some(arbiter.release_human_control(true)),
        _ => None,
    }
}

#[cfg(target_os = "linux")]
#[allow(clippy::too_many_arguments)]
async fn host_session_loop(
    socket_path: PathBuf,
    control_socket_path: PathBuf,
    surface_token: String,
    control_token: String,
    target_url: String,
    width: u32,
    height: u32,
    allow_loopback: bool,
    shutdown: Arc<AtomicBool>,
    ready_tx: std::sync::mpsc::Sender<Result<(), String>>,
) -> Result<(), String> {
    let (expected_uid, listener, control_server) =
        match bind_host_endpoints(&socket_path, &control_socket_path, control_token) {
            Ok(endpoints) => endpoints,
            Err(err) => {
                let _ = ready_tx.send(Err(err.clone()));
                return Err(err);
            }
        };

    let (host_tx, renderer_tx) = match FramedTransport::pair() {
        Ok(pair) => pair,
        Err(err) => {
            let msg = err.to_string();
            let _ = ready_tx.send(Err(msg.clone()));
            return Err(msg);
        }
    };
    let mut renderer = CoreRenderer::new();
    let mut renderer_task = tokio::spawn(async move {
        let _ = renderer.serve_loop(renderer_tx, DESKTOP_BUILD_ID).await;
    });

    let adapter_res = if allow_loopback {
        SocketPairAdapter::connect_loopback(host_tx, DESKTOP_BUILD_ID).await
    } else {
        SocketPairAdapter::connect(host_tx, DESKTOP_BUILD_ID).await
    };
    let adapter = match adapter_res {
        Ok(a) => a,
        Err(err) => {
            let msg = err.to_string();
            shutdown_renderer(&mut renderer_task).await;
            let _ = ready_tx.send(Err(msg.clone()));
            return Err(msg);
        }
    };

    let nav = match adapter.open_url(DESKTOP_TAB_ID, &target_url).await {
        Ok(nav) => nav,
        Err(err) => {
            let msg = err.to_string();
            shutdown_renderer(&mut renderer_task).await;
            let _ = ready_tx.send(Err(msg.clone()));
            return Err(msg);
        }
    };

    let (ctrl_tx, ctrl_rx) = tokio::sync::mpsc::channel(32);
    let ctrl_task = spawn_control_accept_task(control_server, ctrl_tx);

    let _ = ready_tx.send(Ok(()));

    let res = stream_frames_to_viewer(
        listener,
        ctrl_rx,
        &surface_token,
        expected_uid,
        &adapter,
        nav.frame_id,
        nav.url,
        width,
        height,
        &shutdown,
    )
    .await;

    ctrl_task.abort();
    let _ = ctrl_task.await;
    let _ = adapter.close(DESKTOP_TAB_ID).await;
    drop(adapter);
    shutdown_renderer(&mut renderer_task).await;
    res
}

#[cfg(target_os = "linux")]
#[allow(clippy::too_many_arguments)]
async fn stream_frames_to_viewer(
    listener: tokio::net::UnixListener,
    mut ctrl_rx: tokio::sync::mpsc::Receiver<ShellControlCommand>,
    surface_token: &str,
    expected_uid: u32,
    adapter: &SocketPairAdapter,
    frame_id: u64,
    initial_url: String,
    width: u32,
    height: u32,
    shutdown: &AtomicBool,
) -> Result<(), String> {
    let stream = loop {
        if shutdown.load(Ordering::Acquire) {
            return Ok(());
        }
        match tokio::time::timeout(HOST_POLL_TIMEOUT, listener.accept()).await {
            Ok(Ok((s, _))) => break s,
            Ok(Err(err)) => return Err(format!("sideband accept failed: {err}")),
            Err(_) => continue,
        }
    };

    let mut server = SidebandServer::authenticate_viewer(stream, surface_token, expected_uid)
        .await
        .map_err(|err| format!("sideband viewer auth failed: {err}"))?;

    let mut arbiter = ControlArbiter::default();
    let mut nav_state = DesktopNavState::new(frame_id, initial_url);
    let mut frame_seq = 1u64;
    let url = nav_state.current_url().unwrap_or_default();
    send_captured_frame(
        &server,
        adapter,
        nav_state.active_frame_id,
        &url,
        width,
        height,
        frame_seq,
    )
    .await?;

    while !shutdown.load(Ordering::Acquire) {
        tokio::select! {
            input_res = tokio::time::timeout(HOST_POLL_TIMEOUT, server.recv_input()) => {
                match input_res {
                    Ok(Ok(event)) => {
                        handle_viewer_input(&server, adapter, &mut nav_state, event, (width, height), &mut frame_seq).await?;
                    }
                    Ok(Err(_)) => return Ok(()),
                    Err(_) => {}
                }
            }
            ctrl_cmd = ctrl_rx.recv() => {
                let Some(command) = ctrl_cmd else {
                    return Ok(());
                };
                handle_desktop_control(command, &mut arbiter, &server, adapter, &mut nav_state, (width, height), &mut frame_seq).await?;
            }
        }
    }
    Ok(())
}

#[cfg(target_os = "linux")]
async fn send_captured_frame(
    server: &SidebandServer,
    adapter: &SocketPairAdapter,
    frame_id: u64,
    url: &str,
    width: u32,
    height: u32,
    frame_seq: u64,
) -> Result<(), String> {
    let start = std::time::Instant::now();
    let capture = adapter
        .capture(frame_id, width, height)
        .await
        .map_err(|err| format!("frame capture failed: {err}"))?;
    let paint_us = u32::try_from(start.elapsed().as_micros()).unwrap_or(u32::MAX);
    let mut devtools = DevToolsSnapshot {
        url: url.to_owned(),
        title: url.to_owned(),
        perf: DevToolsPerfMetrics {
            dom_nodes: 0,
            layout_us: 0,
            paint_us,
            script_us: 0,
            frame_bytes: capture.rgba.len() as u64,
        },
        ..DevToolsSnapshot::default()
    };
    devtools.push_axp_summary(format!(
        "frame={frame_id} seq={frame_seq} {}x{}",
        capture.width, capture.height
    ));
    let meta = SidebandFrameMeta {
        frame_id: frame_seq,
        viewport_revision: frame_seq,
        width: capture.width,
        height: capture.height,
        damage: DamageRect {
            x: 0,
            y: 0,
            width: capture.width,
            height: capture.height,
        },
        byte_len: capture.rgba.len() as u64,
        devtools: Some(devtools.capped()),
    };
    server
        .send_frame(&meta, &capture.rgba)
        .await
        .map_err(|err| format!("sideband send_frame failed: {err}"))
}

#[cfg(target_os = "linux")]
async fn shutdown_renderer(task: &mut tokio::task::JoinHandle<()>) {
    if tokio::time::timeout(Duration::from_secs(2), &mut *task)
        .await
        .is_err()
    {
        task.abort();
        let _ = task.await;
    }
}

#[cfg(test)]
#[cfg(target_os = "linux")]
mod tests {
    use super::*;
    use axp_browser_host::send_shell_control_request;
    use axp_browser_present::SidebandClient;
    use axp_browser_proto::ShellControlRequest;
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

    async fn spawn_fixture_server() -> (std::net::SocketAddr, tokio::task::JoinHandle<()>) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind loopback");
        let addr = listener.local_addr().expect("local addr");
        let task = tokio::spawn(async move {
            loop {
                let Ok((mut stream, _)) = listener.accept().await else {
                    break;
                };
                let mut buf = [0u8; 1024];
                let n = stream.read(&mut buf).await.unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]);
                let html = if req.contains("GET /next ") {
                    "<!doctype html><html><body style='background:#00ff00'><input type='text' style='width:200px;height:40px'><div style='height:1200px'>next</div></body></html>"
                } else {
                    "<!doctype html><html><body style='background:#ff0000'><a href='/next' style='display:block;width:200px;height:60px'>go</a></body></html>"
                };
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{html}",
                    html.len()
                );
                let _ = stream.write_all(resp.as_bytes()).await;
            }
        });
        (addr, task)
    }

    async fn exercise_history_commands(
        client: &mut SidebandClient,
        ctrl_path: &std::path::Path,
        ctrl_token: &str,
        start_url: String,
        mut last_frame_id: u64,
    ) {
        for cmd in [
            ShellControlCommand::Back {
                tab_id: DESKTOP_TAB_ID,
            },
            ShellControlCommand::Forward {
                tab_id: DESKTOP_TAB_ID,
            },
            ShellControlCommand::Reload {
                tab_id: DESKTOP_TAB_ID,
            },
            ShellControlCommand::Navigate {
                tab_id: DESKTOP_TAB_ID,
                url: start_url,
            },
        ] {
            let req = ShellControlRequest {
                token: Some(ctrl_token.to_owned()),
                command: cmd,
            };
            let resp = send_shell_control_request(ctrl_path, &req)
                .await
                .expect("control ok");
            assert!(resp.ok);
            let (meta, _) = client.recv_frame().await.expect("frame after control");
            assert!(meta.frame_id > last_frame_id);
            last_frame_id = meta.frame_id;
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn desktop_sideband_and_control_forward_input_and_history() {
        let (addr, http_task) = spawn_fixture_server().await;

        let creds = prepare_sideband_credentials().expect("creds");
        let shutdown = Arc::new(AtomicBool::new(false));
        let (ready_tx, ready_rx) = std::sync::mpsc::channel();
        let host_shutdown = Arc::clone(&shutdown);
        let socket_path = creds.socket_path.clone();
        let ctrl_path = creds.control_socket_path.clone();
        let surf_tok = creds.surface_token.clone();
        let ctrl_tok = creds.control_token.clone();
        let start_url = format!("http://{addr}/start");

        let host_thread = std::thread::spawn(move || {
            run_host_thread(
                socket_path,
                ctrl_path,
                surf_tok,
                ctrl_tok,
                start_url,
                320,
                200,
                true,
                host_shutdown,
                ready_tx,
            );
        });
        ready_rx.recv().expect("ready recv").expect("host ready");

        let stream = tokio::net::UnixStream::connect(&creds.socket_path)
            .await
            .expect("connect sideband socket");
        let mut client = SidebandClient::connect_authenticated(stream, &creds.surface_token)
            .await
            .expect("connect sideband");
        let (meta1, _rgba1) = client.recv_frame().await.expect("initial frame");
        assert_eq!(meta1.frame_id, 1);

        client
            .send_input(&ViewerInputEvent::PointerDown {
                x: 20,
                y: 20,
                button: 0,
            })
            .await
            .expect("pointer down");
        let (meta2, _) = client.recv_frame().await.expect("frame after down");
        assert!(meta2.frame_id > meta1.frame_id);

        client
            .send_input(&ViewerInputEvent::PointerUp {
                x: 20,
                y: 20,
                button: 0,
            })
            .await
            .expect("pointer up");
        let (meta3, _) = client.recv_frame().await.expect("frame after link click");
        assert!(meta3.frame_id > meta2.frame_id);

        client
            .send_input(&ViewerInputEvent::Wheel { dx: 0.0, dy: 80.0 })
            .await
            .expect("wheel");
        let (meta4, _) = client.recv_frame().await.expect("frame after wheel");
        assert!(meta4.frame_id > meta3.frame_id);

        exercise_history_commands(
            &mut client,
            &creds.control_socket_path,
            &creds.control_token,
            format!("http://{addr}/start"),
            meta4.frame_id,
        )
        .await;

        shutdown.store(true, Ordering::Release);
        drop(client);
        let _ = host_thread.join();
        http_task.abort();
        let _ = std::fs::remove_dir_all(&creds.dir);
    }
}
