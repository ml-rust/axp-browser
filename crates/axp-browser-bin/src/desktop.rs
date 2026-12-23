//! Live desktop shell launcher pairing an optional host sideband with `axp-browser-shell`.

use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::Duration;

use axp_browser_engine_core::CoreRenderer;
use axp_browser_host::{
    ActorContext, BrowserServerOptions, BrowserServerState, ExecOptions, SocketPairAdapter,
};
use axp_browser_ipc::FramedTransport;
use axp_browser_present::validate_canvas_budget;
use axp_browser_proto::{ControlPrivilege, ShellControlCommand, WELCOME_URL};
use axp_browser_shell::{ShellLaunchConfig, run_desktop_shell};

use crate::desktop_control::{
    DesktopControlCtx, handle_desktop_control, handle_viewer_input, send_captured_frame,
};
use crate::desktop_downloads::{self, DesktopDownloads};
use crate::desktop_permissions::{self, DesktopPermissions};
use crate::desktop_transport::{
    BoundControlServer, BoundSidebandListener, DesktopLaunchEndpoints, DesktopSidebandSession,
    DesktopTransportConfig, bind_desktop_endpoints,
};

const DESKTOP_BUILD_ID: &str = concat!("axp-browser-", env!("CARGO_PKG_VERSION"));
pub(crate) const DESKTOP_WINDOW_ID: u64 = 1;

/// Run the `axp-browser desktop` command.
pub fn run_desktop(
    profile: String,
    url: Option<String>,
    width: u32,
    height: u32,
    allow_loopback: bool,
) -> ExitCode {
    crate::panic_hook::install_host_panic_hook(crate::panic_hook::default_crashes_dir(None));
    let target_url = url.unwrap_or_else(|| WELCOME_URL.to_owned());
    run_desktop_with_transport(
        profile,
        target_url,
        width,
        height,
        allow_loopback,
        DesktopTransportConfig::platform_default(),
    )
}

struct HostSessionGuard {
    dir: Option<PathBuf>,
    shutdown_tx: tokio::sync::watch::Sender<bool>,
    thread: Option<JoinHandle<()>>,
}

impl Drop for HostSessionGuard {
    fn drop(&mut self) {
        let _ = self.shutdown_tx.send(true);
        if let Some(handle) = self.thread.take() {
            let _ = handle.join();
        }
        if let Some(dir) = self.dir.take() {
            let _ = std::fs::remove_dir_all(dir);
        }
    }
}

fn run_desktop_with_transport(
    profile: String,
    target_url: String,
    width: u32,
    height: u32,
    allow_loopback: bool,
    transport: DesktopTransportConfig,
) -> ExitCode {
    if let Err(err) = validate_canvas_budget(width, height) {
        eprintln!("axp-browser desktop: {err}");
        return ExitCode::from(2);
    }

    let (shutdown_tx, shutdown_rx) = tokio::sync::watch::channel(false);
    let (ready_tx, ready_rx) = std::sync::mpsc::channel::<Result<DesktopLaunchEndpoints, String>>();
    let (host_url, host_profile) = (target_url.clone(), profile.clone());

    let thread = match std::thread::Builder::new()
        .name("axp-desktop-host".to_owned())
        .spawn(move || {
            run_host_thread(
                transport,
                host_profile,
                host_url,
                width,
                height,
                allow_loopback,
                shutdown_rx,
                ready_tx,
            );
        }) {
        Ok(handle) => handle,
        Err(err) => {
            eprintln!("axp-browser desktop: failed to spawn host thread: {err}");
            return ExitCode::FAILURE;
        }
    };

    let endpoints = match ready_rx.recv() {
        Ok(Ok(ep)) => ep,
        Ok(Err(err)) => {
            let _ = thread.join();
            eprintln!("axp-browser desktop: host startup failed: {err}");
            return ExitCode::FAILURE;
        }
        Err(_) => {
            let _ = thread.join();
            eprintln!("axp-browser desktop: host thread exited before ready");
            return ExitCode::FAILURE;
        }
    };

    let _guard = HostSessionGuard {
        dir: endpoints.temp_dir.clone(),
        shutdown_tx,
        thread: Some(thread),
    };

    let config = ShellLaunchConfig {
        profile,
        initial_url: Some(target_url),
        width,
        height,
        sideband_socket: endpoints.sideband_socket,
        sideband_endpoint: endpoints.sideband_endpoint,
        surface_token: Some(endpoints.surface_token),
        control_socket: endpoints.control_socket,
        control_endpoint: endpoints.control_endpoint,
        control_token: Some(endpoints.control_token),
    };
    match run_desktop_shell(config) {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("desktop shell error: {err}");
            ExitCode::FAILURE
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn run_host_thread(
    transport: DesktopTransportConfig,
    profile_id: String,
    target_url: String,
    width: u32,
    height: u32,
    allow_loopback: bool,
    shutdown: tokio::sync::watch::Receiver<bool>,
    ready_tx: std::sync::mpsc::Sender<Result<DesktopLaunchEndpoints, String>>,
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
        transport,
        profile_id,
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

fn spawn_control_accept_task(
    control_server: BoundControlServer,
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
                        | ShellControlCommand::Reload { .. }
                        | ShellControlCommand::CreateTab { .. }
                        | ShellControlCommand::CloseTab { .. }
                        | ShellControlCommand::ActivateTab { .. }
                        | ShellControlCommand::ApprovePermission { .. }
                        | ShellControlCommand::SetSitePermission { .. }
                        | ShellControlCommand::RevokePermission { .. }
                        | ShellControlCommand::ClearPermissions
                        | ShellControlCommand::PauseDownload { .. }
                        | ShellControlCommand::ResumeDownload { .. }
                        | ShellControlCommand::CancelDownload { .. }
                        | ShellControlCommand::RetryDownload { .. }
                        | ShellControlCommand::ClearDownloads
                        | ShellControlCommand::OpenDownloadFolder { .. }
                        | ShellControlCommand::DeleteCrashReport { .. }
                        | ShellControlCommand::ClearCrashReports
                        | ShellControlCommand::ApplyUpdateOnRestart => ctrl_tx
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
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        }
    })
}

