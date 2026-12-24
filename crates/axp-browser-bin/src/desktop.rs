//! Live desktop shell launcher pairing an optional host sideband with `axp-browser-shell`.

use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::Duration;

use axp_browser_engine_core::CoreRenderer;
use axp_browser_host::{
    ActorContext, BrowserServerOptions, BrowserServerState, EngineAdapter, ExecOptions,
    LiveTabScheduler, SocketPairAdapter, TabFrameUpdate,
};
use axp_browser_ipc::FramedTransport;
use axp_browser_present::{ViewerInputEvent, validate_canvas_budget};
use axp_browser_proto::{ControlPrivilege, ShellControlCommand, WELCOME_URL};
use axp_browser_shell::{ShellLaunchConfig, run_desktop_shell};

use crate::desktop_control::{
    DesktopControlCtx, handle_desktop_control, handle_viewer_input, send_captured_frame,
};
use crate::desktop_downloads::{self, DesktopDownloads};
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
        .thread_stack_size(8 * 1024 * 1024)
        .enable_all()
        .build()
    {
        Ok(rt) => rt,
        Err(err) => {
            let _ = ready_tx.send(Err(format!("host runtime init failed: {err}")));
            return;
        }
    };

    let join = runtime.spawn(host_session_loop(
        transport,
        profile_id,
        target_url,
        width,
        height,
        allow_loopback,
        shutdown,
        ready_tx,
    ));
    match runtime.block_on(join) {
        Ok(Ok(())) => {}
        Ok(Err(err)) => eprintln!("axp-browser desktop host error: {err}"),
        Err(err) => eprintln!("axp-browser desktop host panicked: {err}"),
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
                        | ShellControlCommand::ApplyUpdateOnRestart
                        | ShellControlCommand::SetDevToolsOpen { .. } => ctrl_tx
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

pub(crate) async fn active_tab_frame<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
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
    let downloads = match desktop_downloads::create_host_backed_downloads(
        state.download_manager(),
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
    Ok(DesktopSessionInit {
        state,
        renderer_task,
        profile_dir,
        downloads,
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
    let init = match Box::pin(init_desktop_session(
        &profile_id,
        &target_url,
        width,
        height,
        allow_loopback,
    ))
    .await
    {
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
    let res = Box::pin(stream_frames_to_viewer(
        listener,
        ctrl_rx,
        init.downloads,
        init.profile_dir.as_deref(),
        &profile_id,
        &surface_token,
        &init.state,
        &mut renderer_slot,
        width,
        height,
        shutdown,
    ))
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
async fn stream_frames_to_viewer<A: EngineAdapter + 'static>(
    listener: BoundSidebandListener,
    mut ctrl_rx: tokio::sync::mpsc::Receiver<ShellControlCommand>,
    mut downloads: DesktopDownloads,
    profile_dir: Option<&std::path::Path>,
    profile_id: &str,
    surface_token: &str,
    state: &Arc<BrowserServerState<A>>,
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
    let (mut dl_open, mut apply_update_on_restart, mut devtools_open) = (true, false, false);
    let (mut crash_count, mut last_crash_at) = (0u64, None);
    let mut scheduler = LiveTabScheduler::new(Arc::clone(state), Some(DESKTOP_WINDOW_ID));
    scheduler.sync_tabs().await;
    emit_initial_active_frame(
        &mut server,
        state,
        &mut scheduler,
        (width, height),
        frame_seq,
        devtools_open,
    )
    .await?;

    while !*shutdown.borrow() {
        let deadline = scheduler.next_deadline();
        tokio::select! {
            biased;
            () = wait_for_shutdown(&mut shutdown) => break,
            join_res = await_renderer_task(renderer_task) => {
                *renderer_task = None;
                return report_renderer_crash(
                    &mut server, state, join_res, &mut crash_count, &mut last_crash_at,
                ).await;
            }
            input_res = server.recv_input() => match input_res {
                Ok(event) => Box::pin(process_viewer_input(
                    &mut server, state, &mut scheduler, event, (width, height), &mut frame_seq, devtools_open,
                )).await?,
                Err(_) => break,
            },
            dl_ev = downloads.event_rx.recv(), if dl_open => match dl_ev {
                Some(ev) => server.send_event(&ev).await.map_err(|err| format!("send event failed: {err}"))?,
                None => dl_open = false,
            },
            ctrl_cmd = ctrl_rx.recv() => {
                let Some(command) = ctrl_cmd else { break; };
                Box::pin(handle_desktop_control(
                    command,
                    DesktopControlCtx {
                        profile_id,
                        server: &mut server,
                        state,
                        scheduler: &mut scheduler,
                        downloads: &downloads,
                        apply_update_on_restart: &mut apply_update_on_restart,
                        devtools_open: &mut devtools_open,
                        size: (width, height),
                        frame_seq: &mut frame_seq,
                    },
                )).await?;
                sync_rendered_active(state, &mut scheduler, false).await;
            }
            Some(bg_ev) = scheduler.recv_bg_event() => {
                let updates = Box::pin(scheduler.handle_bg_event(bg_ev)).await;
                Box::pin(emit_active_updates(
                    &mut server, state, &updates, (width, height), &mut frame_seq, devtools_open,
                )).await?;
            }
            () = sleep_until_or_pending(deadline) => {
                let updates = Box::pin(scheduler.run_due_tabs()).await;
                Box::pin(emit_active_updates(
                    &mut server, state, &updates, (width, height), &mut frame_seq, devtools_open,
                )).await?;
            }
        }
    }
    if apply_update_on_restart {
        desktop_downloads::apply_pending_update_if_staged(profile_dir).await;
    }
    Ok(())
}

async fn emit_initial_active_frame<A: EngineAdapter + 'static>(
    server: &mut DesktopSidebandSession,
    state: &Arc<BrowserServerState<A>>,
    scheduler: &mut LiveTabScheduler<A>,
    size: (u32, u32),
    frame_seq: u64,
    devtools_open: bool,
) -> Result<(), String> {
    if let Some((tid, fid, url)) = active_tab_frame(state).await {
        if let Ok(tab) = state.get_tab(tid).await {
            scheduler.mark_rendered(tid, tab.mutation_seq);
        }
        send_captured_frame(
            server,
            state.adapter(),
            fid,
            &url,
            size.0,
            size.1,
            frame_seq,
            devtools_open,
        )
        .await?;
    }
    Ok(())
}

async fn await_renderer_task(
    renderer_task: &mut Option<tokio::task::JoinHandle<()>>,
) -> Result<(), tokio::task::JoinError> {
    match renderer_task.as_mut() {
        Some(t) => t.await,
        None => std::future::pending().await,
    }
}

async fn sleep_until_or_pending(deadline: Option<std::time::Instant>) {
    match deadline {
        Some(at) => tokio::time::sleep_until(tokio::time::Instant::from_std(at)).await,
        None => std::future::pending().await,
    }
}

async fn sync_rendered_active<A: EngineAdapter + 'static>(
    state: &Arc<BrowserServerState<A>>,
    scheduler: &mut LiveTabScheduler<A>,
    wake: bool,
) {
    scheduler.sync_tabs().await;
    if let Some((tid, _, _)) = active_tab_frame(state).await {
        if let Ok(tab) = state.get_tab(tid).await {
            scheduler.mark_rendered(tid, tab.mutation_seq);
        }
        if wake {
            scheduler.wake_tab(tid);
        }
    }
}

#[allow(clippy::too_many_arguments)]
async fn process_viewer_input<A: EngineAdapter + 'static>(
    server: &mut DesktopSidebandSession,
    state: &Arc<BrowserServerState<A>>,
    scheduler: &mut LiveTabScheduler<A>,
    event: ViewerInputEvent,
    size: (u32, u32),
    frame_seq: &mut u64,
    devtools_open: bool,
) -> Result<(), String> {
    if matches!(
        event,
        ViewerInputEvent::AckFrame { .. } | ViewerInputEvent::PointerMove { .. }
    ) {
        return Ok(());
    }
    if let Some((tab_id, url, replace)) =
        handle_viewer_input(server, state, event, size, frame_seq, devtools_open).await?
    {
        scheduler.spawn_user_navigation(tab_id, url, replace);
    } else {
        sync_rendered_active(state, scheduler, true).await;
    }
    Ok(())
}

async fn emit_active_updates<A: EngineAdapter + 'static>(
    server: &mut DesktopSidebandSession,
    state: &Arc<BrowserServerState<A>>,
    updates: &[TabFrameUpdate],
    size: (u32, u32),
    frame_seq: &mut u64,
    devtools_open: bool,
) -> Result<(), String> {
    let active_id = state.active_tab_id(DESKTOP_WINDOW_ID);
    for upd in updates {
        if active_id != Some(upd.tab_id) {
            continue;
        }
        *frame_seq = frame_seq.saturating_add(1);
        send_captured_frame(
            server,
            state.adapter(),
            upd.frame_id,
            &upd.url,
            size.0,
            size.1,
            *frame_seq,
            devtools_open,
        )
        .await?;
    }
    Ok(())
}

