//! Live desktop shell launcher pairing an optional host sideband with `axp-browser-shell`.

use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::Duration;

use axp_browser_engine_core::CoreRenderer;
use axp_browser_host::{
    ActorContext, BrowserServerState, EngineAdapter, ExecOptions, LiveTabScheduler,
    SocketPairAdapter, TabFrameUpdate,
};
use axp_browser_ipc::FramedTransport;
use axp_browser_present::{ViewerInputEvent, validate_canvas_budget};
use axp_browser_proto::{ControlPrivilege, ShellControlCommand, WELCOME_URL};
use axp_browser_shell::{ShellLaunchConfig, run_desktop_shell};

use crate::desktop_control::{
    DesktopControlCtx, handle_desktop_control, handle_viewer_input, send_captured_frame,
};
use crate::desktop_downloads::{self, DesktopDownloads};
use crate::desktop_settings::DesktopControlState;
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
    allow_degraded_sandbox: bool,
) -> ExitCode {
    crate::panic_hook::install_host_panic_hook(crate::panic_hook::default_crashes_dir(None));
    let target_url = url.unwrap_or_else(|| WELCOME_URL.to_owned());
    run_desktop_with_transport(
        profile,
        target_url,
        width,
        height,
        allow_loopback,
        allow_degraded_sandbox,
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
    allow_degraded_sandbox: bool,
    transport: DesktopTransportConfig,
) -> ExitCode {
    let _ = axp_browser_ipc::set_current_process_app_user_model_id("org.mlrust.browsr");
    if let Err(err) = validate_canvas_budget(width, height) {
        eprintln!("axp-browser desktop: {err}");
        return ExitCode::from(2);
    }

    let (data_dir, _) = desktop_downloads::load_desktop_profile_and_settings(&profile);
    let initial_handoff_url = (target_url != WELCOME_URL).then_some(target_url.as_str());
    let (_instance_guard, url_dispatcher) =
        match crate::desktop_handoff::init_single_instance_and_macos_events(
            &profile,
            data_dir.as_deref(),
            initial_handoff_url,
        ) {
            Ok(crate::desktop_handoff::DesktopInstanceState::HandedOff) => {
                return ExitCode::SUCCESS;
            }
            Ok(crate::desktop_handoff::DesktopInstanceState::Primary { _guard, dispatcher }) => {
                (Some(_guard), Some(dispatcher))
            }
            Err(err) => {
                eprintln!("axp-browser desktop: single-instance init warning: {err}");
                (None, None)
            }
        };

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
                allow_degraded_sandbox,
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
    if let Some(dispatcher) = url_dispatcher {
        dispatcher.arm(&endpoints);
    }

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
        data_dir,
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
    allow_degraded_sandbox: bool,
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
        allow_degraded_sandbox,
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
                        | ShellControlCommand::SetDevToolsOpen { .. }
                        | ShellControlCommand::AgentControl { .. }
                        | ShellControlCommand::SettingsUpdate { .. }
                        | ShellControlCommand::SyncConfigure { .. }
                        | ShellControlCommand::SyncTrigger
                        | ShellControlCommand::ExtensionSetEnabled { .. }
                        | ShellControlCommand::SetZoom { .. }
                        | ShellControlCommand::ToggleSplitPane { .. } => ctrl_tx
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
    allow_degraded_sandbox: bool,
) -> Result<DesktopSessionInit, String> {
    let (profile_dir, settings) = desktop_downloads::load_desktop_profile_and_settings(profile_id);
    let (cookie_jar, web_storage) =
        desktop_downloads::open_desktop_cookie_and_storage(profile_dir.as_deref(), profile_id);
    let (host_tx, renderer_tx) = FramedTransport::pair().map_err(|err| err.to_string())?;
    let mut renderer = CoreRenderer::new();
    let mut renderer_task = tokio::spawn(async move {
        let _ = renderer.serve_loop(renderer_tx, DESKTOP_BUILD_ID).await;
    });

    let adapter_res = SocketPairAdapter::connect_with_cookie_jar_and_options(
        host_tx,
        DESKTOP_BUILD_ID,
        allow_loopback,
        Arc::clone(&cookie_jar),
        None,
        false,
    )
    .await;
    let adapter = match adapter_res {
        Ok(a) => {
            let mut a = a.with_profile_id(profile_id);
            if let Some(storage) = web_storage.clone() {
                a = a.with_web_storage(storage);
            }
            #[cfg(unix)]
            let a = {
                let bridge = crate::oopif_setup::default_oopif_bridge(
                    profile_id,
                    cookie_jar,
                    web_storage,
                    allow_loopback,
                    allow_degraded_sandbox,
                    None,
                    false,
                );
                a.with_oopif_bridge(bridge)
            };
            Arc::new(a)
        }
        Err(err) => {
            shutdown_renderer(&mut renderer_task).await;
            return Err(err.to_string());
        }
    };
    let (event_tx, event_rx) = tokio::sync::mpsc::channel(64);
    let options = desktop_downloads::build_desktop_options(
        profile_dir.as_deref(),
        profile_id,
        allow_loopback,
        &event_tx,
    );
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
    let downloads = match desktop_downloads::create_host_backed_downloads_with_events(
        state.download_manager(),
        allow_loopback,
        event_tx,
        event_rx,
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
    allow_degraded_sandbox: bool,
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
        allow_degraded_sandbox,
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
    let mut control_state = DesktopControlState::from_host_state(state, profile_dir);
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
                Some(ev) => forward_download_event(&mut server, state, &control_state, ev).await?,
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
                        control_state: &mut control_state,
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

async fn forward_download_event<A: EngineAdapter + 'static>(
    server: &mut DesktopSidebandSession,
    state: &Arc<BrowserServerState<A>>,
    control_state: &DesktopControlState,
    event: axp_browser_proto::HostEvent,
) -> Result<(), String> {
    let event = match event {
        axp_browser_proto::HostEvent::StateChanged { uri, revision } => {
            if uri == "state://browser/settings" {
                let payload_json = control_state.settings_snapshot_json(state);
                axp_browser_proto::state_snapshot_bounded(uri, revision, payload_json)
            } else {
                match state.build_state_snapshot(&uri).await {
                    Some(payload_json) => {
                        axp_browser_proto::state_snapshot_bounded(uri, revision, payload_json)
                    }
                    None => axp_browser_proto::HostEvent::StateChanged { uri, revision },
                }
            }
        }
        other => other,
    };
    server
        .send_event(&event)
        .await
        .map_err(|err| format!("send event failed: {err}"))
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
    use axp_browser_host::BrowserServerOptions;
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

    async fn recv_next_tcp_frame(
        client: &mut TcpSidebandClient,
        context: &str,
    ) -> (axp_browser_present::SidebandFrameMeta, Vec<u8>) {
        let mut skipped_events = Vec::new();
        let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
        loop {
            let packet = tokio::time::timeout_at(deadline, client.recv_packet())
                .await
                .unwrap_or_else(|_| {
                    panic!(
                        "{context}: timed out after 10s waiting for frame (skipped events: {skipped_events:?})"
                    )
                })
                .expect(context);
            match packet {
                axp_browser_present::TcpSidebandPacket::Frame(meta, rgba) => {
                    return (meta, rgba);
                }
                axp_browser_present::TcpSidebandPacket::Event(ev) => {
                    skipped_events.push(format!("{ev:?}"));
                }
            }
        }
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
                false,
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
        let (meta1, _rgba1) = recv_next_tcp_frame(&mut client, "initial frame").await;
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
        let (meta_dt, _) = recv_next_tcp_frame(&mut client, "frame after open devtools").await;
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
        let (meta2, _rgba2) = recv_next_tcp_frame(&mut client, "frame after navigate").await;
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
    async fn recv_next_unix_frame(
        client: &mut axp_browser_present::SidebandClient,
        context: &str,
    ) -> (axp_browser_present::SidebandFrameMeta, std::os::fd::OwnedFd) {
        let mut skipped_events = Vec::new();
        let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
        loop {
            let packet = tokio::time::timeout_at(deadline, client.recv_packet())
                .await
                .unwrap_or_else(|_| {
                    panic!(
                        "{context}: timed out after 10s waiting for frame (skipped events: {skipped_events:?})"
                    )
                })
                .expect(context);
            match packet {
                axp_browser_present::SidebandReceivedPacket::Frame(meta, fd) => {
                    return (meta, fd);
                }
                axp_browser_present::SidebandReceivedPacket::Event(ev) => {
                    skipped_events.push(format!("{ev:?}"));
                }
            }
        }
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
            let (meta, _) = recv_next_unix_frame(client, "frame after control").await;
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
                false,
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
        let (meta1, _rgba1) = recv_next_unix_frame(&mut client, "initial frame").await;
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
        let (meta2, _) = recv_next_unix_frame(&mut client, "frame after down").await;
        assert!(meta2.frame_id > meta1.frame_id);

        client
            .send_input(&ViewerInputEvent::PointerUp {
                x: 20,
                y: 20,
                button: 0,
            })
            .await
            .expect("pointer up");
        let (meta3, _) = recv_next_unix_frame(&mut client, "frame after link click").await;
        assert!(meta3.frame_id > meta2.frame_id);

        client
            .send_input(&ViewerInputEvent::Wheel { dx: 0.0, dy: 80.0 })
            .await
            .expect("wheel");
        let (meta4, _) = recv_next_unix_frame(&mut client, "frame after wheel").await;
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
        nav_commit_delay_ms: Arc<std::sync::atomic::AtomicU64>,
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
        async fn navigate_cancellable_in_profile(
            &self,
            tab_id: u64,
            frame_id: u64,
            profile_id: &str,
            url: &str,
            cancel: tokio::sync::watch::Receiver<bool>,
        ) -> Result<Option<axp_browser_host::NavigatedState>, axp_browser_host::HostError> {
            let res = axp_browser_host::EngineAdapter::navigate_cancellable_in_profile(
                &self.inner,
                tab_id,
                frame_id,
                profile_id,
                url,
                cancel,
            )
            .await?;
            if res.is_some() {
                let delay = self
                    .nav_commit_delay_ms
                    .load(std::sync::atomic::Ordering::Relaxed);
                if delay > 0 {
                    tokio::time::sleep(Duration::from_millis(delay)).await;
                }
            }
            Ok(res)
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
        nav_commit_delay_ms: Arc<std::sync::atomic::AtomicU64>,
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
        let nav_commit_delay_ms = Arc::new(std::sync::atomic::AtomicU64::new(0));
        let adapter = Arc::new(CountingAdapter {
            inner,
            tick_count: Arc::clone(&tick_count),
            capture_count: Arc::clone(&capture_count),
            fail_next_capture: Arc::clone(&fail_next_capture),
            fail_next_ticks: Arc::clone(&fail_next_ticks),
            tick_handler_delay_ms: Arc::clone(&tick_handler_delay_ms),
            nav_commit_delay_ms: Arc::clone(&nav_commit_delay_ms),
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
            nav_commit_delay_ms,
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

    fn fetch_test_page_html(path: &str) -> Option<&'static str> {
        match path {
            "/f.html" => Some(
                r#"<!doctype html><html><body><script>
var o=[]; function g(n,p){ return p.then(function(r){return r.text()}).then(function(t){o.push(n+"="+t)},function(e){o.push(n+" ERR "+e)}); }
setTimeout(function(){
 Promise.all([ g("same1",fetch("/p",{method:"POST",body:"x"})), g("same2",fetch("/p",{method:"POST",body:"x"})) ])
 .then(function(){ return g("again",fetch("/p",{method:"POST",body:"x"})); })
 .then(function(){ return g("poll1",fetch("/g")); }).then(function(){ return g("poll2",fetch("/g")); }).then(function(){ return g("nostore",fetch("/g",{cache:"no-store"})); })
 .then(function(){ return new Promise(function(r){ var x=new XMLHttpRequest(); x.open("GET","/g"); x.onload=function(){o.push("xhr="+x.responseText); r();}; x.onerror=r; x.send(); }); })
 .then(function(){ return g("log",fetch("/log")); }).then(function(){ var d=document.createElement("div"); d.id="done"; d.textContent=o.join(" ; "); document.body.appendChild(d); });
},20);
</script></body></html>"#,
            ),
            "/cache.html" => Some(
                r#"<!doctype html><html><body><script>
setTimeout(function(){
  fetch("/cached").then(function(r){return r.text()}).then(function(a){
    return fetch("/cached").then(function(r){return r.text()}).then(function(b){
      return fetch("/cached",{cache:"no-store"}).then(function(r){return r.text()}).then(function(c){
        var d=document.createElement("div"); d.id="done"; d.textContent=a+"|"+b+"|"+c; document.body.appendChild(d);
      });
    });
  });
},20);
</script></body></html>"#,
            ),
            "/worker.html" => Some(
                r#"<!doctype html><html><body><script>
setTimeout(function(){
  var code = 'fetch("/wapi",{method:"POST",body:"w1"}).then(function(r){return r.text()}).then(function(a){ return fetch("/wapi",{method:"POST",body:"w1"}).then(function(r){return r.text()}).then(function(b){ postMessage(a+"|"+b); }); });';
  var w = new Worker(URL.createObjectURL(new Blob([code])));
  w.onmessage = function(e){ var d=document.createElement("div"); d.id="done"; d.textContent=e.data; document.body.appendChild(d); };
  w.onerror = function(e){ var d=document.createElement("div"); d.id="done"; d.textContent="WERR:"+(e && e.message); document.body.appendChild(d); };
},20);
</script></body></html>"#,
            ),
            _ => None,
        }
    }

    async fn spawn_fetch_test_server() -> (
        String,
        Arc<std::sync::Mutex<Vec<String>>>,
        tokio::task::JoinHandle<()>,
    ) {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind");
        let addr = listener.local_addr().expect("addr");
        let hits = Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
        let hits_ret = Arc::clone(&hits);
        let task = tokio::spawn(async move {
            loop {
                let Ok((mut s, _)) = listener.accept().await else {
                    break;
                };
                let hits = Arc::clone(&hits);
                tokio::spawn(async move {
                    let mut buf = [0u8; 4096];
                    let n = s.read(&mut buf).await.unwrap_or(0);
                    let req = String::from_utf8_lossy(&buf[..n]);
                    let mut parts = req.lines().next().unwrap_or("").split_whitespace();
                    let method = parts.next().unwrap_or("GET");
                    let path = parts.next().unwrap_or("/");
                    let body = req.split_once("\r\n\r\n").map_or("", |(_, b)| b);
                    let (status, extra_hdr, resp_body) = if method == "GET"
                        && let Some(html) = fetch_test_page_html(path)
                    {
                        ("200 OK", "Content-Type: text/html\r\n", html.to_owned())
                    } else {
                        match (method, path) {
                            ("GET", "/log") => (
                                "200 OK",
                                "Content-Type: text/plain\r\n",
                                hits.lock().expect("lock").join("|"),
                            ),
                            ("GET", "/cached") => {
                                let mut g = hits.lock().expect("lock");
                                g.push("GET /cached".to_owned());
                                (
                                    "200 OK",
                                    "Content-Type: text/plain\r\nCache-Control: max-age=60\r\n",
                                    format!("C{}", g.len()),
                                )
                            }
                            ("GET", "/g") => {
                                let n = {
                                    let mut g = hits.lock().expect("lock");
                                    g.push("GET /g".to_owned());
                                    g.len()
                                };
                                tokio::time::sleep(Duration::from_millis(15)).await;
                                ("200 OK", "Content-Type: text/plain\r\n", format!("G{n}"))
                            }
                            ("POST", "/p") => {
                                hits.lock().expect("lock").push(format!("POST /p {body}"));
                                tokio::time::sleep(Duration::from_millis(15)).await;
                                (
                                    "200 OK",
                                    "Content-Type: text/plain\r\n",
                                    format!("echo:{body}"),
                                )
                            }
                            ("POST", "/wapi") => {
                                let mut g = hits.lock().expect("lock");
                                g.push(format!("POST /wapi {body}"));
                                (
                                    "200 OK",
                                    "Content-Type: text/plain\r\n",
                                    format!("W{}:{body}", g.len()),
                                )
                            }
                            _ => (
                                "404 Not Found",
                                "Content-Type: text/plain\r\n",
                                "404".to_owned(),
                            ),
                        }
                    };
                    let resp = format!(
                        "HTTP/1.1 {status}\r\n{extra_hdr}Content-Length: {}\r\nConnection: close\r\n\r\n{}",
                        resp_body.len(),
                        resp_body
                    );
                    let _ = s.write_all(resp.as_bytes()).await;
                });
            }
        });
        (format!("http://127.0.0.1:{}", addr.port()), hits_ret, task)
    }

    async fn run_live_loop_until_done(url: &str) -> String {
        let mut h = spawn_live_desktop_harness(url).await;
        let _ = h.client.recv_frame().await.expect("initial frame");
        let (_, fid, _) = active_tab_frame(&h._state).await.expect("active frame");
        let deadline = tokio::time::Instant::now() + Duration::from_secs(6);
        let mut result = None;
        while tokio::time::Instant::now() < deadline {
            let _ = tokio::time::timeout(Duration::from_millis(40), h.client.recv_frame()).await;
            let q = h
                ._state
                .adapter()
                .inner
                .query_selector_text(fid, "#done")
                .await
                .expect("query #done");
            if q.found {
                result = q.text;
                break;
            }
        }
        let err = h
            ._state
            .adapter()
            .inner
            .tick_frame(fid, 0)
            .await
            .ok()
            .and_then(|t| t.last_script_error);
        let _ = h.shutdown_tx.send(true);
        drop(h.client);
        let _ = h.loop_task.await;
        result.unwrap_or_else(|| {
            panic!("#done must appear in live loop for {url} (last_script_error={err:?})")
        })
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn fetch_request_id_http_cache_xhr_and_worker_through_live_loop() {
        let (base, hits, srv) = spawn_fetch_test_server().await;

        // 1. Identical POSTs (concurrent + sequential), GET polling, no-store, XHR
        let f_out = run_live_loop_until_done(&format!("{base}/f.html")).await;
        assert!(
            f_out.contains("log=POST /p x|POST /p x|POST /p x|GET /g|GET /g|GET /g|GET /g"),
            "f.html must record 3 POST and 4 GET requests, got: {f_out}"
        );
        assert!(f_out.contains("xhr=G7"), "XHR must get fresh G7: {f_out}");

        // 2. Cache-Control: max-age=60 reuse + no-store bypass
        let _ = run_live_loop_until_done(&format!("{base}/cache.html")).await;
        let c_out = run_live_loop_until_done(&format!("{base}/cache.html")).await;
        let parts: Vec<&str> = c_out.split('|').collect();
        assert_eq!(parts.len(), 3, "cache.html output: {c_out}");
        assert_eq!(
            parts[0], parts[1],
            "max-age=60 GET must reuse cached answer: {c_out}"
        );
        assert_ne!(
            parts[1], parts[2],
            "no-store GET must bypass cache: {c_out}"
        );

        // 3. Worker fetch() with identical POSTs sends two distinct requests
        hits.lock().expect("lock").clear();
        let w_out = run_live_loop_until_done(&format!("{base}/worker.html")).await;
        let w_hits = hits.lock().expect("lock").clone();
        assert_eq!(w_hits, vec!["POST /wapi w1", "POST /wapi w1"]);
        let w_parts: Vec<&str> = w_out.split('|').collect();
        assert_eq!(w_parts.len(), 2, "worker.html output: {w_out}");
        assert_ne!(
            w_parts[0], w_parts[1],
            "worker identical POSTs must not reuse answers: {w_out}"
        );

        srv.abort();
    }

    async fn run_bench_url_until_done(url: String) -> String {
        let rep = crate::bench_url::bench_url_async(crate::bench_url::BenchUrlOptions {
            url,
            click: None,
            wait_for: Some("#done".to_owned()),
            numeric: false,
            timeout_secs: 6,
            allow_loopback: true,
            allow_degraded_sandbox: false,
            proxy: None,
            browser_headers: false,
            #[cfg(feature = "bench-cpu-clock")]
            cpu_clock: false,
        })
        .await
        .expect("bench_url_async");
        assert_eq!(rep.status, "ok", "bench_url failed: {rep:?}");
        rep.result.expect("#done result")
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn fetch_request_id_http_cache_xhr_and_worker_through_bench_url() {
        let (base, hits, srv) = spawn_fetch_test_server().await;

        let f_out = run_bench_url_until_done(format!("{base}/f.html")).await;
        assert!(
            f_out.contains("log=POST /p x|POST /p x|POST /p x|GET /g|GET /g|GET /g|GET /g"),
            "bench-url f.html must record 3 POST and 4 GET requests, got: {f_out}"
        );
        assert!(
            f_out.contains("xhr=G7"),
            "bench-url XHR must get G7: {f_out}"
        );

        let c_out = run_bench_url_until_done(format!("{base}/cache.html")).await;
        let c_parts: Vec<&str> = c_out.split('|').collect();
        assert_eq!(c_parts.len(), 3, "bench-url cache.html output: {c_out}");
        assert_eq!(
            c_parts[0], c_parts[1],
            "bench-url max-age=60 reuse: {c_out}"
        );
        assert_ne!(c_parts[1], c_parts[2], "bench-url no-store bypass: {c_out}");

        hits.lock().expect("lock").clear();
        let w_out = run_bench_url_until_done(format!("{base}/worker.html")).await;
        let w_hits = hits.lock().expect("lock").clone();
        assert_eq!(w_hits, vec!["POST /wapi w1", "POST /wapi w1"]);
        let w_parts: Vec<&str> = w_out.split('|').collect();
        assert_eq!(w_parts.len(), 2, "bench-url worker.html output: {w_out}");
        assert_ne!(w_parts[0], w_parts[1], "bench-url worker POSTs: {w_out}");

        srv.abort();
    }

    async fn spawn_nav_cancel_server() -> (String, tokio::task::JoinHandle<()>) {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind");
        let addr = listener.local_addr().expect("addr");
        let srv = tokio::spawn(async move {
            loop {
                let Ok((mut s, _)) = listener.accept().await else {
                    break;
                };
                tokio::spawn(async move {
                    let mut buf = [0u8; 2048];
                    let n = s.read(&mut buf).await.unwrap_or(0);
                    let req = String::from_utf8_lossy(&buf[..n]);
                    let path = req
                        .lines()
                        .next()
                        .and_then(|l| l.split_whitespace().nth(1))
                        .unwrap_or("/");
                    let (status, delay_ms, body) = match path {
                        "/start" => (
                            "200 OK",
                            0,
                            "<html><body><div id='p'>START</div></body></html>",
                        ),
                        "/slow1" => (
                            "200 OK",
                            2_000,
                            "<html><body><div id='p'>SLOW1</div></body></html>",
                        ),
                        "/fast1" => (
                            "200 OK",
                            0,
                            "<html><body><div id='p'>FAST1</div></body></html>",
                        ),
                        "/fail500" => ("500 Internal Server Error", 0, "boom"),
                        _ => ("404 Not Found", 0, "404"),
                    };
                    if delay_ms > 0 {
                        tokio::time::sleep(Duration::from_millis(delay_ms)).await;
                    }
                    let resp = format!(
                        "HTTP/1.1 {status}\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    );
                    let _ = s.write_all(resp.as_bytes()).await;
                });
            }
        });
        (format!("http://127.0.0.1:{}", addr.port()), srv)
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn nav_cancel_replaced_during_network_and_commit_when_second_fails() {
        let (base, srv) = spawn_nav_cancel_server().await;

        let mut h = spawn_live_desktop_harness(&format!("{base}/start")).await;
        let _ = h.client.recv_frame().await.expect("start frame");
        let tab_id = h._state.active_tab_id(DESKTOP_WINDOW_ID).expect("tab");

        // Case 1: Replaced during network fetch; second navigation fails (500).
        h.ctrl_tx
            .send(ShellControlCommand::Navigate {
                tab_id,
                url: format!("{base}/slow1"),
            })
            .await
            .expect("nav slow1");
        tokio::time::sleep(Duration::from_millis(50)).await;
        h.ctrl_tx
            .send(ShellControlCommand::Navigate {
                tab_id,
                url: format!("{base}/fail500"),
            })
            .await
            .expect("nav fail500");
        tokio::time::sleep(Duration::from_millis(200)).await;
        let tab = h._state.get_tab(tab_id).await.expect("tab");
        assert!(
            tab.url.ends_with("/start"),
            "tab must remain on /start: {}",
            tab.url
        );
        let dom_p = h
            ._state
            .adapter()
            .inner
            .query_selector_text(tab.root_frame_id, "#p")
            .await
            .expect("query #p")
            .text
            .unwrap_or_default();
        assert_eq!(dom_p.trim(), "START", "renderer must remain on START");

        // Case 2: Replaced after network fetch during IPC/host commit; second fails (500).
        h.nav_commit_delay_ms
            .store(150, std::sync::atomic::Ordering::Release);
        h.ctrl_tx
            .send(ShellControlCommand::Navigate {
                tab_id,
                url: format!("{base}/fast1"),
            })
            .await
            .expect("nav fast1");
        tokio::time::sleep(Duration::from_millis(40)).await;
        h.ctrl_tx
            .send(ShellControlCommand::Navigate {
                tab_id,
                url: format!("{base}/fail500"),
            })
            .await
            .expect("nav fail500 during commit");
        // /fast1 must finish IPC + host commit atomically and deliver its frame.
        let _ = tokio::time::timeout(Duration::from_secs(2), h.client.recv_frame())
            .await
            .expect("committed /fast1 frame")
            .expect("frame ok");
        let tab2 = h._state.get_tab(tab_id).await.expect("tab2");
        assert!(
            tab2.url.ends_with("/fast1"),
            "tab must match /fast1: {}",
            tab2.url
        );
        let dom_p2 = h
            ._state
            .adapter()
            .inner
            .query_selector_text(tab2.root_frame_id, "#p")
            .await
            .expect("query #p")
            .text
            .unwrap_or_default();
        assert_eq!(dom_p2.trim(), "FAST1", "renderer must match FAST1");

        let _ = h.shutdown_tx.send(true);
        drop(h.client);
        let _ = h.loop_task.await;
        srv.abort();
    }

    #[allow(clippy::too_many_arguments)]
    fn cache_test_route_response(
        path: &str,
        raw_path: &str,
        port: u16,
        p1: u16,
        p2: u16,
        cookie: &str,
        inm: &str,
        hits: &std::sync::Mutex<Vec<String>>,
        seq: &std::sync::atomic::AtomicUsize,
    ) -> (&'static str, &'static str, String, String) {
        use std::sync::atomic::Ordering;
        match path {
            "/p_300.html" => (
                "200 OK",
                "text/html",
                String::new(),
                r#"<!doctype html><body><script>setTimeout(function(){var a=[],ok=0;function fin(m){if(fin.d)return;fin.d=1;var p=document.createElement('div');p.id='done';p.textContent=m+ok+' of 300';document.body.appendChild(p);}for(var i=0;i<300;i++)a.push(fetch('/par?'+i).then(function(r){return r.text();}).then(function(){ok++;}));Promise.all(a).then(function(){fin('all ');});setTimeout(function(){fin('LOST, got ');},4000);},20);</script></body>"#.to_owned(),
            ),
            "/g_small.html" => (
                "200 OK",
                "text/html",
                String::new(),
                r#"<!doctype html><body><script>var n=0,i=0;function go(){if(i>=150){var p=document.createElement('div');p.id='done';p.textContent='bytes '+n;document.body.appendChild(p);return;}fetch('/g1?'+i++).then(function(r){return r.text();}).then(function(t){n+=t.length;setTimeout(go,0);});}setTimeout(go,20);</script></body>"#.to_owned(),
            ),
            "/s_then.html" => (
                "200 OK",
                "text/html",
                String::new(),
                r#"<!doctype html><body><script>var out=[];fetch('/s1').then(function(r){return r.text();}).then(function(t){out.push(t);return fetch('/s2');}).then(function(r){return r.text();}).then(function(t){out.push(t);var p=document.createElement('div');p.id='done';p.textContent=out.join('|');document.body.appendChild(p);});</script></body>"#.to_owned(),
            ),
            "/n_load.html" => (
                "200 OK",
                "text/html",
                String::new(),
                r#"<!doctype html><body><script>fetch('/n1').then(function(r){return r.text();}).then(function(){location.href='/x_done.html';});</script></body>"#.to_owned(),
            ),
            "/x_done.html" => (
                "200 OK",
                "text/html",
                String::new(),
                r#"<!doctype html><body><div id="done">navigated</div></body>"#.to_owned(),
            ),
            "/s_xhr.html" => (
                "200 OK",
                "text/html",
                String::new(),
                r#"<!doctype html><body><script>var out=[];function x(u,f){var q=new XMLHttpRequest();q.onload=function(){out.push(q.responseText);f();};q.open('GET',u);q.send();}x('/x1',function(){x('/x2',function(){var p=document.createElement('div');p.id='done';p.textContent=out.join('|');document.body.appendChild(p);});});</script></body>"#.to_owned(),
            ),
            "/s_script.html" => (
                "200 OK",
                "text/html",
                String::new(),
                r#"<!doctype html><body><script>var out=[];fetch('/c1').then(function(r){return r.text();}).then(function(t){out.push(t);var s=document.createElement('script');s.src='/dyn.js?1';s.onload=s.onerror=function(){out.push('script');var p=document.createElement('div');p.id='done';p.textContent=out.join('|');document.body.appendChild(p);};document.body.appendChild(s);});</script></body>"#.to_owned(),
            ),
            "/err.html" => (
                "200 OK",
                "text/html",
                String::new(),
                r#"<!doctype html><body><script>var out=[];function fin(){if(out.length<2)return;var p=document.createElement('div');p.id='done';p.textContent=out.sort().join('|');document.body.appendChild(p);}fetch('file:///etc/passwd').then(function(){out.push('f:ok');fin();},function(){out.push('f:err');fin();});var q=new XMLHttpRequest();q.onerror=function(){out.push('x:err');fin();};q.onload=function(){out.push('x:ok');fin();};q.open('GET','file:///etc/passwd');q.send();</script></body>"#.to_owned(),
            ),
            "/frame.html" => (
                "200 OK",
                "text/html",
                String::new(),
                format!(
                    r#"<!doctype html><script>fetch('http://127.0.0.1:{p2}/only-a').then(function(r){{return r.text();}}).then(function(t){{parent.postMessage(location.origin+' READ '+t,'*');}},function(){{parent.postMessage(location.origin+' blocked','*');}});</script>"#
                ),
            ),
            "/cache_all.html" => (
                "200 OK",
                "text/html",
                String::new(),
                format!(
                    r#"<!doctype html><body><script>var out=[],B='http://127.0.0.1:{p2}';async function g(n,u,o){{var r;try{{var x=await fetch(u,o);r=x.status+':'+(await x.text());}}catch(e){{r='ERR';}}out.push(n+'='+r);}}(async function(){{await g('ec1',B+'/etag-cors');await g('ec2',B+'/etag-cors');await g('e1','/etag');await g('e2','/etag');await g('own','/etag',{{headers:{{'If-None-Match':'"e1"'}}}});await g('vo','/vary-cookie');await g('li','/login');await g('vi','/vary-cookie');await g('a1','/aged');await g('a2','/aged');await g('oa',B+'/only-a');var f=document.createElement('iframe');await new Promise(function(r){{window.onmessage=function(e){{out.push('fr='+e.data);r();}};f.src='http://localhost:{p1}/frame.html';document.body.appendChild(f);setTimeout(function(){{out.push('fr=timeout');r();}},4000);}});var p=document.createElement('div');p.id='done';p.textContent=out.join(';');document.body.appendChild(p);}})();</script></body>"#
                ),
            ),
            "/etag-cors" => {
                let n = seq.fetch_add(1, Ordering::Relaxed) + 1;
                let suffix = if inm.is_empty() { "" } else { " INM" };
                hits.lock().expect("lock").push(format!("GET {port}{raw_path}{suffix}"));
                let hdr = "ETag: \"e1\"\r\nAccess-Control-Allow-Origin: *\r\n".to_owned();
                if inm == "\"e1\"" { ("304 Not Modified", "text/plain", hdr, String::new()) } else { ("200 OK", "text/plain", hdr, format!("ec{n}")) }
            }
            "/etag" => {
                let n = seq.fetch_add(1, Ordering::Relaxed) + 1;
                let hdr = "ETag: \"e1\"\r\n".to_owned();
                if inm == "\"e1\"" { ("304 Not Modified", "text/plain", hdr, String::new()) } else { ("200 OK", "text/plain", hdr, format!("et{n}")) }
            }
            "/vary-cookie" => ("200 OK", "text/plain", "Cache-Control: max-age=60\r\nVary: Cookie\r\n".to_owned(), if cookie.contains("login=1") { "in" } else { "out" }.to_owned()),
            "/login" => ("200 OK", "text/plain", "Set-Cookie: login=1; Path=/\r\n".to_owned(), "ok".to_owned()),
            "/aged" => ("200 OK", "text/plain", "Cache-Control: max-age=60\r\nAge: 3600\r\n".to_owned(), format!("A{}", seq.fetch_add(1, Ordering::Relaxed) + 1)),
            "/only-a" => ("200 OK", "text/plain", format!("Cache-Control: max-age=60\r\nAccess-Control-Allow-Origin: http://127.0.0.1:{p1}\r\n"), "secret".to_owned()),
            "/dyn.js" => ("200 OK", "application/javascript", String::new(), "window.__dyn_ok = 1;".to_owned()),
            _ => ("200 OK", "text/plain", String::new(), format!("G{:03}", seq.fetch_add(1, Ordering::Relaxed) + 1)),
        }
    }

    async fn spawn_http_cache_and_loss_servers() -> (
        u16,
        u16,
        std::sync::Arc<std::sync::Mutex<Vec<String>>>,
        tokio::task::JoinHandle<()>,
        tokio::task::JoinHandle<()>,
    ) {
        use std::sync::atomic::AtomicUsize;
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let l1 = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind p1");
        let p1 = l1.local_addr().expect("p1 addr").port();
        let l2 = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind p2");
        let p2 = l2.local_addr().expect("p2 addr").port();
        let hits = std::sync::Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
        let seq = std::sync::Arc::new(AtomicUsize::new(0));

        let spawn_srv = |listener: tokio::net::TcpListener,
                         port: u16,
                         hits: std::sync::Arc<std::sync::Mutex<Vec<String>>>,
                         seq: std::sync::Arc<AtomicUsize>| {
            tokio::spawn(async move {
                loop {
                    let Ok((mut s, _)) = listener.accept().await else {
                        break;
                    };
                    let (hits, seq) = (std::sync::Arc::clone(&hits), std::sync::Arc::clone(&seq));
                    tokio::spawn(async move {
                        let mut buf = [0u8; 4096];
                        let n = s.read(&mut buf).await.unwrap_or(0);
                        let req = String::from_utf8_lossy(&buf[..n]);
                        let mut lines = req.lines();
                        let mut parts = lines.next().unwrap_or("").split_whitespace();
                        let method = parts.next().unwrap_or("GET");
                        let raw_path = parts.next().unwrap_or("/");
                        let path = raw_path.split('?').next().unwrap_or("/");
                        let (mut cookie, mut inm) = (String::new(), String::new());
                        for l in lines {
                            if let Some((k, v)) = l.split_once(':') {
                                if k.eq_ignore_ascii_case("cookie") {
                                    cookie = v.trim().to_owned();
                                } else if k.eq_ignore_ascii_case("if-none-match") {
                                    inm = v.trim().to_owned();
                                }
                            }
                        }
                        if method == "OPTIONS" {
                            hits.lock()
                                .expect("lock")
                                .push(format!("OPTIONS {port}{raw_path}"));
                            let _ = s
                                .write_all(b"HTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\n\r\n")
                                .await;
                            return;
                        }
                        let (status, ct, extra, body) = cache_test_route_response(
                            path, raw_path, port, p1, p2, &cookie, &inm, &hits, &seq,
                        );
                        let resp = format!(
                            "HTTP/1.1 {status}\r\nContent-Type: {ct}\r\n{extra}Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
                            body.len()
                        );
                        let _ = s.write_all(resp.as_bytes()).await;
                    });
                }
            })
        };

        let s1 = spawn_srv(
            l1,
            p1,
            std::sync::Arc::clone(&hits),
            std::sync::Arc::clone(&seq),
        );
        let s2 = spawn_srv(l2, p2, std::sync::Arc::clone(&hits), seq);
        (p1, p2, hits, s1, s2)
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn lost_requests_regressions_bench_url_and_live_loop() {
        let (p1, _p2, _hits, s1, s2) = spawn_http_cache_and_loss_servers().await;
        let base = format!("http://127.0.0.1:{p1}");
        let pages = [
            "/p_300.html",
            "/g_small.html",
            "/s_then.html",
            "/n_load.html",
            "/s_xhr.html",
            "/s_script.html",
            "/err.html",
        ];

        for mode in ["bench-url", "live-loop"] {
            for path in pages {
                let url = format!("{base}{path}");
                let out = if mode == "bench-url" {
                    Box::pin(run_bench_url_until_done(url)).await
                } else {
                    Box::pin(run_live_loop_until_done(&url)).await
                };
                match path {
                    "/p_300.html" => assert_eq!(out, "all 300 of 300", "{mode} p_300"),
                    "/g_small.html" => assert_eq!(out, "bytes 600", "{mode} g_small"),
                    "/s_then.html" => {
                        assert_eq!(out.split('|').count(), 2, "{mode} s_then: {out}");
                    }
                    "/n_load.html" => assert_eq!(out, "navigated", "{mode} n_load"),
                    "/s_xhr.html" => assert_eq!(out.split('|').count(), 2, "{mode} s_xhr: {out}"),
                    "/s_script.html" => {
                        assert!(out.ends_with("|script"), "{mode} s_script: {out}");
                    }
                    "/err.html" => assert_eq!(out, "f:err|x:err", "{mode} err"),
                    _ => panic!("unexpected path: {path}"),
                }
            }
        }

        s1.abort();
        s2.abort();
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn http_cache_regressions_bench_url_and_live_loop() {
        let (p1, _p2, hits, s1, s2) = spawn_http_cache_and_loss_servers().await;
        let base = format!("http://127.0.0.1:{p1}");

        // B1-B5 through bench-url
        hits.lock().expect("lock").clear();
        let cache_b = run_bench_url_until_done(format!("{base}/cache_all.html")).await;
        assert!(cache_b.contains("own=304:"), "B2 own INM 304: {cache_b}");
        assert!(
            cache_b.contains("vo=200:out;li=200:ok;vi=200:in"),
            "B1 Vary Cookie: {cache_b}"
        );
        assert!(
            cache_b.contains(&format!("fr=http://localhost:{p1} blocked")),
            "B5 origin isolation: {cache_b}"
        );
        let map: std::collections::HashMap<&str, &str> = cache_b
            .split(';')
            .filter_map(|kv| kv.split_once('='))
            .collect();
        assert_eq!(map.get("ec1"), map.get("ec2"), "B4 CORS ETag: {cache_b}");
        assert_eq!(map.get("e1"), map.get("e2"), "ETag reuse: {cache_b}");
        assert_ne!(map.get("a1"), map.get("a2"), "B3 Age header: {cache_b}");
        let recorded = hits.lock().expect("lock").clone();
        assert!(
            !recorded.iter().any(|h| h.starts_with("OPTIONS ")),
            "B4 browser If-None-Match must not preflight: {recorded:?}"
        );

        // B1-B5 through the real live loop
        let cache_l = Box::pin(run_live_loop_until_done(&format!("{base}/cache_all.html"))).await;
        assert!(cache_l.contains("own=304:"), "live loop B2: {cache_l}");
        assert!(
            cache_l.contains("vo=200:out;li=200:ok;vi=200:in"),
            "live loop B1: {cache_l}"
        );
        assert!(
            cache_l.contains(&format!("fr=http://localhost:{p1} blocked")),
            "live loop B5: {cache_l}"
        );

        s1.abort();
        s2.abort();
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn post_message_cross_origin_iframe_bench_url_and_live_loop() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind");
        let port = listener.local_addr().expect("addr").port();
        let parent_html = format!(
            r#"<!doctype html><body><script>var out=[];function done(){{if(done.d)return;done.d=1;var p=document.createElement("div");p.id="done";p.textContent=out.join(" ; ");document.body.appendChild(p);}}window.onmessage=function(e){{out.push(e.data+"@"+e.origin+(e.source===f.contentWindow?" src":" NOSRC"));}};var f=document.createElement("iframe");f.src="http://localhost:{port}/e_pmc.html";document.body.appendChild(f);f.onload=function(){{f.contentWindow.postMessage("wrong","http://evil.test");f.contentWindow.postMessage("right","http://localhost:{port}");f.contentWindow.postMessage("star","*");setTimeout(done,250);}};</script></body>"#
        );
        let child_html = format!(
            r#"<!doctype html><script>parent.postMessage("to-wrong","http://evil.test");parent.postMessage("to-star","*");parent.postMessage("to-parent","http://127.0.0.1:{port}");window.addEventListener("message",function(e){{parent.postMessage("child got "+e.data+" from "+e.origin,"*");}});</script>"#
        );
        let srv = tokio::spawn(async move {
            loop {
                let Ok((mut s, _)) = listener.accept().await else {
                    break;
                };
                let p = parent_html.clone();
                let c = child_html.clone();
                tokio::spawn(async move {
                    let mut buf = [0u8; 2048];
                    let n = s.read(&mut buf).await.unwrap_or(0);
                    let req = String::from_utf8_lossy(&buf[..n]);
                    let path = req
                        .lines()
                        .next()
                        .and_then(|l| l.split_whitespace().nth(1))
                        .unwrap_or("/");
                    let body = if path == "/e_pmc.html" { c } else { p };
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    );
                    let _ = s.write_all(resp.as_bytes()).await;
                    let _ = s.shutdown().await;
                });
            }
        });

        let url = format!("http://127.0.0.1:{port}/e_pm.html");
        for mode in ["bench-url", "live-loop"] {
            let out = if mode == "bench-url" {
                Box::pin(run_bench_url_until_done(url.clone())).await
            } else {
                Box::pin(run_live_loop_until_done(&url)).await
            };
            let parts: Vec<&str> = out.split(" ; ").collect();
            for expected in [
                format!("to-star@http://localhost:{port} src"),
                format!("to-parent@http://localhost:{port} src"),
                format!("child got right from http://127.0.0.1:{port}@http://localhost:{port} src"),
                format!("child got star from http://127.0.0.1:{port}@http://localhost:{port} src"),
            ] {
                assert!(
                    parts.contains(&expected.as_str()),
                    "{mode} missing '{expected}' in: {out}"
                );
            }
            assert!(
                !out.contains("wrong") && !out.contains("to-wrong"),
                "{mode} delivered blocked message: {out}"
            );
        }
        srv.abort();
    }

    async fn spawn_part_b_test_server() -> (u16, tokio::task::JoinHandle<()>) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind part b server");
        let port = listener.local_addr().expect("addr").port();
        let srv = tokio::spawn(async move {
            loop {
                let Ok((mut s, _)) = listener.accept().await else {
                    break;
                };
                tokio::spawn(async move {
                    let mut buf = [0u8; 2048];
                    let n = s.read(&mut buf).await.unwrap_or(0);
                    let req = String::from_utf8_lossy(&buf[..n]);
                    let raw_path = req
                        .lines()
                        .next()
                        .and_then(|l| l.split_whitespace().nth(1))
                        .unwrap_or("/");
                    let path = raw_path.split('?').next().unwrap_or("/");
                    if path == "/reset" {
                        drop(s);
                        return;
                    }
                    let (status, ct, body) = match path {
                        "/slow" => {
                            tokio::time::sleep(Duration::from_millis(400)).await;
                            ("200 OK", "text/plain", "slow".to_owned())
                        }
                        "/slow_long" => {
                            tokio::time::sleep(Duration::from_millis(2_000)).await;
                            ("200 OK", "text/plain", "slow".to_owned())
                        }
                        "/slow_iframe.html" => {
                            tokio::time::sleep(Duration::from_millis(250)).await;
                            (
                                "200 OK",
                                "text/html",
                                "<!doctype html><script>parent.postMessage('iframe-ok','*');</script>"
                                    .to_owned(),
                            )
                        }
                        "/a.js" => (
                            "200 OK",
                            "text/javascript",
                            "window.aran=(window.aran||0)+1;".to_owned(),
                        ),
                        "/bad.js" => ("404 Not Found", "text/plain", "nf".to_owned()),
                        "/ok" => ("200 OK", "text/plain", "ok".to_owned()),
                        "/b_slow12.html" => (
                            "200 OK",
                            "text/html",
                            r#"<!doctype html><body><script>(async()=>{var a=[];for(var i=0;i<12;i++)a.push(fetch('/slow?'+i).then(r=>r.status));var rs=await Promise.all(a);var p=document.createElement('div');p.id='done';p.textContent=rs.filter(s=>s===200).length+' ok of 12';document.body.appendChild(p);})();</script></body>"#
                                .to_owned(),
                        ),
                        "/b_iframe.html" => (
                            "200 OK",
                            "text/html",
                            r#"<!doctype html><body><script>window.onmessage=e=>{var p=document.createElement('div');p.id='done';p.textContent=e.data;document.body.appendChild(p);};var f=document.createElement('iframe');f.src='/slow_iframe.html';document.body.appendChild(f);</script></body>"#
                                .to_owned(),
                        ),
                        "/b_abort.html" => (
                            "200 OK",
                            "text/html",
                            r#"<!doctype html><body><script>var out=[];function done(){var p=document.createElement('div');p.id='done';p.textContent=out.join(' ; ');document.body.appendChild(p);}(async()=>{var c=new AbortController();setTimeout(()=>c.abort(),80);var t=Date.now();try{await fetch('/slow_long?a',{signal:c.signal});out.push('abort=OK');}catch(e){out.push('abort=ERR '+e.name);}out.push('early='+(Date.now()-t<1200));var x=new XMLHttpRequest();x.open('GET','/slow_long?x');x.timeout=120;await new Promise(r=>{x.ontimeout=()=>{out.push('xhr timeout');r();};x.onload=x.onerror=e=>{out.push('xhr '+e.type);r();};x.send();});var y=new XMLHttpRequest();y.open('GET','/slow_long?y');await new Promise(r=>{y.onabort=()=>{out.push('xhr abort');r();};y.onload=y.onerror=e=>{out.push('xhr '+e.type);r();};y.send();setTimeout(()=>y.abort(),80);});var z=new XMLHttpRequest();z.open('GET','/reset');await new Promise(r=>{z.onload=z.onerror=z.ontimeout=e=>{out.push('xhr reset '+e.type+z.status);r();};z.send();});done();})();</script></body>"#
                                .to_owned(),
                        ),
                        "/b_script.html" => (
                            "200 OK",
                            "text/html",
                            r#"<!doctype html><body><script>var out=[];function done(){if(done.d)return;done.d=1;var p=document.createElement('div');p.id='done';p.textContent=out.join(' ; ');document.body.appendChild(p);}setTimeout(()=>{out.push('TIMEOUT');done();},5000);function sc(u,f){var s=document.createElement('script');s.onload=()=>{out.push(u+' load '+window.aran);f();};s.onerror=()=>{out.push(u+' error');f();};s.src=u;document.body.appendChild(s);}sc('/a.js',()=>sc('/bad.js',()=>sc('/a.js',()=>sc('http://127.0.0.1:9/x.js',done))));</script></body>"#
                                .to_owned(),
                        ),
                        _ => ("404 Not Found", "text/plain", "nf".to_owned()),
                    };
                    let resp = format!(
                        "HTTP/1.1 {status}\r\nContent-Type: {ct}\r\nAccess-Control-Allow-Origin: *\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    );
                    let _ = s.write_all(resp.as_bytes()).await;
                    let _ = s.shutdown().await;
                });
            }
        });
        (port, srv)
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn part_b_concurrency_iframe_abort_and_script_events_bench_url_and_live_loop() {
        let (port, srv) = spawn_part_b_test_server().await;
        let base = format!("http://127.0.0.1:{port}");
        let cases = [
            ("/b_slow12.html", "12 ok of 12"),
            ("/b_iframe.html", "iframe-ok"),
            (
                "/b_abort.html",
                "abort=ERR AbortError ; early=true ; xhr timeout ; xhr abort ; xhr reset error0",
            ),
            (
                "/b_script.html",
                "/a.js load 1 ; /bad.js error ; /a.js load 2 ; http://127.0.0.1:9/x.js error",
            ),
        ];
        for (path, expected) in cases {
            let url = format!("{base}{path}");
            for mode in ["bench-url", "live-loop"] {
                let out = if mode == "bench-url" {
                    Box::pin(run_bench_url_until_done(url.clone())).await
                } else {
                    Box::pin(run_live_loop_until_done(&url)).await
                };
                assert_eq!(out, expected, "{mode} {path}");
            }
        }
        srv.abort();
    }

    const REDIR_PARENT_HTML: &str = r#"<!doctype html><body><iframe id="f" src="/redir_to_b"></iframe><script>
window.parentSecret = 'no-peek';
window.addEventListener('message', function(e){
  var f = document.getElementById('f');
  var cdNull = f.contentDocument === null;
  var p = document.createElement('div');
  p.id = 'done';
  p.textContent = e.data + '|cdNull=' + cdNull;
  document.body.appendChild(p);
});
</script></body>"#;

    const SB_SCRIPTS_HTML: &str = r#"<!doctype html><body><script>
(async function(){
  function isSec(fn){ try{ fn(); return false; }catch(e){ return e && e.name === 'SecurityError'; } }
  var pBlocked = isSec(function(){ return window.parent.parentSecret; });
  var lsBlocked = isSec(function(){ return window.localStorage.getItem('x'); });
  var fetched = await fetch('/echo_origin').then(function(r){ return r.text(); }).catch(function(e){ return 'ERR:' + e; });
  window.parent.postMessage('locOrigin=' + location.origin + '|pBlk=' + pBlocked + '|lsBlk=' + lsBlocked + '|hdr=' + fetched, '*');
})();
</script></body>"#;

    const SB_NOSCRIPTS_HTML: &str = r#"<!doctype html><body><script>window.parent.postMessage('NO_SCRIPTS_RAN', '*');</script></body>"#;

    const SRCDOC_PARENT_HTML: &str = r#"<!doctype html><body>
<iframe id="sd" srcdoc="<!doctype html><body><script>(async function(){var t=await fetch('/echo_origin').then(function(r){return r.text();}); window.parent.postMessage('sd='+location.origin+'|'+t, '*');})();</script></body>"></iframe>
<iframe id="ab" src="about:blank"></iframe>
<script>
var got = {};
var sdLoaded = false;
document.getElementById('sd').onload = function(){ sdLoaded = true; maybeDone(); };
function maybeDone(){
  if (got.sd && got.ab && sdLoaded) {
    var p = document.createElement('div');
    p.id = 'done';
    p.textContent = got.sd + ' ; ' + got.ab + ' ; sdLoad=' + sdLoaded;
    document.body.appendChild(p);
  }
}
window.addEventListener('message', function(e){
  if (String(e.data).indexOf('sd=') === 0) got.sd = e.data;
  if (String(e.data).indexOf('ab=') === 0) got.ab = e.data;
  maybeDone();
});
var ad = document.getElementById('ab').contentDocument;
ad.open();
ad.write("<!doctype html><body><script>(async function(){var t=await fetch('/echo_origin').then(function(r){return r.text();}); window.parent.postMessage('ab='+t, '*');})();<\/script></body>");
ad.close();
</script></body>"#;

    const PM_PARENT_HTML: &str = r#"<!doctype html><body><iframe id="c" srcdoc="<!doctype html><body><script>
window.addEventListener('message', function(e){
  var d = e.data;
  if (d && d.kind === 'clone') { window.parent.postMessage({kind:'ackClone', v:d.v}, '*'); }
  else if (d instanceof ArrayBuffer) {
    var u = new Uint8Array(d);
    window.parent.postMessage({kind:'ackBuf', bytes: Array.from(u).join(',')}, '*');
  }
});
window.parent.postMessage('READY', '*');
</script></body>"></iframe><script>
var res = [];
var buf = new Uint8Array([1, 2, 3, 4]).buffer;
window.addEventListener('message', function(e){
  var d = e.data;
  if (d === 'READY') {
    var cw = document.getElementById('c').contentWindow;
    var obj = { kind: 'clone', v: 1 };
    cw.postMessage(obj, '*');
    obj.v = 999;
    var fnErr = 'none';
    try { cw.postMessage(function(){}, '*'); } catch (err) { fnErr = err && err.name; }
    res.push('fnErr=' + fnErr);
    cw.postMessage(buf, '*', [buf]);
    res.push('detachedLen=' + buf.byteLength);
  } else if (d && d.kind === 'ackClone') {
    res.push('cloneV=' + d.v);
  } else if (d && d.kind === 'ackBuf') {
    res.push('rxBytes=' + d.bytes);
    var p = document.createElement('div');
    p.id = 'done';
    p.textContent = res.join('|');
    document.body.appendChild(p);
  }
});
</script></body>"#;

    const XORIG_CHILD_HTML: &str = r#"<!doctype html><body><script>
window.secret = 'child-secret';
function isSec(fn){ try{ fn(); return false; }catch(err){ return err && err.name === 'SecurityError'; } }
var out = [];
out.push('bare=' + (typeof parentSecret));
out.push('feNull=' + (window.frameElement === null));
out.push('cSecP=' + isSec(function(){ return window.parent.parentSecret; }));
out.push('cSecTop=' + isSec(function(){ return window.top.document; }));
out.push('cSecPP=' + isSec(function(){ return window.parent.parent.parentSecret; }));
window.parent.postMessage(out.join(','), '*');
</script></body>"#;

    fn regression_xorig_parent_html(ob: &str) -> String {
        format!(
            r#"<!doctype html><body><iframe id="f" src="{ob}/xorig_child.html"></iframe><script>
window.parentSecret = 'top-secret';
function finish(msg){{ var p=document.createElement('div'); p.id='done'; p.textContent=msg; document.body.appendChild(p); }}
window.addEventListener('message', function(e){{
  var r = [];
  r.push('child=' + e.data);
  var f = document.getElementById('f');
  var cw = f.contentWindow;
  var f0 = window.frames[0];
  var es = e.source;
  r.push('cdNull=' + (f.contentDocument === null));
  r.push('len=' + window.length);
  r.push('closed=' + (cw.closed === false));
  r.push('hasAllowed=' + (typeof cw.postMessage === 'function' && typeof cw.close === 'function' && typeof cw.focus === 'function' && typeof cw.blur === 'function' && cw.opener !== undefined && cw.parent !== undefined && cw.self !== undefined && cw.top !== undefined && cw.window !== undefined && cw.frames !== undefined && typeof cw.location.replace === 'function'));
  function isSec(fn){{ try{{ fn(); return false; }}catch(err){{ return err && err.name === 'SecurityError'; }} }}
  r.push('pSecCw=' + isSec(function(){{ return cw.secret; }}));
  r.push('pSecF0=' + isSec(function(){{ return f0.document; }}));
  r.push('pSecEs=' + isSec(function(){{ return es.secret; }}));
  r.push('pSecLoc=' + isSec(function(){{ return cw.location.pathname; }}));
  finish(r.join('|'));
}});
</script></body>"#
        )
    }

    fn regression_sb_parent_html(oa: &str) -> String {
        format!(
            r#"<!doctype html><body>
<iframe id="sb1" sandbox="allow-scripts" src="{oa}/sb_scripts.html"></iframe>
<iframe id="sb2" sandbox="" src="{oa}/sb_noscripts.html"></iframe>
<script>
window.parentSecret = 'sb-secret';
window.noscriptRan = false;
window.addEventListener('message', function(e){{
  if (e.data === 'NO_SCRIPTS_RAN') {{ window.noscriptRan = true; return; }}
  setTimeout(function(){{
    var p = document.createElement('div');
    p.id = 'done';
    p.textContent = 'evOrigin=' + e.origin + '|' + e.data + '|noscript=' + window.noscriptRan;
    document.body.appendChild(p);
  }}, 120);
}});
</script></body>"#
        )
    }

    fn regression_limits_parent_html(ob: &str) -> String {
        format!(
            r#"<!doctype html><body><script>
(function(){{
  for (var i = 0; i < 64; i++) {{ fetch('/slow_req?i=' + i).catch(function(){{}}); }}
  var t0 = Date.now();
  fetch('{ob}/fast_req').then(function(r){{ return r.text(); }}).then(function(t){{
    var dt = Date.now() - t0;
    var p = document.createElement('div');
    p.id = 'done';
    p.textContent = t + '|fast=' + (dt < 500);
    document.body.appendChild(p);
  }});
}})();
</script></body>"#
        )
    }

    fn regression_redir_target_html(oa: &str, ob: &str) -> String {
        format!(
            r#"<!doctype html><body><script>
(async function(){{
  var sec = false;
  try {{ window.parent.parentSecret; }} catch(e) {{ sec = e && e.name === 'SecurityError'; }}
  var hdr = await fetch('{oa}/echo_origin').then(function(r){{ return r.text(); }}).catch(function(e){{ return 'ERR:' + e; }});
  var okHref = location.href.indexOf('{ob}') === 0;
  var okOrig = location.origin === '{ob}';
  window.parent.postMessage('okHref=' + okHref + '|okOrig=' + okOrig + '|sec=' + sec + '|hdr=' + (hdr === '{ob}'), '*');
}})();
</script></body>"#
        )
    }

    fn parse_regression_request(req: &str) -> (&str, String) {
        let path = req
            .lines()
            .next()
            .and_then(|l| l.split_whitespace().nth(1))
            .unwrap_or("/");
        let origin_hdr = req
            .lines()
            .find_map(|l| {
                let (k, v) = l.split_once(':')?;
                k.trim().eq_ignore_ascii_case("origin").then(|| v.trim())
            })
            .unwrap_or("none")
            .to_owned();
        let p_base = path.split('?').next().unwrap_or(path);
        (p_base, origin_hdr)
    }

    fn regression_server_a_route(
        p_base: &str,
        origin_hdr: String,
        oa: &str,
        ob: &str,
    ) -> (&'static str, &'static str, String) {
        match p_base {
            "/echo_origin" => ("200 OK", "text/plain", origin_hdr),
            "/xorig_parent.html" => ("200 OK", "text/html", regression_xorig_parent_html(ob)),
            "/redir_parent.html" => ("200 OK", "text/html", REDIR_PARENT_HTML.to_owned()),
            "/sb_parent.html" => ("200 OK", "text/html", regression_sb_parent_html(oa)),
            "/sb_scripts.html" => ("200 OK", "text/html", SB_SCRIPTS_HTML.to_owned()),
            "/sb_noscripts.html" => ("200 OK", "text/html", SB_NOSCRIPTS_HTML.to_owned()),
            "/srcdoc_parent.html" => ("200 OK", "text/html", SRCDOC_PARENT_HTML.to_owned()),
            "/limits_parent.html" => ("200 OK", "text/html", regression_limits_parent_html(ob)),
            "/pm_parent.html" => ("200 OK", "text/html", PM_PARENT_HTML.to_owned()),
            _ => ("404 Not Found", "text/plain", "nf".to_owned()),
        }
    }

    fn regression_server_b_route(
        p_base: &str,
        oa: &str,
        ob: &str,
    ) -> (&'static str, &'static str, String) {
        match p_base {
            "/fast_req" => ("200 OK", "text/plain", "fast-ok".to_owned()),
            "/xorig_child.html" => ("200 OK", "text/html", XORIG_CHILD_HTML.to_owned()),
            "/redir_target.html" => ("200 OK", "text/html", regression_redir_target_html(oa, ob)),
            _ => ("404 Not Found", "text/plain", "nf".to_owned()),
        }
    }

    async fn serve_regression_a(mut s: tokio::net::TcpStream, oa: String, ob: String) {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let mut buf = [0u8; 4096];
        let n = s.read(&mut buf).await.unwrap_or(0);
        let req = String::from_utf8_lossy(&buf[..n]);
        let (p_base, origin_hdr) = parse_regression_request(&req);
        if p_base == "/slow_req" {
            tokio::time::sleep(Duration::from_millis(2000)).await;
            let resp = "HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nAccess-Control-Allow-Origin: *\r\nContent-Length: 4\r\nConnection: close\r\n\r\nslow";
            let _ = s.write_all(resp.as_bytes()).await;
            return;
        }
        if p_base == "/redir_to_b" {
            let resp = format!(
                "HTTP/1.1 302 Found\r\nLocation: {ob}/redir_target.html\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
            );
            let _ = s.write_all(resp.as_bytes()).await;
            return;
        }
        let (status, ct, body) = regression_server_a_route(p_base, origin_hdr, &oa, &ob);
        let resp = format!(
            "HTTP/1.1 {status}\r\nContent-Type: {ct}\r\nAccess-Control-Allow-Origin: *\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        let _ = s.write_all(resp.as_bytes()).await;
        let _ = s.shutdown().await;
    }

    async fn serve_regression_b(mut s: tokio::net::TcpStream, oa: String, ob: String) {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let mut buf = [0u8; 4096];
        let n = s.read(&mut buf).await.unwrap_or(0);
        let req = String::from_utf8_lossy(&buf[..n]);
        let (p_base, _origin_hdr) = parse_regression_request(&req);
        let (status, ct, body) = regression_server_b_route(p_base, &oa, &ob);
        let resp = format!(
            "HTTP/1.1 {status}\r\nContent-Type: {ct}\r\nAccess-Control-Allow-Origin: *\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        let _ = s.write_all(resp.as_bytes()).await;
        let _ = s.shutdown().await;
    }

    async fn spawn_regression_servers() -> (
        String,
        String,
        tokio::task::JoinHandle<()>,
        tokio::task::JoinHandle<()>,
    ) {
        let listener_a = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind a");
        let port_a = listener_a.local_addr().expect("addr a").port();
        let listener_b = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind b");
        let port_b = listener_b.local_addr().expect("addr b").port();
        let origin_a = format!("http://127.0.0.1:{port_a}");
        let origin_b = format!("http://127.0.0.1:{port_b}");

        let ob_for_a = origin_b.clone();
        let oa_for_a = origin_a.clone();
        let srv_a = tokio::spawn(async move {
            loop {
                let Ok((s, _)) = listener_a.accept().await else {
                    break;
                };
                tokio::spawn(serve_regression_a(s, oa_for_a.clone(), ob_for_a.clone()));
            }
        });

        let oa_for_b = origin_a.clone();
        let ob_for_b = origin_b.clone();
        let srv_b = tokio::spawn(async move {
            loop {
                let Ok((s, _)) = listener_b.accept().await else {
                    break;
                };
                tokio::spawn(serve_regression_b(s, oa_for_b.clone(), ob_for_b.clone()));
            }
        });

        (origin_a, origin_b, srv_a, srv_b)
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn regression_cross_origin_redirect_sandbox_srcdoc_limits_post_message() {
        let (oa, _ob, srv_a, srv_b) = spawn_regression_servers().await;
        let expected_xorig = "child=bare=undefined,feNull=true,cSecP=true,cSecTop=true,cSecPP=true|cdNull=true|len=1|closed=true|hasAllowed=true|pSecCw=true|pSecF0=true|pSecEs=true|pSecLoc=true";
        let expected_redir = "okHref=true|okOrig=true|sec=true|hdr=true|cdNull=true";
        let expected_sb =
            "evOrigin=null|locOrigin=null|pBlk=true|lsBlk=true|hdr=null|noscript=false";
        let expected_srcdoc = format!("sd={oa}|none ; ab=none ; sdLoad=true");
        let cases = [
            ("/xorig_parent.html", expected_xorig),
            ("/redir_parent.html", expected_redir),
            ("/sb_parent.html", expected_sb),
            ("/srcdoc_parent.html", expected_srcdoc.as_str()),
            ("/limits_parent.html", "fast-ok|fast=true"),
            (
                "/pm_parent.html",
                "fnErr=DataCloneError|detachedLen=0|cloneV=1|rxBytes=1,2,3,4",
            ),
        ];
        for (path, expected) in cases {
            let url = format!("{oa}{path}");
            for mode in ["bench-url", "live-loop"] {
                let out = if mode == "bench-url" {
                    Box::pin(run_bench_url_until_done(url.clone())).await
                } else {
                    Box::pin(run_live_loop_until_done(&url)).await
                };
                assert_eq!(out, expected, "{mode} {path}");
            }
        }
        srv_a.abort();
        srv_b.abort();
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn live_loop_in_flight_fetch_entries_returns_to_zero_after_fetches_complete() {
        let (base, _hits, srv) = spawn_fetch_test_server().await;
        let url = format!("{base}/f.html");
        let h = spawn_live_desktop_harness(&url).await;
        let mut scheduler = LiveTabScheduler::new(Arc::clone(&h._state), None);
        scheduler.sync_tabs().await;
        let (_, fid, _) = active_tab_frame(&h._state).await.expect("active frame");
        let deadline = tokio::time::Instant::now() + Duration::from_secs(6);
        let mut done = false;
        while tokio::time::Instant::now() < deadline {
            let _ = scheduler.run_due_tabs().await;
            while let Ok(Some(ev)) =
                tokio::time::timeout(Duration::from_millis(10), scheduler.recv_bg_event()).await
            {
                let _ = scheduler.handle_bg_event(ev).await;
            }
            let q = h
                ._state
                .adapter()
                .inner
                .query_selector_text(fid, "#done")
                .await
                .expect("query #done");
            if q.found {
                done = true;
                break;
            }
            tokio::time::sleep(Duration::from_millis(16)).await;
        }
        assert!(done, "#done must appear during scheduler test");
        let settle = tokio::time::Instant::now() + Duration::from_secs(2);
        while scheduler.in_flight_fetch_entries() > 0 && tokio::time::Instant::now() < settle {
            let _ = scheduler.run_due_tabs().await;
            while let Ok(Some(ev)) =
                tokio::time::timeout(Duration::from_millis(10), scheduler.recv_bg_event()).await
            {
                let _ = scheduler.handle_bg_event(ev).await;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert_eq!(
            scheduler.in_flight_fetch_entries(),
            0,
            "in_flight_fetch_entries must return to 0 after fetches complete"
        );
        let _ = h.shutdown_tx.send(true);
        drop(h.client);
        let _ = h.loop_task.await;
        srv.abort();
    }

    async fn spawn_http_router(
        handler: impl Fn(String, String) -> (String, String, String) + Send + Sync + 'static,
    ) -> (String, u16, tokio::task::JoinHandle<()>) {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind router");
        let port = listener.local_addr().expect("router addr").port();
        let origin = format!("http://127.0.0.1:{port}");
        let handler = Arc::new(handler);
        let task = tokio::spawn(async move {
            loop {
                let Ok((mut s, _)) = listener.accept().await else {
                    break;
                };
                let handler = Arc::clone(&handler);
                tokio::spawn(async move {
                    let mut buf = [0u8; 4096];
                    let n = s.read(&mut buf).await.unwrap_or(0);
                    let req = String::from_utf8_lossy(&buf[..n]);
                    let path = req
                        .lines()
                        .next()
                        .and_then(|l| l.split_whitespace().nth(1))
                        .unwrap_or("/")
                        .to_owned();
                    let (status, ct, body) = handler(path, req.into_owned());
                    let resp = format!(
                        "HTTP/1.1 {status}\r\nContent-Type: {ct}\r\nAccess-Control-Allow-Origin: *\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    );
                    let _ = s.write_all(resp.as_bytes()).await;
                    let _ = s.shutdown().await;
                });
            }
        });
        (origin, port, task)
    }

    async fn assert_both_modes(url: &str, expected: &str, label: &str) {
        for mode in ["bench-url", "live-loop"] {
            let out = if mode == "bench-url" {
                Box::pin(run_bench_url_until_done(url.to_owned())).await
            } else {
                Box::pin(run_live_loop_until_done(url)).await
            };
            assert_eq!(out, expected, "{mode} {label}");
        }
    }

    fn trap_probe_js(expr: &str, loc_expr: &str) -> String {
        format!(
            r#"function probe(t, loc, ownLoc) {{
  var fails = [];
  function ok(cond, name) {{ if (!cond) fails.push(name); }}
  function isSec(fn) {{ try {{ fn(); return false; }} catch (e) {{ return e && e.name === 'SecurityError'; }} }}
  var pmDesc = Object.getOwnPropertyDescriptor(t, 'postMessage');
  ok(pmDesc && pmDesc.enumerable === false && pmDesc.configurable === true, 'pmDesc');
  ok(Object.getOwnPropertyDescriptor(t, 'then') === undefined, 'then');
  ok(Object.getOwnPropertyDescriptor(t, Symbol.toStringTag) === undefined, 'toStringTag');
  ok(Object.getOwnPropertyDescriptor(t, Symbol.hasInstance) === undefined, 'hasInstance');
  ok(Object.getOwnPropertyDescriptor(t, Symbol.isConcatSpreadable) === undefined, 'concat');
  ok(isSec(function() {{ Object.getOwnPropertyDescriptor(t, 'secret'); }}), 'descSec');
  var hDesc = Object.getOwnPropertyDescriptor(loc, 'href');
  ok(hDesc && hDesc.get === undefined, 'locHrefGet');
  ok(isSec(function() {{ Object.defineProperty(t, 'x', {{ value: 1 }}); }}), 'defSec');
  ok(isSec(function() {{ delete t.secret; }}), 'delSec');
  ok(isSec(function() {{ t.secret = 1; }}), 'setSec');
  ok(Object.getPrototypeOf(t) === null, 'protoNull');
  ok(Reflect.setPrototypeOf(t, null) === true, 'setProtoNull');
  ok(Reflect.setPrototypeOf(t, {{}}) === false, 'setProtoObj');
  ok(Object.isExtensible(t) === true, 'isExt');
  ok(Reflect.preventExtensions(t) === false, 'prevExt');
  ok(Object.keys({{ ...t }}).length === 0, 'spread');
  var fi = 0; for (var k in t) fi++; ok(fi === 0, 'forIn');
  ok(Object.entries(t).length === 0, 'entries');
  ok(typeof t.postMessage === 'function' && t.postMessage !== null, 'pmFn');
  ok(typeof t.close === 'function', 'closeFn');
  ok(typeof t.focus === 'function', 'focusFn');
  ok(typeof t.blur === 'function', 'blurFn');
  ok(typeof loc.replace === 'function', 'repFn');
  var ownGet = Object.getOwnPropertyDescriptor(ownLoc, 'href');
  ok(isSec(function() {{ ownGet.get.call(loc); }}), 'hrefCallSec');
  return fails.length === 0 ? 'OK' : fails.join(',');
}}
var _tgt = {expr};
var _loc = {loc_expr};"#
        )
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn regression_item1_cross_origin_proxy_traps_both_directions() {
        let (ob, _pb, srv_b) = spawn_http_router(|path, _req| {
            let p = path.split('?').next().unwrap_or("/");
            if p == "/child.html" {
                let probe = trap_probe_js("window.parent", "window.parent.location");
                let body = format!(
                    r#"<!doctype html><body><script>
window.secret = 'cs';
{probe}
var c2p = probe(_tgt, _loc, window.location);
var topOk = probe(window.top, window.top.location, window.location);
var opNull = window.opener === null;
window.parent.postMessage(c2p + ':' + topOk + ':' + opNull, '*');
</script></body>"#
                );
                ("200 OK".to_owned(), "text/html".to_owned(), body)
            } else {
                (
                    "404 Not Found".to_owned(),
                    "text/plain".to_owned(),
                    "nf".to_owned(),
                )
            }
        })
        .await;
        let ob_for_a = ob.clone();
        let (oa, _pa, srv_a) = spawn_http_router(move |path, _req| {
            let p = path.split('?').next().unwrap_or("/");
            if p == "/parent.html" {
                let probe = trap_probe_js("f.contentWindow", "f.contentWindow.location");
                let body = format!(
                    r#"<!doctype html><body><iframe id="f" src="{ob_for_a}/child.html"></iframe><script>
window.parentSecret = 'ps';
var f = document.getElementById('f');
window.addEventListener('message', function(e) {{
  {probe}
  var p2c = probe(_tgt, _loc, window.location);
  var esOk = probe(e.source, e.source.location, window.location);
  var f0Ok = probe(window.frames[0], window.frames[0].location, window.location);
  var pmSame = f.contentWindow.postMessage instanceof Function;
  var d = document.createElement('div'); d.id = 'done';
  d.textContent = 'p2c=' + p2c + '|es=' + esOk + '|f0=' + f0Ok + '|c2p=' + e.data + '|pmFn=' + pmSame;
  document.body.appendChild(d);
}});
</script></body>"#
                );
                ("200 OK".to_owned(), "text/html".to_owned(), body)
            } else {
                ("404 Not Found".to_owned(), "text/plain".to_owned(), "nf".to_owned())
            }
        })
        .await;
        assert_both_modes(
            &format!("{oa}/parent.html"),
            "p2c=OK|es=OK|f0=OK|c2p=OK:OK:true|pmFn=true",
            "item1",
        )
        .await;
        srv_a.abort();
        srv_b.abort();
    }

    #[allow(clippy::too_many_lines)]
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn regression_item2_origin_keyed_storage_isolation() {
        let (_tmp, port_b, srv_b) = spawn_http_router(|path, _req| {
            let p = path.split('?').next().unwrap_or("/");
            if p == "/child.html" {
                let body = r#"<!doctype html><body><script>
try {
  var ls = localStorage.getItem('k');
  var ss = sessionStorage.getItem('k');
  var ck = document.cookie;
  localStorage.setItem('child_k', 'child_v');
  sessionStorage.setItem('child_k', 'child_v');
  document.cookie = 'ck=child';
  var bcGot = false;
  var bc = new BroadcastChannel('iso');
  bc.onmessage = function() { bcGot = true; };
  var req = indexedDB.open('iso_db', 1);
  req.onsuccess = function() {
    try {
      var db = req.result;
      var hasStore = db && db.objectStoreNames && db.objectStoreNames.contains('s');
      setTimeout(function() {
        window.parent.postMessage([
          location.origin,
          'ls=' + ls, 'ss=' + ss, 'ck=' + (ck === ''), 'idb=' + Boolean(hasStore), 'bc=' + bcGot
        ].join(','), '*');
      }, 50);
    } catch (e2) {
      window.parent.postMessage(location.origin + ',sucErr=' + e2, '*');
    }
  };
  req.onerror = function(ev) {
    window.parent.postMessage(location.origin + ',idbErr=' + ev, '*');
  };
} catch (err) {
  window.parent.postMessage(location.origin + ',err=' + err, '*');
}
</script></body>"#
                    .to_owned();
                ("200 OK".to_owned(), "text/html".to_owned(), body)
            } else {
                (
                    "404 Not Found".to_owned(),
                    "text/plain".to_owned(),
                    "nf".to_owned(),
                )
            }
        })
        .await;
        let ob = format!("http://127.0.0.1:{port_b}");
        let ob_local = format!("http://localhost:{port_b}");
        let ob_c = ob.clone();
        let ol_c = ob_local.clone();
        let (oa, _pa, srv_a) = spawn_http_router(move |path, _req| {
            let p = path.split('?').next().unwrap_or("/");
            if p == "/parent.html" {
                let body = format!(
                    r#"<!doctype html><body>
<iframe id="f1" src="{ob_c}/child.html"></iframe>
<iframe id="f2" src="{ol_c}/child.html"></iframe>
<script>
var got = {{}};
try {{
  localStorage.setItem('k', 'top_v');
  sessionStorage.setItem('k', 'top_v');
  document.cookie = 'ck=top';
  var req = indexedDB.open('iso_db', 1);
  req.onupgradeneeded = function() {{ req.result.createObjectStore('s'); }};
  var bc = new BroadcastChannel('iso');
  setTimeout(function() {{ bc.postMessage('ping'); }}, 10);
}} catch (err) {{
  var de = document.createElement('div'); de.id = 'done'; de.textContent = 'TOP_ERR=' + err; document.body.appendChild(de);
}}
window.addEventListener('message', function(e) {{
  var s = String(e.data);
  if (s.indexOf('127.0.0.1:{port_b}') !== -1) got.p = s.split(',').slice(1).join(',');
  if (s.indexOf('localhost:{port_b}') !== -1) got.h = s.split(',').slice(1).join(',');
  if (got.p && got.h) {{
    var d = document.createElement('div'); d.id = 'done';
    d.textContent = 'p=[' + got.p + ']|h=[' + got.h + ']|topHasChild=' + (localStorage.getItem('child_k') !== null);
    document.body.appendChild(d);
  }}
}});
setTimeout(function() {{
  if (!document.getElementById('done')) {{
    var d = document.createElement('div'); d.id = 'done';
    d.textContent = 'PARTIAL p=' + got.p + ' h=' + got.h;
    document.body.appendChild(d);
  }}
}}, 500);
</script></body>"#
                );
                ("200 OK".to_owned(), "text/html".to_owned(), body)
            } else {
                ("404 Not Found".to_owned(), "text/plain".to_owned(), "nf".to_owned())
            }
        })
        .await;
        assert_both_modes(
            &format!("{oa}/parent.html"),
            "p=[ls=null,ss=null,ck=false,idb=false,bc=false]|h=[ls=null,ss=null,ck=true,idb=false,bc=false]|topHasChild=false",
            "item2",
        )
        .await;
        srv_a.abort();
        srv_b.abort();
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn regression_item3_html_structured_clone_all_channels() {
        let (oa, _pa, srv_a) = spawn_http_router(|path, _req| {
            let p = path.split('?').next().unwrap_or("/");
            if p == "/clone.html" {
                let body = r#"<!doctype html><body><script>
function checkPayload(c) {
  var ok = [];
  ok.push(c.dt instanceof Date && c.dt.getTime() === 1700000000000);
  ok.push(c.re instanceof RegExp && c.re.source === 'abc' && c.re.flags === 'gi');
  ok.push(c.mp instanceof Map && c.mp.get('self') === c.mp);
  ok.push(c.st instanceof Set && c.st.has(c.st));
  ok.push(c.er instanceof TypeError && c.er.message === 'boom');
  ok.push(typeof c.bb === 'object' && c.bb.valueOf() === true);
  ok.push(typeof c.bn === 'object' && c.bn.valueOf() === 42);
  ok.push(typeof c.bs === 'object' && c.bs.valueOf() === 'hi');
  ok.push(typeof c.bi === 'bigint' && c.bi === 12345678901234567890n);
  ok.push(typeof c.bbi === 'object' && c.bbi.valueOf() === 9n);
  ok.push(c.v1.buffer === c.v2.buffer && c.v1[0] === 7 && c.v2.getUint8(1) === 8);
  ok.push(c.sp.length === 3 && !(1 in c.sp) && c.sp[2] === 'z');
  ok.push(c.bl.size === 3 && c.bl.type === 'text/plain');
  ok.push(c.fl.name === 'a.txt' && c.fl.size === 2);
  ok.push(c.im.width === 1 && c.im.height === 1 && c.im.data[0] === 255);
  return ok.every(Boolean) ? 'true' : ok.map(function(x,i){return x?'':i;}).filter(Boolean).join(',');
}
function makePayload() {
  var mp = new Map(); mp.set('self', mp);
  var st = new Set(); st.add(st);
  var ab = new Uint8Array([7, 8, 9, 10]).buffer;
  var sp = []; sp[0] = 'a'; sp[2] = 'z';
  return {
    dt: new Date(1700000000000), re: /abc/gi, mp: mp, st: st,
    er: new TypeError('boom'),
    bb: new Boolean(true), bn: new Number(42), bs: new String('hi'),
    bi: 12345678901234567890n, bbi: Object(9n),
    v1: new Uint8Array(ab, 0, 2), v2: new DataView(ab, 0, 4),
    sp: sp, bl: new Blob(['hey'], { type: 'text/plain' }),
    fl: new File(['ok'], 'a.txt', { type: 'text/plain', lastModified: 100 }),
    im: { width: 1, height: 1, data: new Uint8ClampedArray([255, 0, 0, 255]) }
  };
}
var res = {};
var finish = function() {
  if (res.mc !== undefined && res.pm !== undefined && res.wk !== undefined) {
    if (document.getElementById('done')) return;
    var d = document.createElement('div'); d.id = 'done';
    d.textContent = 'sc=' + res.sc + '|dt=' + res.dtErr + '|fn=' + res.fnErr + '|hs=' + res.hs + '|mc=' + res.mc + '|pm=' + res.pm + '|wk=' + res.wk;
    document.body.appendChild(d);
  }
};
try {
  res.sc = checkPayload(structuredClone(makePayload()));
  var dtErr = 'none';
  var tbuf = new Uint8Array([1, 2]).buffer;
  structuredClone(tbuf, { transfer: [tbuf] });
  try { structuredClone(tbuf, { transfer: [tbuf] }); } catch (e) { dtErr = e && e.name; }
  var fnErr = 'none';
  try { structuredClone(function() {}); } catch (e) { fnErr = e && e.name; }
  res.dtErr = dtErr === 'DataCloneError' && tbuf.byteLength === 0;
  res.fnErr = fnErr === 'DataCloneError';
  history.replaceState(makePayload(), '');
  res.hs = checkPayload(history.state);
  var mc = new MessageChannel();
  mc.port1.onmessage = function(e) { res.mc = checkPayload(e.data); finish(); };
  mc.port2.postMessage(makePayload());
  window.addEventListener('message', function(e) { if (e.data && e.data.dt) { res.pm = checkPayload(e.data); finish(); } });
  window.postMessage(makePayload(), '*');
  var wAlive = false;
  setTimeout(function() {
    var wurl = URL.createObjectURL(new Blob(['postMessage("ALIVE");onmessage=function(e){postMessage(e.data);};'], { type: 'text/javascript' }));
    var w = new Worker(wurl);
    w.onmessage = function(e) { if (e.data === 'ALIVE') { wAlive = true; return; } res.wk = checkPayload(e.data); finish(); w.terminate(); };
    w.onerror = function(e) { res.wk = 'ERR:' + (e && e.message); finish(); w.terminate(); };
    w.postMessage(makePayload());
  }, 20);
  setTimeout(function() {
    finish();
    if (!document.getElementById('done')) {
      var d = document.createElement('div'); d.id = 'done';
      d.textContent = 'PARTIAL ' + JSON.stringify({sc:res.sc,dt:res.dtErr,fn:res.fnErr,hs:res.hs,mc:res.mc,pm:res.pm,wk:res.wk,wAlive:wAlive});
      document.body.appendChild(d);
    }
  }, 3000);
} catch (err) {
  var d = document.createElement('div'); d.id = 'done';
  d.textContent = 'ERR=' + err;
  document.body.appendChild(d);
}
</script></body>"#.to_owned();
                ("200 OK".to_owned(), "text/html".to_owned(), body)
            } else {
                ("404 Not Found".to_owned(), "text/plain".to_owned(), "nf".to_owned())
            }
        })
        .await;
        assert_both_modes(
            &format!("{oa}/clone.html"),
            "sc=true|dt=true|fn=true|hs=true|mc=true|pm=true|wk=true",
            "item3",
        )
        .await;
        srv_a.abort();
    }

    #[allow(clippy::too_many_lines)]
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn regression_item4_cookie_referrer_get_root_node_timers_content_window() {
        let (ob, _pb, srv_b) = spawn_http_router(|path, _req| {
            let p = path.split('?').next().unwrap_or("/");
            let body = match p {
                "/ref_x.html" => r#"<!doctype html><body><script>
try { window.parent.postMessage('rx=' + document.referrer, '*'); } catch (e) { window.parent.postMessage('rx=ERR:' + e, '*'); }
</script></body>"#
                    .to_owned(),
                "/nav_x.html" => r#"<!doctype html><body><script>
try { window.parent.postMessage('navReady', '*'); } catch (e) { window.parent.postMessage('navErr=' + e, '*'); }
</script></body>"#
                    .to_owned(),
                _ => "nf".to_owned(),
            };
            ("200 OK".to_owned(), "text/html".to_owned(), body)
        })
        .await;
        let ob_for_a = ob.clone();
        let (oa, _pa, srv_a) = spawn_http_router(move |path, _req| {
            let p = path.split('?').next().unwrap_or("/");
            let body = match p {
                "/main_dom.html" => format!(
                    r#"<!doctype html><body>
<iframe id="same" src="/ref_same.html"></iframe>
<iframe id="xorig" src="{ob_for_a}/ref_x.html"></iframe>
<script>
var out = {{}};
out.ckEmpty = document.cookie === '';
out.topRef = document.referrer === '';
var det = document.createElement('div');
out.grDet = det.getRootNode() === det;
var con = document.createElement('div'); document.body.appendChild(con);
out.grCon = con.getRootNode() === document;
var host = document.createElement('div'); document.body.appendChild(host);
var sr = host.attachShadow({{ mode: 'open' }});
var inner = document.createElement('span'); sr.appendChild(inner);
out.grSr = inner.getRootNode() === sr;
out.grComp = inner.getRootNode({{ composed: true }}) === document;
window.addEventListener('message', function(e) {{
  var s = String(e.data);
  if (s.indexOf('rs=') === 0) out.rs = s.slice(3);
  if (s.indexOf('rx=') === 0) out.rx = s.slice(3);
  if (out.rs !== undefined && out.rx !== undefined) {{
    var d = document.createElement('div'); d.id = 'done';
    d.textContent = [
      'ck=' + out.ckEmpty, 'tr=' + out.topRef,
      'gr=' + (out.grDet && out.grCon && out.grSr && out.grComp),
      'rs=' + (out.rs === location.href),
      'rx=' + (out.rx === location.origin + '/')
    ].join('|');
    document.body.appendChild(d);
  }}
}});
</script></body>"#
                ),
                "/main_timers.html" => r#"<!doctype html><body>
<iframe src="/ref_same.html"></iframe>
<script>
window._tOk = false; window._iCnt = 0; window._iid = null;
setTimeout("window._tOk = true;", 0);
window._iid = setInterval("window._iCnt++; if (window._iCnt >= 2) clearInterval(window._iid);", 5);
window.addEventListener('message', function(e) {
  if (String(e.data).indexOf('ifTimer=') === 0) {
    setTimeout(function() {
      var d = document.createElement('div'); d.id = 'done';
      d.textContent = 't=' + (window._tOk && window._iCnt >= 2 && e.data === 'ifTimer=true');
      document.body.appendChild(d);
    }, 60);
  }
});
</script></body>"#
                    .to_owned(),
                "/main_cw.html" => format!(
                    r#"<!doctype html><body>
<iframe id="nav" src="/nav_same.html"></iframe>
<script>
var navFrame = document.getElementById('nav');
var wBefore = navFrame.contentWindow;
window.addEventListener('message', function(e) {{
  if (e.data === 'sameReady') {{ navFrame.src = '{ob_for_a}/nav_x.html'; }}
  if (e.data === 'navReady') {{
    var wAfter = navFrame.contentWindow;
    var sec = false; try {{ wBefore.document; }} catch (err) {{ sec = err && err.name === 'SecurityError'; }}
    var d = document.createElement('div'); d.id = 'done';
    d.textContent = 'cw=' + ((wBefore === wAfter) && sec && (wBefore.closed === false) && (navFrame.contentDocument === null));
    document.body.appendChild(d);
  }}
}});
</script></body>"#
                ),
                "/main_noref.html" => format!(
                    r#"<!doctype html><head><meta name="referrer" content="no-referrer"></head><body>
<iframe src="{ob_for_a}/ref_x.html"></iframe>
<script>
window.addEventListener('message', function(e) {{
  var d = document.createElement('div'); d.id = 'done';
  d.textContent = 'rn=' + (e.data === 'rx=');
  document.body.appendChild(d);
}});
</script></body>"#
                ),
                "/ref_same.html" => r#"<!doctype html><body><script>
window._ifOk = false;
setTimeout("window._ifOk = true; window.parent.postMessage('ifTimer=' + window._ifOk, '*');", 0);
window.parent.postMessage('rs=' + document.referrer, '*');
</script></body>"#
                    .to_owned(),
                "/nav_same.html" => r#"<!doctype html><body><script>window.parent.postMessage('sameReady', '*');</script></body>"#
                    .to_owned(),
                _ => "nf".to_owned(),
            };
            ("200 OK".to_owned(), "text/html".to_owned(), body)
        })
        .await;
        assert_both_modes(&format!("{oa}/main_noref.html"), "rn=true", "item4-noref").await;
        assert_both_modes(
            &format!("{oa}/main_dom.html"),
            "ck=true|tr=true|gr=true|rs=true|rx=true",
            "item4-dom",
        )
        .await;
        assert_both_modes(&format!("{oa}/main_timers.html"), "t=true", "item4-timers").await;
        assert_both_modes(&format!("{oa}/main_cw.html"), "cw=true", "item4-cw").await;
        srv_a.abort();
        srv_b.abort();
    }

    async fn spawn_http_router_headers<F>(handler: F) -> (String, u16, tokio::task::JoinHandle<()>)
    where
        F: Fn(String, String) -> (String, Vec<(String, String)>, String) + Send + Sync + 'static,
    {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind router");
        let port = listener.local_addr().expect("router addr").port();
        let origin = format!("http://127.0.0.1:{port}");
        let handler = Arc::new(handler);
        let task = tokio::spawn(async move {
            loop {
                let Ok((mut s, _)) = listener.accept().await else {
                    break;
                };
                let handler = Arc::clone(&handler);
                tokio::spawn(async move {
                    let mut buf = [0u8; 4096];
                    let n = s.read(&mut buf).await.unwrap_or(0);
                    let req = String::from_utf8_lossy(&buf[..n]);
                    let path = req
                        .lines()
                        .next()
                        .and_then(|l| l.split_whitespace().nth(1))
                        .unwrap_or("/")
                        .to_owned();
                    let (status, headers, body) = handler(path, req.into_owned());
                    let mut resp = format!("HTTP/1.1 {status}\r\n");
                    for (k, v) in headers {
                        resp.push_str(&format!("{k}: {v}\r\n"));
                    }
                    resp.push_str(&format!(
                        "Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    ));
                    let _ = s.write_all(resp.as_bytes()).await;
                    let _ = s.shutdown().await;
                });
            }
        });
        (origin, port, task)
    }

    #[allow(clippy::too_many_lines)]
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn regression_item1_callbacks_in_registering_frame_and_removed_iframe() {
        let (ob, _pb, srv_b) = spawn_http_router(|path, _req| {
            let p = path.split('?').next().unwrap_or("/");
            match p {
                "/x.json" => (
                    "200 OK".to_owned(),
                    "application/json".to_owned(),
                    r#"{"ok":1}"#.to_owned(),
                ),
                "/w.js" => (
                    "200 OK".to_owned(),
                    "application/javascript".to_owned(),
                    "self.onmessage=function(e){self.postMessage(e.data);};".to_owned(),
                ),
                "/child.html" => (
                    "200 OK".to_owned(),
                    "text/html".to_owned(),
                    r#"<!doctype html><head><title>CT</title></head><body><div id="m"></div><div id="r"></div><script>
var results = {};
var diffs = [];
var expected = ['mo','wk','mc','bc','idb','xhr','fr','io','ro','ric','ce','rs','ab','to'];
function check(name) {
  var titleOk = document.title === 'CT';
  var secVarOk = typeof window.secretVar === 'undefined';
  var secParOk = false;
  try { var d = window.parent.document; } catch (e) { secParOk = !!(e && e.name === 'SecurityError'); }
  if (!titleOk || !secVarOk || !secParOk) {
    diffs.push('DIFF:' + name + ':t=' + document.title + ',sv=' + typeof window.secretVar + ',sp=' + secParOk);
  }
  results[name] = true;
  if (Object.keys(results).length === expected.length) {
    var msg = diffs.length === 0 ? 'OK:' + expected.length : diffs.join(';');
    window.parent.postMessage(msg, '*');
  }
}
var mEl = document.getElementById('m');
new MutationObserver(function() { check('mo'); }).observe(mEl, { childList: true });
mEl.appendChild(document.createElement('span'));
try {
  var w = new Worker('/w.js');
  w.onmessage = function() { check('wk'); };
  w.postMessage('ping');
} catch (_) { check('wk'); }
var ch = new MessageChannel();
ch.port1.onmessage = function() { check('mc'); };
ch.port2.postMessage('hi');
var bc1 = new BroadcastChannel('axp-cb-test');
var bc2 = new BroadcastChannel('axp-cb-test');
bc1.onmessage = function() { check('bc'); };
bc2.postMessage('bc');
var req = indexedDB.open('axp_cb_db', 1);
req.onsuccess = function() { check('idb'); };
req.onerror = function() { check('idb'); };
var xhr = new XMLHttpRequest();
xhr.open('GET', '/x.json', true);
xhr.onload = function() { check('xhr'); };
xhr.send();
var fr = new FileReader();
fr.onload = function() { check('fr'); };
fr.readAsText(new Blob(['hello']));
var io = new IntersectionObserver(function() { check('io'); });
io.observe(document.getElementById('r'));
var ro = new ResizeObserver(function() { check('ro'); });
ro.observe(document.getElementById('r'));
requestIdleCallback(function() { check('ric'); });
customElements.define('cb-el', class extends HTMLElement { connectedCallback() { check('ce'); } });
document.body.appendChild(document.createElement('cb-el'));
var rs = new ReadableStream({ start: function(c) { c.enqueue('v'); c.close(); } });
rs.getReader().read().then(function() { check('rs'); });
var ac = new AbortController();
ac.signal.addEventListener('abort', function() { check('ab'); });
ac.abort();
setTimeout(function() { check('to'); }, 0);
</script></body>"#
                        .to_owned(),
                ),
                "/removed.html" => (
                    "200 OK".to_owned(),
                    "text/html".to_owned(),
                    r#"<!doctype html><body><script>
setTimeout(function() { window.parent.postMessage('LEAKED', '*'); }, 40);
window.parent.postMessage('REM_ARMED', '*');
</script></body>"#
                        .to_owned(),
                ),
                _ => (
                    "404 Not Found".to_owned(),
                    "text/plain".to_owned(),
                    "nf".to_owned(),
                ),
            }
        })
        .await;
        let ob_for_a = ob.clone();
        let (oa, _pa, srv_a) = spawn_http_router(move |path, _req| {
            let p = path.split('?').next().unwrap_or("/");
            let body = match p {
                "/main.html" => format!(
                    r#"<!doctype html><head><title>PT</title></head><body>
<iframe id="f1" src="{ob_for_a}/child.html"></iframe>
<iframe id="f2" src="{ob_for_a}/removed.html"></iframe>
<script>
window.secretVar = 'TOP_SECRET';
var childRes = null;
var leaked = false;
var remDone = false;
function finish() {{
  if (childRes !== null && remDone) {{
    var d = document.createElement('div'); d.id = 'done';
    d.textContent = childRes + '|leaked=' + leaked;
    document.body.appendChild(d);
  }}
}}
window.addEventListener('message', function(e) {{
  if (e.data === 'REM_ARMED') {{
    var f2 = document.getElementById('f2');
    if (f2 && f2.parentNode) f2.parentNode.removeChild(f2);
    setTimeout(function() {{ remDone = true; finish(); }}, 90);
  }} else if (e.data === 'LEAKED') {{
    leaked = true;
  }} else if (typeof e.data === 'string' && (e.data.indexOf('OK:') === 0 || e.data.indexOf('DIFF:') === 0)) {{
    childRes = e.data;
    finish();
  }}
}});
</script></body>"#
                ),
                _ => "nf".to_owned(),
            };
            ("200 OK".to_owned(), "text/html".to_owned(), body)
        })
        .await;
        assert_both_modes(
            &format!("{oa}/main.html"),
            "OK:14|leaked=false",
            "item1-callbacks",
        )
        .await;
        srv_a.abort();
        srv_b.abort();
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn regression_item2_structured_clone_edge_cases() {
        let (origin, _port, srv) = spawn_http_router(|path, _req| {
            let p = path.split('?').next().unwrap_or("/");
            if p == "/sc.html" {
                let body = r#"<!doctype html><body><script>
var fails = [];
function ok(c, n) { if (!c) fails.push(n); }
function deep(n) { var o = { leaf: 1 }; for (var i = 0; i < n; i++) o = { n: o }; return o; }
function dl(o) { var d = 0; while (o && o.n) { d++; o = o.n; } return d; }
ok(dl(structuredClone(deep(10000))) === 10000, 'depth10k');
var ls = '\ud800x';
var cls = structuredClone(ls);
ok(cls.length === 2 && cls.charCodeAt(0) === 0xd800 && cls.charCodeAt(1) === 120, 'loneSurrStr');
var ko = {}; ko['\ud800'] = 1;
var cko = structuredClone(ko);
ok(cko['\ud800'] === 1 && Object.keys(cko)[0].charCodeAt(0) === 0xd800, 'loneSurrKey');
var nul = structuredClone('a\0b');
ok(nul.length === 3 && nul.charCodeAt(1) === 0, 'nulStr');
var a = [1, , 3]; a.x = 9;
var qa = structuredClone(a);
ok(qa.length === 3 && !(1 in qa) && qa.x === 9, 'sparseExtra');
var po = JSON.parse('{"__proto__":{"z":1}}');
var qp = structuredClone(po);
ok(Object.getOwnPropertyNames(qp).indexOf('__proto__') !== -1 && qp.z === undefined, 'protoOwn');
var symErr = '';
try { structuredClone(Object(Symbol())); } catch (e) { symErr = e && e.name; }
ok(symErr === 'DataCloneError', 'symObj');
var buf = new ArrayBuffer(8);
new Uint8Array(buf)[0] = 42;
var cbuf = structuredClone(buf, { transfer: new Set([buf]) });
ok(buf.byteLength === 0 && new Uint8Array(cbuf)[0] === 42, 'iterTransfer');
var origMapSet = Map.prototype.set;
Map.prototype.set = function() { throw new Error('POISON'); };
var m = new Map();
origMapSet.call(m, 'k', 7);
delete window.Map;
var cm = structuredClone(m);
Map.prototype.set = origMapSet;
ok(cm.get('k') === 7, 'patchedMap');
ok(typeof __axp_clone_helpers === 'undefined', 'noGlobalHelpers');
var mc1 = new MessageChannel();
var scPort = structuredClone(mc1.port1, { transfer: [mc1.port1] });
var portOk = false;
var mc2 = new MessageChannel();
function finishSc() {
  var d = document.createElement('div'); d.id = 'done';
  d.textContent = fails.length === 0 && portOk && !!scPort ? 'OK' : fails.join(',') + '|port=' + portOk;
  document.body.appendChild(d);
}
window.addEventListener('message', function(e) {
  if (e.data === 'ports') {
    var tp = e.ports && e.ports[0];
    if (!tp) { finishSc(); return; }
    tp.onmessage = function(ev) {
      portOk = ev.data === 'go';
      finishSc();
    };
    mc2.port2.postMessage('go');
  }
});
window.postMessage('ports', '*', [mc2.port1]);
</script></body>"#
                    .to_owned();
                ("200 OK".to_owned(), "text/html".to_owned(), body)
            } else {
                ("404 Not Found".to_owned(), "text/plain".to_owned(), "nf".to_owned())
            }
        })
        .await;
        assert_both_modes(&format!("{origin}/sc.html"), "OK", "item2-structured-clone").await;
        srv.abort();
    }

    #[allow(clippy::too_many_lines)]
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn regression_item3_cookie_jar_bidirectional_sync() {
        let (ob, _pb, srv_b) = spawn_http_router_headers(|path, req| {
            let p = path.split('?').next().unwrap_or("/");
            let cookie_hdr = req
                .lines()
                .find(|l| l.to_ascii_lowercase().starts_with("cookie:"))
                .map(|l| l[7..].trim().to_owned())
                .unwrap_or_default();
            if p == "/cookie" {
                (
                    "200 OK".to_owned(),
                    vec![("Content-Type".to_owned(), "text/plain".to_owned())],
                    cookie_hdr,
                )
            } else if p == "/pageb.html" {
                let body = r#"<!doctype html><body><script>
fetch('/cookie').then(function(r){return r.text();}).then(function(txt){
  window.parent.postMessage('B:' + document.cookie + '|' + txt, '*');
});
</script></body>"#
                    .to_owned();
                (
                    "200 OK".to_owned(),
                    vec![("Content-Type".to_owned(), "text/html".to_owned())],
                    body,
                )
            } else {
                (
                    "404 Not Found".to_owned(),
                    vec![("Content-Type".to_owned(), "text/plain".to_owned())],
                    "nf".to_owned(),
                )
            }
        })
        .await;
        let ob_for_a = ob.clone();
        let (oa, _pa, srv_a) = spawn_http_router_headers(move |path, req| {
            let p = path.split('?').next().unwrap_or("/");
            let cookie_hdr = req
                .lines()
                .find(|l| l.to_ascii_lowercase().starts_with("cookie:"))
                .map(|l| l[7..].trim().to_owned())
                .unwrap_or_default();
            match p {
                "/setc" => (
                    "200 OK".to_owned(),
                    vec![
                        ("Content-Type".to_owned(), "text/plain".to_owned()),
                        ("Set-Cookie".to_owned(), "h1=a; Path=/".to_owned()),
                        ("Set-Cookie".to_owned(), "h2=b; Path=/; HttpOnly".to_owned()),
                    ],
                    "ok".to_owned(),
                ),
                "/cookie" => (
                    "200 OK".to_owned(),
                    vec![("Content-Type".to_owned(), "text/plain".to_owned())],
                    cookie_hdr,
                ),
                "/index.html" => {
                    let body = format!(
                        r#"<!doctype html><body><script>
var fails = [];
function ok(c, n) {{ if (!c) fails.push(n); }}
ok(document.cookie.indexOf('doc=1') !== -1, 'pageSetCookie');
document.cookie = 'js1=x; path=/';
document.cookie = 'other=1; path=/other';
document.cookie = 'ho=1; path=/; HttpOnly';
document.cookie = 'fd=1; domain=example.com; path=/';
ok(document.cookie.indexOf('other=1') === -1, 'pathOtherHidden');
ok(document.cookie.indexOf('ho=1') === -1, 'scriptHttpOnlyIgnored');
ok(document.cookie.indexOf('fd=1') === -1, 'foreignDomainRefused');
fetch('/cookie').then(function(r){{return r.text();}}).then(function(c1){{
  ok(c1.indexOf('js1=x') !== -1, 'js1SentInFetch');
  return fetch('/setc');
}}).then(function(){{
  ok(document.cookie.indexOf('h1=a') !== -1, 'h1Visible');
  ok(document.cookie.indexOf('h2=b') === -1, 'h2Hidden');
  return fetch('/cookie');
}}).then(function(r){{return r.text();}}).then(function(c2){{
  ok(c2.indexOf('h2=b') !== -1, 'h2SentInFetch');
  document.cookie = 'js1=; max-age=0; path=/';
  ok(document.cookie.indexOf('js1=x') === -1, 'js1ExpiredDoc');
  return fetch('/cookie');
}}).then(function(r){{return r.text();}}).then(function(c3){{
  ok(c3.indexOf('js1=x') === -1, 'js1ExpiredFetch');
  window.addEventListener('message', function(e) {{
    var s = String(e.data);
    if (s.indexOf('B:') === 0) {{
      var parts = s.slice(2).split('|');
      ok(parts[0].indexOf('h1=a') !== -1 && parts[0].indexOf('doc=1') !== -1, 'portBDoc');
      ok(parts[1].indexOf('h2=b') !== -1, 'portBFetch');
      var d = document.createElement('div'); d.id = 'done';
      d.textContent = fails.length === 0 ? 'OK' : fails.join(',');
      document.body.appendChild(d);
    }}
  }});
  var f = document.createElement('iframe');
  f.src = '{ob_for_a}/pageb.html';
  document.body.appendChild(f);
}});
</script></body>"#
                    );
                    (
                        "200 OK".to_owned(),
                        vec![
                            ("Content-Type".to_owned(), "text/html".to_owned()),
                            ("Set-Cookie".to_owned(), "doc=1; Path=/".to_owned()),
                        ],
                        body,
                    )
                }
                _ => (
                    "404 Not Found".to_owned(),
                    vec![("Content-Type".to_owned(), "text/plain".to_owned())],
                    "nf".to_owned(),
                ),
            }
        })
        .await;
        assert_both_modes(&format!("{oa}/index.html"), "OK", "item3-cookies").await;
        srv_a.abort();
        srv_b.abort();
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn regression_item4_per_document_history_state() {
        let (ob, _pb, srv_b) = spawn_http_router(|path, _req| {
            let p = path.split('?').next().unwrap_or("/");
            if p == "/child.html" {
                (
                    "200 OK".to_owned(),
                    "text/html".to_owned(),
                    r#"<!doctype html><body><script>
var initialNull = history.state === null;
history.replaceState({ s: 'CSTATE' }, '');
var childVal = history.state && history.state.s;
window.parent.postMessage('H:' + initialNull + ':' + childVal, '*');
</script></body>"#
                        .to_owned(),
                )
            } else {
                (
                    "404 Not Found".to_owned(),
                    "text/plain".to_owned(),
                    "nf".to_owned(),
                )
            }
        })
        .await;
        let ob_for_a = ob.clone();
        let (oa, _pa, srv_a) = spawn_http_router(move |path, _req| {
            let p = path.split('?').next().unwrap_or("/");
            if p == "/parent.html" {
                let body = format!(
                    r#"<!doctype html><body>
<script>history.replaceState({{ s: 'PSTATE' }}, '');</script>
<iframe src="{ob_for_a}/child.html"></iframe>
<script>
window.addEventListener('message', function(e) {{
  var p = history.state && history.state.s;
  var d = document.createElement('div'); d.id = 'done';
  d.textContent = String(e.data) + '|P:' + p;
  document.body.appendChild(d);
}});
</script></body>"#
                );
                ("200 OK".to_owned(), "text/html".to_owned(), body)
            } else {
                (
                    "404 Not Found".to_owned(),
                    "text/plain".to_owned(),
                    "nf".to_owned(),
                )
            }
        })
        .await;
        assert_both_modes(
            &format!("{oa}/parent.html"),
            "H:true:CSTATE|P:PSTATE",
            "item4-history-state",
        )
        .await;
        srv_a.abort();
        srv_b.abort();
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn regression_item5_fourteen_callback_events() {
        let (origin, _port, srv) = spawn_http_router_headers(|path, _req| {
            let p = path.split('?').next().unwrap_or("/");
            match p {
                "/m.js" => (
                    "200 OK".to_owned(),
                    vec![("Content-Type".to_owned(), "application/javascript".to_owned())],
                    "window._hit('module');".to_owned(),
                ),
                "/es" => (
                    "200 OK".to_owned(),
                    vec![("Content-Type".to_owned(), "text/event-stream".to_owned())],
                    "data: ok\n\n".to_owned(),
                ),
                "/m_one.html" => (
                    "200 OK".to_owned(),
                    vec![("Content-Type".to_owned(), "text/html".to_owned())],
                    r#"<!doctype html><body><div id="io"></div><div id="sh"></div><script>
var hits = {};
var need = ['ric','io','inline-script','img-onerror','hashchange','window-error','onerror','rejection','attrChanged','slotchange','module','ws','es','reader'];
var doneSent = false;
function emitDone(txt) {
  if (doneSent) return;
  doneSent = true;
  var d = document.createElement('div'); d.id = 'done';
  d.textContent = txt;
  document.body.appendChild(d);
}
window._hit = function(n) {
  hits[n] = (hits[n] || 0) + 1;
  if (Object.keys(hits).length === need.length) {
    emitDone('OK:' + Object.keys(hits).length);
  }
};
setTimeout(function() {
  var missing = [];
  for (var i = 0; i < need.length; i++) if (!hits[need[i]]) missing.push(need[i]);
  emitDone(missing.length === 0 ? 'OK:' + Object.keys(hits).length : 'MISS:' + missing.join(','));
}, 1500);
requestIdleCallback(function() { window._hit('ric'); });
new IntersectionObserver(function() { window._hit('io'); }).observe(document.getElementById('io'));
var s = document.createElement('script');
s.textContent = "window._hit('inline-script');";
document.body.appendChild(s);
var img = document.createElement('img');
img.onerror = function() { window._hit('img-onerror'); };
img.src = '/missing.png';
document.body.appendChild(img);
window.addEventListener('hashchange', function() { window._hit('hashchange'); });
location.hash = '#go';
window.addEventListener('error', function() { window._hit('window-error'); });
window.onerror = function() { window._hit('onerror'); };
setTimeout(function() { throw new Error('boom'); }, 0);
window.addEventListener('unhandledrejection', function() { window._hit('rejection'); });
Promise.reject('rej');
customElements.define('ev-ce', class extends HTMLElement {
  static get observedAttributes() { return ['data-x']; }
  attributeChangedCallback() { window._hit('attrChanged'); }
});
var ce = document.createElement('ev-ce');
document.body.appendChild(ce);
ce.setAttribute('data-x', '1');
var sh = document.getElementById('sh');
var sr = sh.attachShadow({ mode: 'open' });
var sl = document.createElement('slot');
sl.addEventListener('slotchange', function() { window._hit('slotchange'); });
sr.appendChild(sl);
sh.appendChild(document.createElement('span'));
var m = document.createElement('script');
m.type = 'module';
m.src = '/m.js';
document.body.appendChild(m);
var ws = new WebSocket('ws://127.0.0.1:' + location.port + '/ws');
ws.onerror = function() { window._hit('ws'); };
ws.onopen = function() { window._hit('ws'); };
var es = new EventSource('/es');
es.onmessage = function() { window._hit('es'); };
es.onerror = function() { window._hit('es'); };
var rs = new ReadableStream({ start: function(c) { c.enqueue('r'); c.close(); } });
rs.getReader().read().then(function() { window._hit('reader'); });
</script></body>"#.to_owned(),
                ),
                _ => ("404 Not Found".to_owned(), vec![("Content-Type".to_owned(), "text/plain".to_owned())], "nf".to_owned()),
            }
        })
        .await;
        assert_both_modes(
            &format!("{origin}/m_one.html"),
            "OK:14",
            "item5-fourteen-events",
        )
        .await;
        srv.abort();
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn regression_non_ascii_cookies_nameless_path_order_and_real_time_max_age() {
        let (origin, _port, srv) = spawn_http_router_headers(|path, req| {
            let p = path.split('?').next().unwrap_or("/");
            let cookie_hdr = req
                .lines()
                .find_map(|line| {
                    let (k, v) = line.split_once(':')?;
                    k.trim()
                        .eq_ignore_ascii_case("cookie")
                        .then(|| v.trim().to_owned())
                })
                .unwrap_or_else(|| "NONE".to_owned());
            match p {
                "/echo" => (
                    "200 OK".to_owned(),
                    vec![
                        ("Content-Type".to_owned(), "text/plain".to_owned()),
                        ("Cache-Control".to_owned(), "no-store".to_owned()),
                    ],
                    cookie_hdr,
                ),
                "/set-utf8" => (
                    "200 OK".to_owned(),
                    vec![
                        ("Content-Type".to_owned(), "text/plain".to_owned()),
                        ("Cache-Control".to_owned(), "no-store".to_owned()),
                        ("Set-Cookie".to_owned(), "srv=café; Path=/".to_owned()),
                    ],
                    "ok".to_owned(),
                ),
                "/n_cookies.html" => (
                    "200 OK".to_owned(),
                    vec![("Content-Type".to_owned(), "text/html".to_owned())],
                    r#"<!doctype html><body><script>
(async () => {
  document.cookie = 'dup=1; path=/';
  document.cookie = 'dup=2; path=/n_cookies.html';
  document.cookie = '=novalue; path=/';
  document.cookie = 'g=é; path=/';
  document.cookie = 'e=😀; path=/';
  document.cookie = 'ttl=1; max-age=60; path=/';
  var dc = document.cookie;
  var dupOrder = dc.indexOf('dup=2') !== -1 && dc.indexOf('dup=1') !== -1 && dc.indexOf('dup=2') < dc.indexOf('dup=1');
  var hasNoVal = dc.indexOf('novalue') !== -1 && dc.indexOf('=novalue') === -1;
  var hasLatin = dc.indexOf('g=é') !== -1;
  var hasTtl = dc.indexOf('ttl=1') !== -1;
  await fetch('/set-utf8');
  var echo = await (await fetch('/echo')).text();
  var echoOk = echo.indexOf('novalue') !== -1 && echo.indexOf('g=é') !== -1 && echo.indexOf('e=😀') !== -1 && echo.indexOf('srv=café') !== -1;
  var d = document.createElement('div');
  d.id = 'done';
  d.textContent = 'dup=' + dupOrder + '|noval=' + hasNoVal + '|latin=' + hasLatin + '|ttl=' + hasTtl + '|echo=' + echoOk;
  document.body.appendChild(d);
})().catch(e => {
  var d = document.createElement('div'); d.id = 'done'; d.textContent = 'ERR:' + e; document.body.appendChild(d);
});
</script></body>"#.to_owned(),
                ),
                _ => (
                    "404 Not Found".to_owned(),
                    vec![("Content-Type".to_owned(), "text/plain".to_owned())],
                    "nf".to_owned(),
                ),
            }
        })
        .await;
        assert_both_modes(
            &format!("{origin}/n_cookies.html"),
            "dup=true|noval=true|latin=true|ttl=true|echo=true",
            "item1-non-ascii-cookies",
        )
        .await;
        srv.abort();
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn regression_inline_module_top_level_await_and_image_constructor() {
        let (origin, _port, srv) = spawn_http_router_headers(|path, _req| {
            let p = path.split('?').next().unwrap_or("/");
            match p {
                "/n_mod_img.html" => (
                    "200 OK".to_owned(),
                    vec![("Content-Type".to_owned(), "text/html".to_owned())],
                    r#"<!doctype html><body><script>
(async () => {
  var i1 = new Image(120, 80);
  var i2 = new Image();
  var imgOk = i1.tagName === 'IMG' && i1.width === 120 && i1.height === 80
    && i2.width === 0 && i2.height === 0
    && (i1 instanceof HTMLImageElement) && (i1 instanceof Image);
  var modRes = await new Promise(r => {
    window.__tlaDone = r;
    var s = document.createElement('script');
    s.type = 'module';
    s.textContent = 'await 0; window.__tlaDone("ran");';
    document.body.appendChild(s);
    setTimeout(() => r('timeout'), 1500);
  });
  var d = document.createElement('div');
  d.id = 'done';
  d.textContent = 'img=' + (imgOk ? 'true' : JSON.stringify([i1.tagName, i1.width, i1.height, i2.width, i2.height, i1 instanceof HTMLImageElement, i1 instanceof Image])) + '|mod=' + modRes;
  document.body.appendChild(d);
})().catch(e => {
  var d = document.createElement('div'); d.id = 'done'; d.textContent = 'ERR:' + e; document.body.appendChild(d);
});
</script></body>"#.to_owned(),
                ),
                _ => (
                    "404 Not Found".to_owned(),
                    vec![("Content-Type".to_owned(), "text/plain".to_owned())],
                    "nf".to_owned(),
                ),
            }
        })
        .await;
        assert_both_modes(
            &format!("{origin}/n_mod_img.html"),
            "img=true|mod=ran",
            "item3-inline-module-and-image",
        )
        .await;
        srv.abort();
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn regression_iframe_cleanup_history_and_inline_scripts_no_leak() {
        let (origin, _port, srv) = spawn_http_router_headers(|path, _req| {
            let p = path.split('?').next().unwrap_or("/");
            match p {
                "/child.html" => (
                    "200 OK".to_owned(),
                    vec![("Content-Type".to_owned(), "text/html".to_owned())],
                    r#"<!doctype html><body><script>
history.pushState({ child: 1 }, '', '/child.html?step=1');
var s = document.createElement('script');
s.textContent = 'window.__childInline = 1;';
document.body.appendChild(s);
window.parent.postMessage('child-ready:' + (history.state && history.state.child), '*');
</script></body>"#.to_owned(),
                ),
                "/n_mem.html" => (
                    "200 OK".to_owned(),
                    vec![("Content-Type".to_owned(), "text/html".to_owned())],
                    r#"<!doctype html><body><script>
history.replaceState({ parent: 99 }, '');
(async () => {
  var ok = 0;
  for (var i = 0; i < 12; i++) {
    await new Promise(resolve => {
      var f = document.createElement('iframe');
      function onMsg(ev) {
        if (ev.data === 'child-ready:1') {
          window.removeEventListener('message', onMsg);
          f.remove();
          ok++;
          resolve();
        }
      }
      window.addEventListener('message', onMsg);
      f.src = '/child.html?i=' + i;
      document.body.appendChild(f);
    });
  }
  var d = document.createElement('div');
  d.id = 'done';
  d.textContent = 'cycles=' + ok + '|parentState=' + (history.state && history.state.parent);
  document.body.appendChild(d);
})().catch(e => {
  var d = document.createElement('div'); d.id = 'done'; d.textContent = 'ERR:' + e; document.body.appendChild(d);
});
</script></body>"#.to_owned(),
                ),
                _ => (
                    "404 Not Found".to_owned(),
                    vec![("Content-Type".to_owned(), "text/plain".to_owned())],
                    "nf".to_owned(),
                ),
            }
        })
        .await;
        assert_both_modes(
            &format!("{origin}/n_mem.html"),
            "cycles=12|parentState=99",
            "item2-iframe-cleanup-cycles",
        )
        .await;
        srv.abort();
    }
}