pub(crate) async fn active_tab_frame(
    state: &BrowserServerState<SocketPairAdapter>,
) -> Option<(u64, u64, String)> {
    let tab_id = state.active_tab_id(DESKTOP_WINDOW_ID)?;
    let tab = state.get_tab(tab_id).await.ok()?;
    Some((tab.tab_id, tab.root_frame_id, tab.url))
}

struct DesktopSessionInit {
    state: Arc<BrowserServerState<SocketPairAdapter>>,
    renderer_task: tokio::task::JoinHandle<()>,
    profile_dir: Option<PathBuf>,
    downloads: desktop_downloads::DesktopDownloads,
    permissions: desktop_permissions::DesktopPermissions,
}

async fn init_desktop_session(
    profile_id: &str,
    target_url: &str,
    width: u32,
    height: u32,
    allow_loopback: bool,
) -> Result<DesktopSessionInit, String> {
    let (host_tx, renderer_tx) = FramedTransport::pair().map_err(|err| err.to_string())?;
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
        Ok(a) => Arc::new(a),
        Err(err) => {
            shutdown_renderer(&mut renderer_task).await;
            return Err(err.to_string());
        }
    };
    let options = BrowserServerOptions {
        default_profile_id: profile_id.to_owned(),
        ..BrowserServerOptions::default()
    };
    let state = match BrowserServerState::with_options(adapter, options) {
        Ok(s) => Arc::new(s),
        Err(err) => {
            shutdown_renderer(&mut renderer_task).await;
            return Err(err.to_string());
        }
    };
    state.set_measured_viewport(width, height, true);
    if let Err(err) = state
        .commands()
        .create_tab(
            &ActorContext::Human,
            DESKTOP_WINDOW_ID,
            Some(profile_id),
            target_url,
            &ExecOptions::default(),
        )
        .await
    {
        shutdown_renderer(&mut renderer_task).await;
        return Err(err.to_string());
    }
    let (profile_dir, settings) = desktop_downloads::load_desktop_profile_and_settings(profile_id);
    let downloads = match desktop_downloads::create_desktop_downloads(
        profile_dir.as_deref(),
        &settings,
        allow_loopback,
    ) {
        Ok(dl) => dl,
        Err(err) => {
            shutdown_renderer(&mut renderer_task).await;
            return Err(err);
        }
    };
    crate::panic_hook::forward_persisted_crashes(&downloads.event_tx).await;
    let _ = desktop_downloads::spawn_desktop_update_checker(
        &settings,
        profile_dir.as_deref(),
        downloads.event_tx.clone(),
    );
    let permissions = match desktop_permissions::create_desktop_permissions(profile_dir.as_deref())
    {
        Ok(p) => p,
        Err(err) => {
            shutdown_renderer(&mut renderer_task).await;
            return Err(err);
        }
    };
    Ok(DesktopSessionInit {
        state,
        renderer_task,
        profile_dir,
        downloads,
        permissions,
    })
}