async fn report_renderer_crash<A: EngineAdapter + 'static>(
    server: &mut DesktopSidebandSession,
    state: &Arc<BrowserServerState<A>>,
    join_res: Result<(), tokio::task::JoinError>,
    crash_count: &mut u64,
    last_crash_at: &mut Option<std::time::Instant>,
) -> Result<(), String> {
    let (crash_tab_id, crash_url) = match active_tab_frame(state).await {
        Some((tid, _, url)) => (tid, Some(url)),
        None => (0, None),
    };
    let ev = crate::panic_hook::record_renderer_crash(
        crash_tab_id,
        join_res,
        crash_url,
        crash_count,
        last_crash_at,
    );
    let _ = server.send_event(&ev).await;
    Err("renderer task terminated unexpectedly".to_owned())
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
        assert!(
            meta1.devtools.is_none(),
            "devtools snapshot must not be queried while devtools is closed"
        );

        let open_dt = ShellControlRequest {
            token: Some(endpoints.control_token.clone()),
            command: ShellControlCommand::SetDevToolsOpen { open: true },
        };
        send_control_request_endpoint(&control_endpoint, &open_dt).expect("open devtools ok");
        let (meta_dt, _) = client
            .recv_frame()
            .await
            .expect("frame after open devtools");
        let dt1 = meta_dt.devtools.expect("live devtools snapshot");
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
        assert!(meta2.frame_id > meta_dt.frame_id);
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
        assert!(meta1.devtools.is_none());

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

    async fn serve_nav_routes(
        routes: Arc<Vec<(&'static str, String)>>,
        hits: Arc<std::sync::atomic::AtomicUsize>,
    ) -> (String, tokio::task::JoinHandle<()>) {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind");
        let addr = listener.local_addr().expect("addr");
        let task = tokio::spawn(async move {
            loop {
                let Ok((mut s, _)) = listener.accept().await else {
                    break;
                };
                let routes = Arc::clone(&routes);
                let hits = Arc::clone(&hits);
                tokio::spawn(async move {
                    let mut buf = [0u8; 2048];
                    let n = s.read(&mut buf).await.unwrap_or(0);
                    let req = String::from_utf8_lossy(&buf[..n]);
                    let path = req
                        .lines()
                        .next()
                        .and_then(|l| l.split_whitespace().nth(1))
                        .unwrap_or("/");
                    hits.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    let body = routes
                        .iter()
                        .find(|(p, _)| *p == path)
                        .map_or("<html><body>404</body></html>", |(_, b)| b.as_str());
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        body.len(),
                        body
                    );
                    let _ = s.write_all(resp.as_bytes()).await;
                });
            }
        });
        (format!("http://127.0.0.1:{}", addr.port()), task)
    }

    async fn make_host_state(
        allow_loopback: bool,
    ) -> (
        Arc<BrowserServerState<SocketPairAdapter>>,
        tokio::task::JoinHandle<()>,
    ) {
        let (host_tx, renderer_tx) = FramedTransport::pair().expect("pair");
        let mut renderer = CoreRenderer::new();
        let task = tokio::spawn(async move {
            let _ = renderer.serve_loop(renderer_tx, DESKTOP_BUILD_ID).await;
        });
        let adapter = if allow_loopback {
            SocketPairAdapter::connect_loopback(host_tx, DESKTOP_BUILD_ID)
                .await
                .expect("connect loopback")
        } else {
            SocketPairAdapter::connect(host_tx, DESKTOP_BUILD_ID)
                .await
                .expect("connect public")
        };
        let state = Arc::new(
            BrowserServerState::with_options(Arc::new(adapter), BrowserServerOptions::default())
                .expect("state"),
        );
        (state, task)
    }

    #[tokio::test]
    async fn script_nav_redirect_on_load_and_replace_history() {
        let hits = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let routes = Arc::new(vec![
            (
                "/start",
                r#"<!doctype html><html><body><script>location.href = "/target";</script></body></html>"#.to_owned(),
            ),
            (
                "/replace-start",
                r#"<!doctype html><html><body><script>location.replace("/replaced");</script></body></html>"#.to_owned(),
            ),
            (
                "/target",
                r#"<!doctype html><html><body><p>landed</p></body></html>"#.to_owned(),
            ),
            (
                "/replaced",
                r#"<!doctype html><html><body><p>replaced</p></body></html>"#.to_owned(),
            ),
        ]);
        let (base, srv) = serve_nav_routes(routes, hits).await;
        let (state, mut rtask) = make_host_state(true).await;

        let tab1 = state
            .commands()
            .create_tab(
                &ActorContext::Human,
                DESKTOP_WINDOW_ID,
                None,
                &format!("{base}/start"),
                &ExecOptions::default(),
            )
            .await
            .expect("create_tab /start");
        assert_eq!(tab1.url, format!("{base}/target"));

        let tab2 = state
            .commands()
            .create_tab(
                &ActorContext::Human,
                DESKTOP_WINDOW_ID,
                None,
                &format!("{base}/replace-start"),
                &ExecOptions::default(),
            )
            .await
            .expect("create_tab /replace-start");
        assert_eq!(tab2.url, format!("{base}/replaced"));
        assert!(
            state
                .commands()
                .go_back(&ActorContext::Human, tab2.tab_id, &ExecOptions::default())
                .await
                .is_err(),
            "location.replace must not add a back history entry"
        );
        srv.abort();
        shutdown_renderer(&mut rtask).await;
    }

    #[tokio::test]
    async fn script_nav_redirect_from_timer() {
        let hits = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let routes = Arc::new(vec![
            (
                "/timer",
                r#"<!doctype html><html><body><script>setTimeout(function(){ location.href = "/after-timer"; }, 10);</script></body></html>"#.to_owned(),
            ),
            (
                "/after-timer",
                r#"<!doctype html><html><body><p>done</p></body></html>"#.to_owned(),
            ),
        ]);
        let (base, srv) = serve_nav_routes(routes, hits).await;
        let (state, mut rtask) = make_host_state(true).await;

        let tab = state
            .commands()
            .create_tab(
                &ActorContext::Human,
                DESKTOP_WINDOW_ID,
                None,
                &format!("{base}/timer"),
                &ExecOptions::default(),
            )
            .await
            .expect("create_tab /timer");
        assert_eq!(tab.url, format!("{base}/timer"));

        let tick = state
            .commands()
            .tick_tab_turn(&ActorContext::Human, tab.tab_id, 20)
            .await
            .expect("tick_tab_turn");
        assert_eq!(
            tick.navigated.as_ref().map(|n| n.url.as_str()),
            Some(format!("{base}/after-timer").as_str())
        );
        let idle = state
            .commands()
            .tick_tab_turn(&ActorContext::Human, tab.tab_id, 20)
            .await
            .expect("idle tick");
        assert!(
            !idle.has_pending_work,
            "idle page must report no pending work"
        );

        srv.abort();
        shutdown_renderer(&mut rtask).await;
    }

    #[tokio::test]
    async fn script_nav_agent_click_keeps_agent_permissions() {
        let hits = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let routes = Arc::new(vec![
            (
                "/btn",
                r#"<!doctype html><html><body style="margin:0"><div id="go" style="width:120px;height:60px" onclick="location.href='/agent-dest'">Go</div></body></html>"#.to_owned(),
            ),
            (
                "/agent-dest",
                r#"<!doctype html><html><body><p>agent ok</p></body></html>"#.to_owned(),
            ),
        ]);
        let (base, srv) = serve_nav_routes(routes, hits).await;
        let (state, mut rtask) = make_host_state(true).await;

        let tab = state
            .commands()
            .create_tab(
                &ActorContext::Human,
                DESKTOP_WINDOW_ID,
                None,
                &format!("{base}/btn"),
                &ExecOptions::default(),
            )
            .await
            .expect("create_tab /btn");
        let agent = ActorContext::Agent { session_id: 42 };
        let down = axp_browser_ipc::WireInputEvent::PointerDown {
            x: 20,
            y: 20,
            button: 0,
        };
        let up = axp_browser_ipc::WireInputEvent::PointerUp {
            x: 20,
            y: 20,
            button: 0,
        };

        // Under human takeover, agent click must be denied (never escalated to Human).
        state
            .mutate_tab(tab.tab_id, |t| {
                let _ = t.arbiter.request_human_control();
                t.arbiter.finish_takeover();
            })
            .await
            .expect("human takeover");
        let denied = state
            .commands()
            .send_input(&agent, tab.tab_id, up.clone(), &ExecOptions::default())
            .await;
        assert!(
            denied.is_err(),
            "agent during human control must be rejected"
        );

        // Release human control, then agent click triggers script redirect under agent actor.
        state
            .mutate_tab(tab.tab_id, |t| {
                let _ = t.arbiter.release_human_control(false);
            })
            .await
            .expect("release human control");
        let _ = state
            .commands()
            .send_input(&agent, tab.tab_id, down, &ExecOptions::default())
            .await
            .expect("agent pointer down");
        let out = state
            .commands()
            .send_input(&agent, tab.tab_id, up, &ExecOptions::default())
            .await
            .expect("agent pointer up");
        assert_eq!(
            out.navigate_url.as_deref(),
            Some(format!("{base}/agent-dest").as_str())
        );
        let after = state.get_tab(tab.tab_id).await.expect("tab");
        assert_eq!(after.url, format!("{base}/agent-dest"));

        srv.abort();
        shutdown_renderer(&mut rtask).await;
    }

    #[tokio::test]
    async fn script_nav_unrelated_click_after_rejected_redirect() {
        let hits = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let routes = Arc::new(vec![(
            "/reject",
            r#"<!doctype html><html><body style="margin:0"><div id="plain" style="width:120px;height:60px">plain</div><script>location.href = "http://127.0.0.1:1/unreachable";</script></body></html>"#.to_owned(),
        )]);
        let (base, srv) = serve_nav_routes(routes, hits).await;
        let (state, mut rtask) = make_host_state(true).await;

        let tab = state
            .commands()
            .create_tab(
                &ActorContext::Human,
                DESKTOP_WINDOW_ID,
                None,
                &format!("{base}/reject"),
                &ExecOptions::default(),
            )
            .await
            .expect("create_tab /reject");
        assert_eq!(tab.url, format!("{base}/reject"));

        let _ = state
            .commands()
            .send_human_input(
                tab.tab_id,
                axp_browser_ipc::WireInputEvent::PointerDown {
                    x: 20,
                    y: 20,
                    button: 0,
                },
            )
            .await
            .expect("down");
        let up = state
            .commands()
            .send_human_input(
                tab.tab_id,
                axp_browser_ipc::WireInputEvent::PointerUp {
                    x: 20,
                    y: 20,
                    button: 0,
                },
            )
            .await
            .expect("up");
        assert_eq!(
            up.navigate_url, None,
            "unrelated click must never reopen a previously rejected script redirect"
        );
        assert_eq!(
            state.get_tab(tab.tab_id).await.expect("tab").url,
            format!("{base}/reject")
        );

        srv.abort();
        shutdown_renderer(&mut rtask).await;
    }

    #[tokio::test]
    async fn script_nav_redirect_loop_capped_and_reset_by_user_click() {
        let hits = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let routes = Arc::new(vec![
            (
                "/a",
                r#"<!doctype html><html><body style="margin:0"><div style="width:120px;height:60px" onclick="location.href='/after-click'">A</div><script>location.href = "/b";</script></body></html>"#.to_owned(),
            ),
            (
                "/b",
                r#"<!doctype html><html><body style="margin:0"><div style="width:120px;height:60px" onclick="location.href='/after-click'">B</div><script>location.href = "/a";</script></body></html>"#.to_owned(),
            ),
            (
                "/after-click",
                r#"<!doctype html><html><body><p>reset ok</p></body></html>"#.to_owned(),
            ),
        ]);
        let (base, srv) = serve_nav_routes(routes, Arc::clone(&hits)).await;
        let (state, mut rtask) = make_host_state(true).await;

        let tab = state
            .commands()
            .create_tab(
                &ActorContext::Human,
                DESKTOP_WINDOW_ID,
                None,
                &format!("{base}/a"),
                &ExecOptions::default(),
            )
            .await
            .expect("create_tab /a");
        let count = hits.load(std::sync::atomic::Ordering::Relaxed);
        assert!(
            count <= 21,
            "redirect loop must stop at 20-redirect cap (got {count} hits)"
        );

        // A real user click resets the redirect counter and navigates cleanly.
        let _ = state
            .commands()
            .send_human_input(
                tab.tab_id,
                axp_browser_ipc::WireInputEvent::PointerDown {
                    x: 20,
                    y: 20,
                    button: 0,
                },
            )
            .await
            .expect("down");
        let _ = state
            .commands()
            .send_human_input(
                tab.tab_id,
                axp_browser_ipc::WireInputEvent::PointerUp {
                    x: 20,
                    y: 20,
                    button: 0,
                },
            )
            .await
            .expect("up");
        assert_eq!(
            state.get_tab(tab.tab_id).await.expect("tab").url,
            format!("{base}/after-click")
        );

        srv.abort();
        shutdown_renderer(&mut rtask).await;
    }

    struct PublicSeedAdapter {
        inner: SocketPairAdapter,
        seed_url: String,
        seed_html: String,
    }

    impl axp_browser_host::EngineAdapter for PublicSeedAdapter {
        async fn open_url(
            &self,
            tab_id: u64,
            url: &str,
        ) -> Result<axp_browser_host::NavigatedState, axp_browser_host::HostError> {
            if url == self.seed_url {
                return self
                    .inner
                    .open_url_with_html(tab_id, url, &self.seed_html)
                    .await;
            }
            self.inner.open_url(tab_id, url).await
        }
        async fn navigate(
            &self,
            tab_id: u64,
            frame_id: u64,
            url: &str,
        ) -> Result<axp_browser_host::NavigatedState, axp_browser_host::HostError> {
            self.inner.navigate(tab_id, frame_id, url).await
        }
        async fn watermark(
            &self,
            frame_id: u64,
        ) -> Result<axp_browser_host::WatermarkState, axp_browser_host::HostError> {
            self.inner.watermark(frame_id).await
        }
        async fn wait_settled(
            &self,
            frame_id: u64,
            quiet_window_ms: u64,
            max_wait_ms: u64,
        ) -> Result<axp_browser_host::SettledState, axp_browser_host::HostError> {
            self.inner
                .wait_settled(frame_id, quiet_window_ms, max_wait_ms)
                .await
        }
        async fn observe(
            &self,
            frame_id: u64,
            since_cursor: Option<u64>,
            max_nodes: u32,
        ) -> Result<axp_browser_ipc::WireObservation, axp_browser_host::HostError> {
            self.inner.observe(frame_id, since_cursor, max_nodes).await
        }
        async fn find(
            &self,
            frame_id: u64,
            query: &str,
            limit: u32,
        ) -> Result<Vec<axp_browser_ipc::WireNodeRef>, axp_browser_host::HostError> {
            self.inner.find(frame_id, query, limit).await
        }
        async fn act(
            &self,
            request: axp_browser_host::ActRequest,
        ) -> Result<axp_browser_host::ActionResult, axp_browser_host::HostError> {
            self.inner.act(request).await
        }
        async fn send_input(
            &self,
            frame_id: u64,
            event: axp_browser_ipc::WireInputEvent,
        ) -> Result<axp_browser_host::InputResult, axp_browser_host::HostError> {
            self.inner.send_input(frame_id, event).await
        }
        async fn push_control_generation(
            &self,
            control_generation: u64,
        ) -> Result<u64, axp_browser_host::HostError> {
            self.inner.push_control_generation(control_generation).await
        }
        async fn capture(
            &self,
            frame_id: u64,
            max_width: u32,
            max_height: u32,
        ) -> Result<axp_browser_host::CaptureResult, axp_browser_host::HostError> {
            self.inner.capture(frame_id, max_width, max_height).await
        }
        async fn query_devtools(
            &self,
            frame_id: u64,
        ) -> Result<axp_browser_proto::DevToolsSnapshot, axp_browser_host::HostError> {
            self.inner.query_devtools(frame_id).await
        }
        async fn close(&self, tab_id: u64) -> Result<(), axp_browser_host::HostError> {
            self.inner.close(tab_id).await
        }
        async fn tick_frame(
            &self,
            frame_id: u64,
            advance_ms: u64,
            run_raf: bool,
        ) -> Result<axp_browser_host::FrameTickResult, axp_browser_host::HostError> {
            axp_browser_host::EngineAdapter::tick_frame(&self.inner, frame_id, advance_ms, run_raf)
                .await
        }
        async fn fetch_and_push_subresources(
            &self,
            frame_id: u64,
            hints: Vec<axp_browser_ipc::WireSubresourceHint>,
        ) -> Result<u64, axp_browser_host::HostError> {
            axp_browser_host::EngineAdapter::fetch_and_push_subresources(
                &self.inner,
                frame_id,
                hints,
            )
            .await
        }
        async fn drain_frame_subresources(
            &self,
            frame_id: u64,
            initial_hints: Vec<axp_browser_ipc::WireSubresourceHint>,
        ) -> Result<(u64, Option<(String, bool)>), axp_browser_host::HostError> {
            axp_browser_host::EngineAdapter::drain_frame_subresources(
                &self.inner,
                frame_id,
                initial_hints,
            )
            .await
        }
    }

    #[tokio::test]
    async fn script_nav_public_page_to_loopback_blocked_by_ssrf() {
        let hits = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let routes = Arc::new(vec![(
            "/secret",
            r#"<!doctype html><html><body><p>loopback secret</p></body></html>"#.to_owned(),
        )]);
        let (loopback_base, srv) = serve_nav_routes(routes, Arc::clone(&hits)).await;
        let (host_tx, renderer_tx) = FramedTransport::pair().expect("pair");
        let mut renderer = CoreRenderer::new();
        let mut rtask = tokio::spawn(async move {
            let _ = renderer.serve_loop(renderer_tx, DESKTOP_BUILD_ID).await;
        });
        // Default PublicOnly adapter (allow_loopback = false): blocks loopback & private IPs.
        let inner = SocketPairAdapter::connect(host_tx, DESKTOP_BUILD_ID)
            .await
            .expect("connect public");
        let public_url = "https://public.example/page".to_owned();
        let seed_html = format!(
            r#"<!doctype html><html><body style="margin:0"><div style="width:120px;height:60px">pub</div><script>location.href = "{loopback_base}/secret";</script></body></html>"#
        );
        let adapter = Arc::new(PublicSeedAdapter {
            inner,
            seed_url: public_url.clone(),
            seed_html,
        });
        let state = Arc::new(
            BrowserServerState::with_options(adapter, BrowserServerOptions::default())
                .expect("state"),
        );

        let tab = state
            .commands()
            .create_tab(
                &ActorContext::Human,
                DESKTOP_WINDOW_ID,
                None,
                &public_url,
                &ExecOptions::default(),
            )
            .await
            .expect("create_tab public page");
        assert_eq!(
            tab.url, public_url,
            "public page script redirect to loopback must be blocked"
        );
        assert_eq!(
            hits.load(std::sync::atomic::Ordering::Relaxed),
            0,
            "loopback server must receive zero requests under PublicOnly policy"
        );

        // Unrelated click must not retry the blocked loopback redirect.
        let _ = state
            .commands()
            .send_human_input(
                tab.tab_id,
                axp_browser_ipc::WireInputEvent::PointerDown {
                    x: 20,
                    y: 20,
                    button: 0,
                },
            )
            .await
            .expect("down");
        let up = state
            .commands()
            .send_human_input(
                tab.tab_id,
                axp_browser_ipc::WireInputEvent::PointerUp {
                    x: 20,
                    y: 20,
                    button: 0,
                },
            )
            .await
            .expect("up");
        assert_eq!(up.navigate_url, None);
        assert_eq!(hits.load(std::sync::atomic::Ordering::Relaxed), 0);

        srv.abort();
        shutdown_renderer(&mut rtask).await;
    }

    struct CountingAdapter {
        inner: SocketPairAdapter,
        tick_count: Arc<std::sync::atomic::AtomicUsize>,
        capture_count: Arc<std::sync::atomic::AtomicUsize>,
        fail_next_capture: Arc<std::sync::atomic::AtomicBool>,
        fail_next_ticks: Arc<std::sync::atomic::AtomicUsize>,
        tick_handler_delay_ms: Arc<std::sync::atomic::AtomicU64>,
    }

    impl axp_browser_host::EngineAdapter for CountingAdapter {
        async fn open_url(
            &self,
            tab_id: u64,
            url: &str,
        ) -> Result<axp_browser_host::NavigatedState, axp_browser_host::HostError> {
            self.inner.open_url(tab_id, url).await
        }
        async fn navigate(
            &self,
            tab_id: u64,
            frame_id: u64,
            url: &str,
        ) -> Result<axp_browser_host::NavigatedState, axp_browser_host::HostError> {
            self.inner.navigate(tab_id, frame_id, url).await
        }
        async fn watermark(
            &self,
            frame_id: u64,
        ) -> Result<axp_browser_host::WatermarkState, axp_browser_host::HostError> {
            self.inner.watermark(frame_id).await
        }
        async fn wait_settled(
            &self,
            frame_id: u64,
            quiet_window_ms: u64,
            max_wait_ms: u64,
        ) -> Result<axp_browser_host::SettledState, axp_browser_host::HostError> {
            self.inner
                .wait_settled(frame_id, quiet_window_ms, max_wait_ms)
                .await
        }
        async fn observe(
            &self,
            frame_id: u64,
            since_cursor: Option<u64>,
            max_nodes: u32,
        ) -> Result<axp_browser_ipc::WireObservation, axp_browser_host::HostError> {
            self.inner.observe(frame_id, since_cursor, max_nodes).await
        }
        async fn find(
            &self,
            frame_id: u64,
            query: &str,
            limit: u32,
        ) -> Result<Vec<axp_browser_ipc::WireNodeRef>, axp_browser_host::HostError> {
            self.inner.find(frame_id, query, limit).await
        }
        async fn act(
            &self,
            request: axp_browser_host::ActRequest,
        ) -> Result<axp_browser_host::ActionResult, axp_browser_host::HostError> {
            self.inner.act(request).await
        }
        async fn send_input(
            &self,
            frame_id: u64,
            event: axp_browser_ipc::WireInputEvent,
        ) -> Result<axp_browser_host::InputResult, axp_browser_host::HostError> {
            self.inner.send_input(frame_id, event).await
        }
        async fn push_control_generation(
            &self,
            control_generation: u64,
        ) -> Result<u64, axp_browser_host::HostError> {
            self.inner.push_control_generation(control_generation).await
        }
        async fn capture(
            &self,
            frame_id: u64,
            max_width: u32,
            max_height: u32,
        ) -> Result<axp_browser_host::CaptureResult, axp_browser_host::HostError> {
            self.capture_count
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            if self
                .fail_next_capture
                .swap(false, std::sync::atomic::Ordering::AcqRel)
            {
                return Err(axp_browser_host::HostError::RendererError {
                    code: 99,
                    message: "injected capture failure".to_owned(),
                });
            }
            self.inner.capture(frame_id, max_width, max_height).await
        }
        async fn query_devtools(
            &self,
            frame_id: u64,
        ) -> Result<axp_browser_proto::DevToolsSnapshot, axp_browser_host::HostError> {
            self.inner.query_devtools(frame_id).await
        }
        async fn close(&self, tab_id: u64) -> Result<(), axp_browser_host::HostError> {
            self.inner.close(tab_id).await
        }
        async fn tick_frame(
            &self,
            frame_id: u64,
            advance_ms: u64,
            run_raf: bool,
        ) -> Result<axp_browser_host::FrameTickResult, axp_browser_host::HostError> {
            self.tick_count
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            if self
                .fail_next_ticks
                .try_update(
                    std::sync::atomic::Ordering::AcqRel,
                    std::sync::atomic::Ordering::Acquire,
                    |n| n.checked_sub(1),
                )
                .is_ok()
            {
                return Err(axp_browser_host::HostError::RendererError {
                    code: 98,
                    message: "injected tick failure".to_owned(),
                });
            }
            let out = axp_browser_host::EngineAdapter::tick_frame(
                &self.inner,
                frame_id,
                advance_ms,
                run_raf,
            )
            .await?;
            let delay = self
                .tick_handler_delay_ms
                .load(std::sync::atomic::Ordering::Relaxed);
            if delay > 0 && advance_ms > 0 {
                tokio::time::sleep(Duration::from_millis(delay)).await;
            }
            Ok(out)
        }
        async fn fetch_and_push_subresources(
            &self,
            frame_id: u64,
            hints: Vec<axp_browser_ipc::WireSubresourceHint>,
        ) -> Result<u64, axp_browser_host::HostError> {
            axp_browser_host::EngineAdapter::fetch_and_push_subresources(
                &self.inner,
                frame_id,
                hints,
            )
            .await
        }
        async fn drain_frame_subresources(
            &self,
            frame_id: u64,
            initial_hints: Vec<axp_browser_ipc::WireSubresourceHint>,
        ) -> Result<(u64, Option<(String, bool)>), axp_browser_host::HostError> {
            axp_browser_host::EngineAdapter::drain_frame_subresources(
                &self.inner,
                frame_id,
                initial_hints,
            )
            .await
        }
    }

    /// Test viewer wrapper that sends `AckFrame` after every received frame, matching `sideband_bridge.rs`.
    struct AckingViewerClient(TcpSidebandClient);

    impl AckingViewerClient {
        async fn recv_frame(
            &mut self,
        ) -> Result<
            (axp_browser_present::SidebandFrameMeta, Vec<u8>),
            axp_browser_present::PresentError,
        > {
            let (meta, rgba) = self.0.recv_frame().await?;
            self.0
                .send_input(&ViewerInputEvent::AckFrame {
                    frame_id: meta.frame_id,
                })
                .await?;
            Ok((meta, rgba))
        }

        async fn send_input(
            &mut self,
            event: &ViewerInputEvent,
        ) -> Result<(), axp_browser_present::PresentError> {
            self.0.send_input(event).await
        }

        async fn click_at(
            &mut self,
            x: u32,
            y: u32,
        ) -> Result<(), axp_browser_present::PresentError> {
            self.send_input(&ViewerInputEvent::PointerDown { x, y, button: 0 })
                .await?;
            self.send_input(&ViewerInputEvent::PointerUp { x, y, button: 0 })
                .await
        }
    }

    struct LiveDesktopHarness {
        client: AckingViewerClient,
        ctrl_tx: tokio::sync::mpsc::Sender<ShellControlCommand>,
        _state: Arc<BrowserServerState<CountingAdapter>>,
        tick_count: Arc<std::sync::atomic::AtomicUsize>,
        capture_count: Arc<std::sync::atomic::AtomicUsize>,
        fail_next_capture: Arc<std::sync::atomic::AtomicBool>,
        fail_next_ticks: Arc<std::sync::atomic::AtomicUsize>,
        tick_handler_delay_ms: Arc<std::sync::atomic::AtomicU64>,
        shutdown_tx: tokio::sync::watch::Sender<bool>,
        loop_task: tokio::task::JoinHandle<Result<(), String>>,
    }

    async fn spawn_live_desktop_harness(start_url: &str) -> LiveDesktopHarness {
        let (host_tx, renderer_tx) = FramedTransport::pair().expect("pair");
        let mut renderer = CoreRenderer::new();
        let renderer_task = tokio::spawn(async move {
            let _ = renderer.serve_loop(renderer_tx, DESKTOP_BUILD_ID).await;
        });
        let inner = SocketPairAdapter::connect_loopback(host_tx, DESKTOP_BUILD_ID)
            .await
            .expect("connect loopback");
        let tick_count = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let capture_count = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let fail_next_capture = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let fail_next_ticks = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let tick_handler_delay_ms = Arc::new(std::sync::atomic::AtomicU64::new(0));
        let adapter = Arc::new(CountingAdapter {
            inner,
            tick_count: Arc::clone(&tick_count),
            capture_count: Arc::clone(&capture_count),
            fail_next_capture: Arc::clone(&fail_next_capture),
            fail_next_ticks: Arc::clone(&fail_next_ticks),
            tick_handler_delay_ms: Arc::clone(&tick_handler_delay_ms),
        });
        let state = Arc::new(
            BrowserServerState::with_options(adapter, BrowserServerOptions::default())
                .expect("state"),
        );
        state
            .commands()
            .create_tab(
                &ActorContext::Human,
                DESKTOP_WINDOW_ID,
                None,
                start_url,
                &ExecOptions::default(),
            )
            .await
            .expect("create_tab");

        let (listener, _ctrl_srv, endpoints) =
            bind_desktop_endpoints(DesktopTransportConfig::loopback_tcp())
                .await
                .expect("bind");
        let sideband_addr = match endpoints.sideband_endpoint.expect("tcp endpoint") {
            axp_browser_shell::SidebandEndpoint::Tcp(a) => a,
            other => panic!("expected tcp, got {other:?}"),
        };
        let (ctrl_tx, ctrl_rx) = tokio::sync::mpsc::channel(32);
        let (shutdown_tx, shutdown_rx) = tokio::sync::watch::channel(false);
        let downloads =
            desktop_downloads::create_host_backed_downloads(state.download_manager(), true)
                .expect("downloads");
        let token = endpoints.surface_token.clone();
        let state_bg = Arc::clone(&state);
        let loop_task = tokio::spawn(async move {
            let mut rslot = Some(renderer_task);
            let res = stream_frames_to_viewer(
                listener,
                ctrl_rx,
                downloads,
                None,
                "default",
                &token,
                &state_bg,
                &mut rslot,
                320,
                200,
                shutdown_rx,
            )
            .await;
            if let Some(mut t) = rslot.take() {
                shutdown_renderer(&mut t).await;
            }
            res
        });

        let client = AckingViewerClient(
            TcpSidebandClient::connect_authenticated(sideband_addr, &endpoints.surface_token)
                .await
                .expect("connect viewer"),
        );
        LiveDesktopHarness {
            client,
            ctrl_tx,
            _state: state,
            tick_count,
            capture_count,
            fail_next_capture,
            fail_next_ticks,
            tick_handler_delay_ms,
            shutdown_tx,
            loop_task,
        }
    }

    async fn serve_delayed_routes(
        routes: Arc<Vec<(&'static str, u64, String)>>,
    ) -> (String, tokio::task::JoinHandle<()>) {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind");
        let addr = listener.local_addr().expect("addr");
        let task = tokio::spawn(async move {
            loop {
                let Ok((mut s, _)) = listener.accept().await else {
                    break;
                };
                let routes = Arc::clone(&routes);
                tokio::spawn(async move {
                    let mut buf = [0u8; 2048];
                    let n = s.read(&mut buf).await.unwrap_or(0);
                    let req = String::from_utf8_lossy(&buf[..n]);
                    let path = req
                        .lines()
                        .next()
                        .and_then(|l| l.split_whitespace().nth(1))
                        .unwrap_or("/");
                    let (delay_ms, body) = routes.iter().find(|(p, _, _)| *p == path).map_or(
                        (0, "<html><body>404</body></html>".to_owned()),
                        |(_, d, b)| (*d, b.clone()),
                    );
                    if delay_ms > 0 {
                        tokio::time::sleep(Duration::from_millis(delay_ms)).await;
                    }
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        body.len(),
                        body
                    );
                    let _ = s.write_all(resp.as_bytes()).await;
                });
            }
        });
        (format!("http://127.0.0.1:{}", addr.port()), task)
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn live_loop_single_set_timeout_delivers_updated_frame_to_viewer() {
        let routes = Arc::new(vec![(
            "/once",
            0,
            r#"<!doctype html><html><body style="margin:0;background:#fff"><div id="box" style="width:160px;height:120px;background:#111;color:#fff">before</div><script>setTimeout(function(){ var b = document.getElementById('box'); b.textContent = 'after'; b.style.background = '#e11'; }, 40);</script></body></html>"#.to_owned(),
        )]);
        let (base, srv) = serve_delayed_routes(routes).await;
        let mut h = spawn_live_desktop_harness(&format!("{base}/once")).await;

        let (m1, rgba1) = h.client.recv_frame().await.expect("initial frame");
        assert_eq!(m1.frame_id, 1);
        let (m2, rgba2) = tokio::time::timeout(Duration::from_secs(2), h.client.recv_frame())
            .await
            .expect("timeout waiting for setTimeout frame")
            .expect("updated frame");
        assert!(m2.frame_id > m1.frame_id);
        assert_ne!(
            rgba1, rgba2,
            "viewer must receive updated pixels from final setTimeout"
        );

        let _ = h.shutdown_tx.send(true);
        drop(h.client);
        let _ = h.loop_task.await;
        srv.abort();
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn live_loop_60s_timer_does_not_poll_in_first_second() {
        let routes = Arc::new(vec![(
            "/long",
            0,
            r#"<!doctype html><html><body><p>wait</p><script>setTimeout(function(){ document.body.textContent = 'late'; }, 60000);</script></body></html>"#.to_owned(),
        )]);
        let (base, srv) = serve_delayed_routes(routes).await;
        let mut h = spawn_live_desktop_harness(&format!("{base}/long")).await;

        let (_m1, _) = h.client.recv_frame().await.expect("initial frame");
        tokio::time::sleep(Duration::from_secs(1)).await;
        let ticks = h.tick_count.load(std::sync::atomic::Ordering::Relaxed);
        let captures = h.capture_count.load(std::sync::atomic::Ordering::Relaxed);
        assert!(
            ticks <= 2,
            "60s timer must run <= 2 turns in first second, got {ticks}"
        );
        assert!(
            captures <= 1,
            "60s timer must capture <= 1 frame in first second, got {captures}"
        );

        let _ = h.shutdown_tx.send(true);
        drop(h.client);
        let _ = h.loop_task.await;
        srv.abort();
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn live_loop_idle_page_zero_turns_after_settle() {
        let routes = Arc::new(vec![(
            "/idle",
            0,
            r#"<!doctype html><html><body><p>static idle page</p></body></html>"#.to_owned(),
        )]);
        let (base, srv) = serve_delayed_routes(routes).await;
        let mut h = spawn_live_desktop_harness(&format!("{base}/idle")).await;

        let (_m1, _) = h.client.recv_frame().await.expect("initial frame");
        tokio::time::sleep(Duration::from_millis(80)).await;
        let settled_ticks = h.tick_count.load(std::sync::atomic::Ordering::Relaxed);
        tokio::time::sleep(Duration::from_millis(350)).await;
        let later_ticks = h.tick_count.load(std::sync::atomic::Ordering::Relaxed);
        assert_eq!(
            settled_ticks, later_ticks,
            "idle page must run 0 turns after settling (settled={settled_ticks}, later={later_ticks})"
        );

        let _ = h.shutdown_tx.send(true);
        drop(h.client);
        let _ = h.loop_task.await;
        srv.abort();
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn live_loop_slow_3s_server_does_not_block_click_active_or_background() {
        let routes = Arc::new(vec![
            (
                "/active",
                0,
                r#"<!doctype html><html><body style="margin:0"><div id="b" style="width:160px;height:100px;background:#222" onclick="this.style.background='#0a0'">click</div><script>fetch('/slow');</script></body></html>"#.to_owned(),
            ),
            (
                "/bg",
                0,
                r#"<!doctype html><html><body><script>fetch('/slow');</script></body></html>"#.to_owned(),
            ),
            ("/slow", 3_000, r#"slow-ok"#.to_owned()),
        ]);
        let (base, srv) = serve_delayed_routes(routes).await;
        let mut h = spawn_live_desktop_harness(&format!("{base}/active")).await;

        let (m1, _) = h.client.recv_frame().await.expect("initial frame");
        tokio::time::sleep(Duration::from_millis(60)).await;

        let t0 = std::time::Instant::now();
        h.client
            .send_input(&ViewerInputEvent::PointerDown {
                x: 20,
                y: 20,
                button: 0,
            })
            .await
            .expect("down");
        let (m2, _) = tokio::time::timeout(Duration::from_millis(100), h.client.recv_frame())
            .await
            .expect("active-tab click blocked by slow 3s fetch (>100ms)")
            .expect("frame after active click");
        assert!(m2.frame_id > m1.frame_id);
        assert!(
            t0.elapsed() < Duration::from_millis(100),
            "click latency exceeded 100ms: {:?}",
            t0.elapsed()
        );

        h.ctrl_tx
            .send(ShellControlCommand::CreateTab {
                url: Some(format!("{base}/bg")),
            })
            .await
            .expect("create bg tab");
        let _ = h.client.recv_frame().await.expect("bg tab frame");
        tokio::time::sleep(Duration::from_millis(60)).await;
        h.ctrl_tx
            .send(ShellControlCommand::ActivateTab { tab_id: 1 })
            .await
            .expect("activate tab 1");
        let (m3, _) = h.client.recv_frame().await.expect("reactivated tab 1");

        let t1 = std::time::Instant::now();
        h.client
            .send_input(&ViewerInputEvent::PointerUp {
                x: 20,
                y: 20,
                button: 0,
            })
            .await
            .expect("up");
        let (m4, _) = tokio::time::timeout(Duration::from_millis(100), h.client.recv_frame())
            .await
            .expect("click blocked by background tab 3s fetch (>100ms)")
            .expect("frame after bg-fetch click");
        assert!(m4.frame_id > m3.frame_id);
        assert!(
            t1.elapsed() < Duration::from_millis(100),
            "click latency during bg fetch exceeded 100ms: {:?}",
            t1.elapsed()
        );

        let _ = h.shutdown_tx.send(true);
        drop(h.client);
        let _ = h.loop_task.await;
        srv.abort();
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn live_loop_fetch_then_set_timeout_runs_without_input() {
        let routes = Arc::new(vec![
            (
                "/chain",
                0,
                r#"<!doctype html><html><body style="margin:0;background:#fff"><div id="box" style="width:160px;height:120px;background:#111">init</div><script>fetch('/data').then(function(r){ return r.text(); }).then(function(txt){ setTimeout(function(){ var b = document.getElementById('box'); b.textContent = txt; b.style.background = '#09f'; }, 30); });</script></body></html>"#.to_owned(),
            ),
            ("/data", 20, r#"fetched-and-timed"#.to_owned()),
        ]);
        let (base, srv) = serve_delayed_routes(routes).await;
        let mut h = spawn_live_desktop_harness(&format!("{base}/chain")).await;

        let (m1, rgba1) = h.client.recv_frame().await.expect("initial frame");
        let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
        let mut saw_updated_pixels = false;
        while tokio::time::Instant::now() < deadline {
            let rem = deadline.saturating_duration_since(tokio::time::Instant::now());
            if let Ok(Ok((m, rgba))) = tokio::time::timeout(rem, h.client.recv_frame()).await
                && m.frame_id > m1.frame_id
                && rgba != rgba1
            {
                saw_updated_pixels = true;
                break;
            }
        }
        assert!(
            saw_updated_pixels,
            "fetch().then(() => setTimeout(...)) must deliver updated pixels without input"
        );

        let _ = h.shutdown_tx.send(true);
        drop(h.client);
        let _ = h.loop_task.await;
        srv.abort();
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn live_loop_set_interval_100ms_with_50ms_handler_runs_about_10_per_sec() {
        let routes = Arc::new(vec![(
            "/iv",
            0,
            r#"<!doctype html><html><body><div id="cnt">0</div><script>var n = 0; setInterval(function(){ n++; document.getElementById('cnt').textContent = String(n); }, 100);</script></body></html>"#.to_owned(),
        )]);
        let (base, srv) = serve_delayed_routes(routes).await;
        let mut h = spawn_live_desktop_harness(&format!("{base}/iv")).await;
        h.tick_handler_delay_ms
            .store(50, std::sync::atomic::Ordering::Release);

        let (_m1, _) = h.client.recv_frame().await.expect("initial frame");
        let deadline = tokio::time::Instant::now() + Duration::from_millis(1_050);
        let mut frames = 0usize;
        while tokio::time::Instant::now() < deadline {
            let rem = deadline.saturating_duration_since(tokio::time::Instant::now());
            if let Ok(Ok(_)) = tokio::time::timeout(rem, h.client.recv_frame()).await {
                frames += 1;
            }
        }
        assert!(
            (8..=12).contains(&frames),
            "100ms setInterval with 50ms handler should run ~10 times/sec, got {frames} frames"
        );

        let _ = h.shutdown_tx.send(true);
        drop(h.client);
        let _ = h.loop_task.await;
        srv.abort();
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn live_loop_failed_capture_does_not_end_session() {
        let routes = Arc::new(vec![(
            "/cap",
            0,
            r#"<!doctype html><html><body style="margin:0"><div style="width:160px;height:120px;background:#333" onclick="this.style.background='#0a0'">ok</div></body></html>"#.to_owned(),
        )]);
        let (base, srv) = serve_delayed_routes(routes).await;
        let mut h = spawn_live_desktop_harness(&format!("{base}/cap")).await;

        let (m1, _) = h.client.recv_frame().await.expect("initial frame");
        h.fail_next_capture
            .store(true, std::sync::atomic::Ordering::Release);
        h.client
            .send_input(&ViewerInputEvent::PointerDown {
                x: 20,
                y: 20,
                button: 0,
            })
            .await
            .expect("down");
        tokio::time::sleep(Duration::from_millis(60)).await;
        assert!(
            !h.loop_task.is_finished(),
            "failed capture must not end the desktop session"
        );

        h.client
            .send_input(&ViewerInputEvent::PointerUp {
                x: 20,
                y: 20,
                button: 0,
            })
            .await
            .expect("up");
        let (m2, _) = tokio::time::timeout(Duration::from_secs(2), h.client.recv_frame())
            .await
            .expect("session must still deliver frames after capture failure")
            .expect("recovered frame");
        assert!(m2.frame_id > m1.frame_id);

        let _ = h.shutdown_tx.send(true);
        drop(h.client);
        let _ = h.loop_task.await;
        srv.abort();
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn live_loop_raf_for_1s_with_acks_runs_50_to_65_callbacks() {
        let routes = Arc::new(vec![(
            "/raf",
            0,
            r#"<!doctype html><html><body><div id="n">0</div><script>
            var n = 0;
            function step() {
                n++;
                document.getElementById('n').textContent = String(n);
                requestAnimationFrame(step);
            }
            requestAnimationFrame(step);
            </script></body></html>"#
                .to_owned(),
        )]);
        let (base, srv) = serve_delayed_routes(routes).await;
        let mut h = spawn_live_desktop_harness(&format!("{base}/raf")).await;

        let _ = h.client.recv_frame().await.expect("initial frame");
        let end = tokio::time::Instant::now() + Duration::from_secs(1);
        while tokio::time::Instant::now() < end {
            let rem = end.saturating_duration_since(tokio::time::Instant::now());
            let _ = tokio::time::timeout(rem, h.client.recv_frame()).await;
        }
        let (_, fid, _) = active_tab_frame(&h._state).await.expect("active frame");
        let text = h
            ._state
            .adapter()
            .inner
            .query_selector_text(fid, "#n")
            .await
            .expect("query #n")
            .text
            .unwrap_or_default();
        let count: usize = text.trim().parse().expect("numeric #n");
        assert!(
            (50..=65).contains(&count),
            "rAF for 1s with AckFrame should run 50..=65 callbacks, got {count}"
        );

        let _ = h.shutdown_tx.send(true);
        drop(h.client);
        let _ = h.loop_task.await;
        srv.abort();
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn live_loop_set_timeout_200ms_during_raf_fires_within_300ms() {
        let routes = Arc::new(vec![(
            "/raftimer",
            0,
            r#"<!doctype html><html><body><div id="raf">0</div><div id="done">pending</div><script>
            var r = 0;
            function step() {
                r++;
                document.getElementById('raf').textContent = String(r);
                requestAnimationFrame(step);
            }
            requestAnimationFrame(step);
            setTimeout(function() {
                document.getElementById('done').textContent = 'fired';
            }, 200);
            </script></body></html>"#
                .to_owned(),
        )]);
        let (base, srv) = serve_delayed_routes(routes).await;
        let mut h = spawn_live_desktop_harness(&format!("{base}/raftimer")).await;

        let _ = h.client.recv_frame().await.expect("initial frame");
        let start = std::time::Instant::now();
        let (_, fid, _) = active_tab_frame(&h._state).await.expect("active frame");
        let mut fired_at = None;
        let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
        while tokio::time::Instant::now() < deadline {
            let _ = tokio::time::timeout(Duration::from_millis(50), h.client.recv_frame()).await;
            let text = h
                ._state
                .adapter()
                .inner
                .query_selector_text(fid, "#done")
                .await
                .expect("query #done")
                .text
                .unwrap_or_default();
            if text.trim() == "fired" {
                fired_at = Some(start.elapsed());
                break;
            }
        }
        let elapsed = fired_at.expect("200ms setTimeout during rAF must fire");
        assert!(
            elapsed <= Duration::from_millis(300),
            "200ms setTimeout during rAF must fire within 300ms, took {elapsed:?}"
        );

        let _ = h.shutdown_tx.send(true);
        drop(h.client);
        let _ = h.loop_task.await;
        srv.abort();
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn live_loop_set_timeout_200ms_during_pointer_move_every_5ms_fires_within_300ms() {
        let routes = Arc::new(vec![(
            "/pmove",
            0,
            r#"<!doctype html><html><body style="margin:0;background:#111"><div id="done">pending</div><script>
            setTimeout(function() {
                document.body.style.background = '#00aa00';
                document.getElementById('done').textContent = 'fired';
            }, 200);
            </script></body></html>"#
                .to_owned(),
        )]);
        let (base, srv) = serve_delayed_routes(routes).await;
        let mut h = spawn_live_desktop_harness(&format!("{base}/pmove")).await;

        let (_m1, rgba1) = h.client.recv_frame().await.expect("initial frame");
        let start = std::time::Instant::now();
        let mut x = 10u32;
        let mut fired_at = None;
        let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
        while tokio::time::Instant::now() < deadline {
            x = (x + 1) % 300;
            h.client
                .send_input(&ViewerInputEvent::PointerMove { x, y: 20 })
                .await
                .expect("pointer move");
            if let Ok(Ok((_m, rgba))) =
                tokio::time::timeout(Duration::from_millis(5), h.client.recv_frame()).await
                && rgba != rgba1
            {
                fired_at = Some(start.elapsed());
                break;
            }
        }
        let elapsed = fired_at.expect("200ms setTimeout during PointerMove stream must fire");
        assert!(
            elapsed <= Duration::from_millis(300),
            "200ms setTimeout during 5ms PointerMove must fire within 300ms, took {elapsed:?}"
        );

        let _ = h.shutdown_tx.send(true);
        drop(h.client);
        let _ = h.loop_task.await;
        srv.abort();
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn live_loop_two_fetches_fast_10ms_and_slow_3s_fast_runs_within_200ms() {
        let routes = Arc::new(vec![
            (
                "/page",
                0,
                r#"<!doctype html><html><body style="margin:0;background:#222"><div id="out">wait</div><script>
                setTimeout(function() {
                    fetch('/slow').then(function(r){ return r.text(); }).then(function(t){
                        document.getElementById('out').textContent = 'slow:' + t;
                    });
                    fetch('/fast').then(function(r){ return r.text(); }).then(function(t){
                        document.body.style.background = '#00bb00';
                        document.getElementById('out').textContent = t;
                    });
                }, 10);
                </script></body></html>"#
                    .to_owned(),
            ),
            ("/fast", 10, "FAST_OK".to_owned()),
            ("/slow", 3_000, "SLOW_OK".to_owned()),
        ]);
        let (base, srv) = serve_delayed_routes(routes).await;
        let mut h = spawn_live_desktop_harness(&format!("{base}/page")).await;

        let (_m1, rgba1) = h.client.recv_frame().await.expect("initial frame");
        let start = std::time::Instant::now();
        let mut fast_at = None;
        let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
        while tokio::time::Instant::now() < deadline {
            let rem = deadline.saturating_duration_since(tokio::time::Instant::now());
            match tokio::time::timeout(rem, h.client.recv_frame()).await {
                Ok(Ok((_m, rgba))) if rgba != rgba1 => {
                    fast_at = Some(start.elapsed());
                    break;
                }
                Ok(Ok(_)) => continue,
                _ => break,
            }
        }
        let (_, fid, _) = active_tab_frame(&h._state).await.expect("active frame");
        let text = h
            ._state
            .adapter()
            .inner
            .query_selector_text(fid, "#out")
            .await
            .expect("query #out")
            .text
            .unwrap_or_default();
        let ticks = h.tick_count.load(std::sync::atomic::Ordering::Relaxed);
        let elapsed = fast_at.unwrap_or_else(|| {
            panic!("fast fetch must update frame (ticks={ticks}, #out={text:?})")
        });
        assert!(
            elapsed <= Duration::from_millis(200),
            "10ms fetch must run callback within 200ms despite 3s sibling fetch, took {elapsed:?}"
        );
        assert_eq!(text.trim(), "FAST_OK");

        let _ = h.shutdown_tx.send(true);
        drop(h.client);
        let _ = h.loop_task.await;
        srv.abort();
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn live_loop_link_click_to_3s_server_keeps_close_tab_and_input_responsive() {
        let routes = Arc::new(vec![
            (
                "/tab1",
                0,
                r#"<!doctype html><html><body style="margin:0"><a href="/slow" style="display:block;width:320px;height:200px;background:#333">go</a></body></html>"#
                    .to_owned(),
            ),
            (
                "/tab2",
                0,
                r#"<!doctype html><html><body style="margin:0"><div style="width:320px;height:200px;background:#222" onclick="this.style.background='#00cc00'">btn</div></body></html>"#
                    .to_owned(),
            ),
            (
                "/slow",
                3_000,
                r#"<!doctype html><html><body>slow destination</body></html>"#.to_owned(),
            ),
        ]);
        let (base, srv) = serve_delayed_routes(routes).await;
        let mut h = spawn_live_desktop_harness(&format!("{base}/tab1")).await;
        let _ = h.client.recv_frame().await.expect("initial tab1 frame");
        let tab1_id = h._state.active_tab_id(DESKTOP_WINDOW_ID).expect("tab1");

        // Open a second tab so closing tab1 switches cleanly to tab2.
        h.ctrl_tx
            .send(ShellControlCommand::CreateTab {
                url: Some(format!("{base}/tab2")),
            })
            .await
            .expect("create tab2");
        let _ = tokio::time::timeout(Duration::from_secs(2), h.client.recv_frame())
            .await
            .expect("tab2 frame")
            .expect("frame ok");
        // Switch back to tab1.
        h.ctrl_tx
            .send(ShellControlCommand::ActivateTab { tab_id: tab1_id })
            .await
            .expect("activate tab1");
        let _ = tokio::time::timeout(Duration::from_secs(2), h.client.recv_frame())
            .await
            .expect("tab1 active frame")
            .expect("frame ok");

        // Click the link to the 3s slow server on tab1.
        h.client.click_at(20, 20).await.expect("click link");
        tokio::time::sleep(Duration::from_millis(50)).await;

        // While /slow is waiting 3s, close tab1 and verify it completes immediately.
        let t_close = std::time::Instant::now();
        h.ctrl_tx
            .send(ShellControlCommand::CloseTab { tab_id: tab1_id })
            .await
            .expect("close tab1");
        let (_m_tab2, rgba_tab2) =
            tokio::time::timeout(Duration::from_millis(300), h.client.recv_frame())
                .await
                .expect("CloseTab during 3s link navigation must not block")
                .expect("tab2 frame");
        assert!(
            t_close.elapsed() <= Duration::from_millis(250),
            "CloseTab took {:?}",
            t_close.elapsed()
        );

        // Input on the remaining active tab2 must also be handled immediately.
        let t_click = std::time::Instant::now();
        h.client.click_at(20, 20).await.expect("click tab2");
        let mut clicked = false;
        while t_click.elapsed() < Duration::from_millis(250) {
            let rem = Duration::from_millis(250).saturating_sub(t_click.elapsed());
            if let Ok(Ok((_m, rgba))) = tokio::time::timeout(rem, h.client.recv_frame()).await
                && rgba != rgba_tab2
            {
                clicked = true;
                break;
            }
        }
        assert!(
            clicked,
            "click on tab2 during slow link navigation must complete within 250ms"
        );

        let _ = h.shutdown_tx.send(true);
        drop(h.client);
        let _ = h.loop_task.await;
        srv.abort();
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn live_loop_one_failed_tick_later_timer_still_runs_without_input() {
        let routes = Arc::new(vec![(
            "/retry",
            0,
            r#"<!doctype html><html><body style="margin:0;background:#111"><div id="msg">before</div><script>
            setTimeout(function() {
                document.body.style.background = '#00bb00';
                document.getElementById('msg').textContent = 'after';
            }, 120);
            </script></body></html>"#
                .to_owned(),
        )]);
        let (base, srv) = serve_delayed_routes(routes).await;
        let mut h = spawn_live_desktop_harness(&format!("{base}/retry")).await;

        let (_m1, rgba1) = h.client.recv_frame().await.expect("initial frame");
        // Inject one tick failure right after load; no input will be sent.
        h.fail_next_ticks
            .store(1, std::sync::atomic::Ordering::Release);

        // Retry runs after 1s without input and fires the 120ms timer.
        let mut updated = false;
        let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
        while tokio::time::Instant::now() < deadline {
            let rem = deadline.saturating_duration_since(tokio::time::Instant::now());
            if let Ok(Ok((_m, rgba))) = tokio::time::timeout(rem, h.client.recv_frame()).await
                && rgba != rgba1
            {
                updated = true;
                break;
            }
        }
        assert!(
            updated,
            "after a single failed tick, a later timer must still run via 1s retry without input"
        );

        let _ = h.shutdown_tx.send(true);
        drop(h.client);
        let _ = h.loop_task.await;
        srv.abort();
    }
}