#[allow(clippy::too_many_arguments)]
async fn host_session_loop(
    transport: DesktopTransportConfig,
    profile_id: String,
    target_url: String,
    width: u32,
    height: u32,
    allow_loopback: bool,
    shutdown: tokio::sync::watch::Receiver<bool>,
    ready_tx: std::sync::mpsc::Sender<Result<DesktopLaunchEndpoints, String>>,
) -> Result<(), String> {
    let (listener, control_server, endpoints) = match bind_desktop_endpoints(transport).await {
        Ok(bound) => bound,
        Err(err) => {
            let _ = ready_tx.send(Err(err.clone()));
            return Err(err);
        }
    };
    let surface_token = endpoints.surface_token.clone();
    let init =
        match init_desktop_session(&profile_id, &target_url, width, height, allow_loopback).await {
            Ok(init) => init,
            Err(err) => {
                let _ = ready_tx.send(Err(err.clone()));
                return Err(err);
            }
        };

    let (ctrl_tx, ctrl_rx) = tokio::sync::mpsc::channel(32);
    let ctrl_task = spawn_control_accept_task(control_server, ctrl_tx);

    let _ = ready_tx.send(Ok(endpoints));

    let mut renderer_slot = Some(init.renderer_task);
    let res = stream_frames_to_viewer(
        listener,
        ctrl_rx,
        init.downloads,
        init.permissions,
        init.profile_dir.as_deref(),
        &profile_id,
        &surface_token,
        &init.state,
        &mut renderer_slot,
        width,
        height,
        shutdown,
    )
    .await;

    ctrl_task.abort();
    let _ = ctrl_task.await;
    let open_tabs = init.state.commands().list_tabs(None).await;
    for tab in open_tabs {
        let _ = init
            .state
            .commands()
            .close_tab(&ActorContext::Human, tab.tab_id, &ExecOptions::default())
            .await;
    }
    drop(init.state);
    if let Some(mut task) = renderer_slot.take() {
        shutdown_renderer(&mut task).await;
    }
    res
}

async fn wait_for_shutdown(shutdown: &mut tokio::sync::watch::Receiver<bool>) {
    if *shutdown.borrow() {
        return;
    }
    let _ = shutdown.changed().await;
}

async fn accept_viewer(
    listener: BoundSidebandListener,
    surface_token: &str,
    shutdown: &mut tokio::sync::watch::Receiver<bool>,
) -> Result<Option<DesktopSidebandSession>, String> {
    if *shutdown.borrow() {
        return Ok(None);
    }
    match listener {
        #[cfg(target_os = "linux")]
        BoundSidebandListener::Unix {
            listener,
            expected_uid,
        } => {
            let stream = tokio::select! {
                biased;
                () = wait_for_shutdown(shutdown) => return Ok(None),
                res = listener.accept() => match res {
                    Ok((s, _)) => s,
                    Err(err) => return Err(format!("sideband accept failed: {err}")),
                },
            };
            let server = axp_browser_present::SidebandServer::authenticate_viewer(
                stream,
                surface_token,
                expected_uid,
            )
            .await
            .map_err(|err| format!("sideband viewer auth failed: {err}"))?;
            Ok(Some(DesktopSidebandSession::Unix(server)))
        }
        BoundSidebandListener::Tcp(server) => {
            let session = tokio::select! {
                biased;
                () = wait_for_shutdown(shutdown) => return Ok(None),
                res = server.accept_authenticated(surface_token) => match res {
                    Ok(s) => s,
                    Err(err) => return Err(format!("tcp sideband auth failed: {err}")),
                },
            };
            Ok(Some(DesktopSidebandSession::Tcp(session)))
        }
    }
}

#[allow(clippy::too_many_arguments)]
async fn stream_frames_to_viewer(
    listener: BoundSidebandListener,
    mut ctrl_rx: tokio::sync::mpsc::Receiver<ShellControlCommand>,
    mut downloads: DesktopDownloads,
    permissions: DesktopPermissions,
    profile_dir: Option<&std::path::Path>,
    profile_id: &str,
    surface_token: &str,
    state: &Arc<BrowserServerState<SocketPairAdapter>>,
    renderer_task: &mut Option<tokio::task::JoinHandle<()>>,
    width: u32,
    height: u32,
    mut shutdown: tokio::sync::watch::Receiver<bool>,
) -> Result<(), String> {
    let Some(mut server) = accept_viewer(listener, surface_token, &mut shutdown).await? else {
        return Ok(());
    };

    state.set_measured_viewport(width, height, true);
    let mut frame_seq = 1u64;
    let (mut dl_open, mut apply_update_on_restart, mut crash_count, mut last_crash_at) =
        (true, false, 0u64, None);
    if let Some((_, fid, url)) = active_tab_frame(state).await {
        send_captured_frame(
            &mut server,
            state.adapter(),
            fid,
            &url,
            width,
            height,
            frame_seq,
        )
        .await?;
    }

    while !*shutdown.borrow() {
        tokio::select! {
            biased;
            () = wait_for_shutdown(&mut shutdown) => break,
            join_res = async { match renderer_task.as_mut() { Some(t) => t.await, None => std::future::pending().await } } => {
                *renderer_task = None;
                let (crash_tab_id, crash_url) = match active_tab_frame(state).await {
                    Some((tid, _, url)) => (tid, Some(url)),
                    None => (0, None),
                };
                let ev = crate::panic_hook::record_renderer_crash(
                    crash_tab_id, join_res, crash_url, &mut crash_count, &mut last_crash_at,
                );
                let _ = server.send_event(&ev).await;
                return Err("renderer task terminated unexpectedly".to_owned());
            }
            input_res = server.recv_input() => match input_res {
                Ok(event) => handle_viewer_input(&mut server, state, event, (width, height), &mut frame_seq).await?,
                Err(_) => break,
            },
            dl_ev = downloads.event_rx.recv(), if dl_open => match dl_ev {
                Some(ev) => server.send_event(&ev).await.map_err(|err| format!("send event failed: {err}"))?,
                None => dl_open = false,
            },
            ctrl_cmd = ctrl_rx.recv() => {
                let Some(command) = ctrl_cmd else { break; };
                handle_desktop_control(
                    command,
                    DesktopControlCtx {
                        profile_id,
                        server: &mut server,
                        state,
                        downloads: &downloads,
                        permissions: &permissions,
                        apply_update_on_restart: &mut apply_update_on_restart,
                        size: (width, height),
                        frame_seq: &mut frame_seq,
                    },
                )
                .await?;
            }
        }
    }
    if apply_update_on_restart {
        desktop_downloads::apply_pending_update_if_staged(profile_dir).await;
    }
    Ok(())
}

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
mod tests {
    use super::*;
    use axp_browser_present::{TcpSidebandClient, ViewerInputEvent};
    use axp_browser_proto::ShellControlRequest;
    use axp_browser_shell::send_control_request_endpoint;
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
                    "<!doctype html><html><head><title>Next Page</title></head><body style='background:#00ff00'><input type='text' style='width:200px;height:40px'><div style='height:1200px'>next</div></body></html>"
                } else {
                    "<!doctype html><html><head><title>Start Page</title></head><body style='background:#ff0000'><a href='/next' style='display:block;width:200px;height:60px'>go</a></body></html>"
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

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn loopback_tcp_transport_streams_live_devtools_and_control() {
        let (addr, http_task) = spawn_fixture_server().await;
        let (shutdown_tx, shutdown_rx) = tokio::sync::watch::channel(false);
        let (ready_tx, ready_rx) = std::sync::mpsc::channel();
        let start_url = format!("http://{addr}/start");

        let host_thread = std::thread::spawn(move || {
            run_host_thread(
                DesktopTransportConfig::loopback_tcp(),
                "default".to_owned(),
                start_url,
                320,
                200,
                true,
                shutdown_rx,
                ready_tx,
            );
        });
        let endpoints = ready_rx.recv().expect("ready recv").expect("host ready");
        let sideband_addr = match endpoints.sideband_endpoint.expect("tcp sideband endpoint") {
            axp_browser_shell::SidebandEndpoint::Tcp(addr) => addr,
            other => panic!("expected tcp sideband endpoint, got {other:?}"),
        };
        let control_endpoint = endpoints.control_endpoint.expect("tcp control endpoint");

        let mut client =
            TcpSidebandClient::connect_authenticated(sideband_addr, &endpoints.surface_token)
                .await
                .expect("connect tcp sideband");
        let (meta1, _rgba1) = client.recv_frame().await.expect("initial frame");
        assert_eq!(meta1.frame_id, 1);
        let dt1 = meta1.devtools.expect("live devtools snapshot");
        assert_eq!(dt1.title, "Start Page");
        assert!(dt1.perf.dom_nodes > 0);
        assert!(!dt1.dom.is_empty());

        let req = ShellControlRequest {
            token: Some(endpoints.control_token.clone()),
            command: ShellControlCommand::Navigate {
                tab_id: 1,
                url: format!("http://{addr}/next"),
            },
        };
        send_control_request_endpoint(&control_endpoint, &req).expect("control ok");
        let (meta2, _rgba2) = client.recv_frame().await.expect("frame after navigate");
        assert!(meta2.frame_id > meta1.frame_id);
        let dt2 = meta2.devtools.expect("live devtools after nav");
        assert_eq!(dt2.title, "Next Page");
        assert!(dt2.perf.dom_nodes > 0);

        let _ = shutdown_tx.send(true);
        drop(client);
        let _ = host_thread.join();
        http_task.abort();
    }

    #[cfg(target_os = "linux")]
    async fn exercise_history_commands(
        client: &mut axp_browser_present::SidebandClient,
        ctrl_path: &std::path::Path,
        ctrl_token: &str,
        start_url: String,
        mut last_frame_id: u64,
    ) {
        for cmd in [
            ShellControlCommand::Back { tab_id: 1 },
            ShellControlCommand::Forward { tab_id: 1 },
            ShellControlCommand::Reload { tab_id: 1 },
            ShellControlCommand::Navigate {
                tab_id: 1,
                url: start_url,
            },
        ] {
            let req = ShellControlRequest {
                token: Some(ctrl_token.to_owned()),
                command: cmd,
            };
            let resp = axp_browser_host::send_shell_control_request(ctrl_path, &req)
                .await
                .expect("control ok");
            assert!(resp.ok);
            let (meta, _) = client.recv_frame().await.expect("frame after control");
            assert!(meta.frame_id > last_frame_id);
            last_frame_id = meta.frame_id;
        }
    }

    #[cfg(target_os = "linux")]
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn desktop_sideband_and_control_forward_input_and_history() {
        let (addr, http_task) = spawn_fixture_server().await;
        let (shutdown_tx, shutdown_rx) = tokio::sync::watch::channel(false);
        let (ready_tx, ready_rx) = std::sync::mpsc::channel();
        let start_url = format!("http://{addr}/start");

        let host_thread = std::thread::spawn(move || {
            run_host_thread(
                DesktopTransportConfig::platform_default(),
                "default".to_owned(),
                start_url,
                320,
                200,
                true,
                shutdown_rx,
                ready_tx,
            );
        });
        let endpoints = ready_rx.recv().expect("ready recv").expect("host ready");
        let sideband_path = endpoints.sideband_socket.expect("unix sideband socket");
        let ctrl_path = endpoints.control_socket.expect("unix control socket");

        let stream = tokio::net::UnixStream::connect(&sideband_path)
            .await
            .expect("connect sideband socket");
        let mut client = axp_browser_present::SidebandClient::connect_authenticated(
            stream,
            &endpoints.surface_token,
        )
        .await
        .expect("connect sideband");
        let (meta1, _rgba1) = client.recv_frame().await.expect("initial frame");
        assert_eq!(meta1.frame_id, 1);
        let dt1 = meta1.devtools.expect("live devtools snapshot");
        assert_eq!(dt1.title, "Start Page");
        assert!(dt1.perf.dom_nodes > 0);
        assert!(!dt1.dom.is_empty());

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
            &ctrl_path,
            &endpoints.control_token,
            format!("http://{addr}/start"),
            meta4.frame_id,
        )
        .await;

        let _ = shutdown_tx.send(true);
        drop(client);
        let _ = host_thread.join();
        http_task.abort();
        if let Some(dir) = endpoints.temp_dir {
            let _ = std::fs::remove_dir_all(dir);
        }
    }
}
