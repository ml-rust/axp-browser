//! Live desktop shell launcher pairing an optional host sideband with `axp-browser-shell`.

use std::path::PathBuf;
use std::process::ExitCode;
use std::thread::JoinHandle;
use std::time::Duration;

use axp_browser_engine_core::CoreRenderer;
use axp_browser_host::{ControlArbiter, EngineAdapter, SocketPairAdapter};
use axp_browser_ipc::{FramedTransport, WireInputEvent};
use axp_browser_present::{
    DamageRect, SidebandFrameMeta, ViewerInputEvent, validate_canvas_budget,
};
use axp_browser_proto::{
    ControlPrivilege, DevToolsPerfMetrics, DevToolsSnapshot, ShellControlCommand, WELCOME_URL,
};
use axp_browser_shell::{ShellLaunchConfig, run_desktop_shell};

use crate::desktop_downloads::{self, DesktopDownloads};
use crate::desktop_permissions::{self, DesktopPermissions};
use crate::desktop_transport::{
    BoundControlServer, BoundSidebandListener, DesktopLaunchEndpoints, DesktopSidebandSession,
    DesktopTransportConfig, bind_desktop_endpoints,
};

const DESKTOP_BUILD_ID: &str = concat!("axp-browser-", env!("CARGO_PKG_VERSION"));
const DESKTOP_TAB_ID: u64 = 1;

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

struct DesktopNavState {
    active_frame_id: u64,
    history: Vec<String>,
    history_index: usize,
}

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

async fn navigate_and_push_frame(
    server: &mut DesktopSidebandSession,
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

async fn handle_viewer_input(
    server: &mut DesktopSidebandSession,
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

struct DesktopControlCtx<'a> {
    profile_id: &'a str,
    arbiter: &'a mut ControlArbiter,
    server: &'a mut DesktopSidebandSession,
    adapter: &'a SocketPairAdapter,
    nav_state: &'a mut DesktopNavState,
    downloads: &'a DesktopDownloads,
    permissions: &'a DesktopPermissions,
    apply_update_on_restart: &'a mut bool,
    size: (u32, u32),
    frame_seq: &'a mut u64,
}

async fn handle_desktop_control(
    command: ShellControlCommand,
    ctx: DesktopControlCtx<'_>,
) -> Result<(), String> {
    if desktop_downloads::handle_download_control(&command, &ctx.downloads.manager).await {
        return Ok(());
    }
    if crate::panic_hook::handle_crash_control(&command).await {
        return Ok(());
    }
    if desktop_permissions::handle_permission_control(
        &command,
        ctx.profile_id,
        &ctx.permissions.broker,
        &ctx.permissions.coordinator,
    ) {
        return Ok(());
    }
    let target = match command {
        ShellControlCommand::Navigate { url, .. } => {
            if desktop_downloads::check_http_download_intercept(ctx.downloads, &url)
                .await
                .is_some()
            {
                return Ok(());
            }
            Some((url, None))
        }
        ShellControlCommand::Back { .. } => ctx.nav_state.back_target().map(|(i, u)| (u, Some(i))),
        ShellControlCommand::Forward { .. } => {
            ctx.nav_state.forward_target().map(|(i, u)| (u, Some(i)))
        }
        ShellControlCommand::Reload { .. } => ctx
            .nav_state
            .current_url()
            .map(|u| (u, Some(ctx.nav_state.history_index))),
        ShellControlCommand::ApplyUpdateOnRestart => {
            *ctx.apply_update_on_restart = true;
            None
        }
        other => {
            if let Some(next_gen) = apply_control_command(ctx.arbiter, other)
                && let Err(err) = ctx.adapter.push_control_generation(next_gen).await
            {
                eprintln!("axp-browser desktop: push_control_generation({next_gen}) failed: {err}");
            }
            None
        }
    };
    if let Some((url, hist_idx)) = target {
        ctx.permissions.coordinator.cancel_tab(DESKTOP_TAB_ID, None);
        let _ = navigate_and_push_frame(
            ctx.server,
            ctx.adapter,
            ctx.nav_state,
            &url,
            ctx.size,
            ctx.frame_seq,
            hist_idx,
        )
        .await?;
    }
    Ok(())
}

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

struct DesktopSessionInit {
    adapter: SocketPairAdapter,
    renderer_task: tokio::task::JoinHandle<()>,
    frame_id: u64,
    url: String,
    profile_dir: Option<PathBuf>,
    downloads: desktop_downloads::DesktopDownloads,
    permissions: desktop_permissions::DesktopPermissions,
}

async fn init_desktop_session(
    profile_id: &str,
    target_url: &str,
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
        Ok(a) => a,
        Err(err) => {
            shutdown_renderer(&mut renderer_task).await;
            return Err(err.to_string());
        }
    };
    let nav = match adapter.open_url(DESKTOP_TAB_ID, target_url).await {
        Ok(nav) => nav,
        Err(err) => {
            shutdown_renderer(&mut renderer_task).await;
            return Err(err.to_string());
        }
    };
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
        adapter,
        renderer_task,
        frame_id: nav.frame_id,
        url: nav.url,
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
    let init = match init_desktop_session(&profile_id, &target_url, allow_loopback).await {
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
        &init.adapter,
        &mut renderer_slot,
        init.frame_id,
        init.url,
        width,
        height,
        shutdown,
    )
    .await;

    ctrl_task.abort();
    let _ = ctrl_task.await;
    let _ = init.adapter.close(DESKTOP_TAB_ID).await;
    drop(init.adapter);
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
    adapter: &SocketPairAdapter,
    renderer_task: &mut Option<tokio::task::JoinHandle<()>>,
    frame_id: u64,
    initial_url: String,
    width: u32,
    height: u32,
    mut shutdown: tokio::sync::watch::Receiver<bool>,
) -> Result<(), String> {
    let Some(mut server) = accept_viewer(listener, surface_token, &mut shutdown).await? else {
        return Ok(());
    };

    let (mut arbiter, mut nav_state, mut frame_seq) = (
        ControlArbiter::default(),
        DesktopNavState::new(frame_id, initial_url),
        1u64,
    );
    let (mut dl_open, mut apply_update_on_restart, mut crash_count, mut last_crash_at) =
        (true, false, 0u64, None);
    let url = nav_state.current_url().unwrap_or_default();
    send_captured_frame(
        &mut server,
        adapter,
        nav_state.active_frame_id,
        &url,
        width,
        height,
        frame_seq,
    )
    .await?;

    while !*shutdown.borrow() {
        tokio::select! {
            biased;
            () = wait_for_shutdown(&mut shutdown) => break,
            join_res = async { match renderer_task.as_mut() { Some(t) => t.await, None => std::future::pending().await } } => {
                *renderer_task = None;
                let ev = crate::panic_hook::record_renderer_crash(
                    DESKTOP_TAB_ID,
                    join_res,
                    nav_state.current_url(),
                    &mut crash_count,
                    &mut last_crash_at,
                );
                let _ = server.send_event(&ev).await;
                return Err("renderer task terminated unexpectedly".to_owned());
            }
            input_res = server.recv_input() => match input_res {
                Ok(event) => handle_viewer_input(&mut server, adapter, &mut nav_state, event, (width, height), &mut frame_seq).await?,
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
                        profile_id, arbiter: &mut arbiter, server: &mut server, adapter,
                        nav_state: &mut nav_state, downloads: &downloads, permissions: &permissions,
                        apply_update_on_restart: &mut apply_update_on_restart, size: (width, height), frame_seq: &mut frame_seq,
                    },
                ).await?;
            }
        }
    }
    if apply_update_on_restart {
        desktop_downloads::apply_pending_update_if_staged(profile_dir).await;
    }
    Ok(())
}

async fn send_captured_frame(
    server: &mut DesktopSidebandSession,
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
    let mut devtools = match adapter.query_devtools(frame_id).await {
        Ok(snap) => snap,
        Err(err) => {
            eprintln!("axp-browser desktop: query_devtools({frame_id}) failed: {err}");
            DevToolsSnapshot {
                url: url.to_owned(),
                title: url.to_owned(),
                perf: DevToolsPerfMetrics::default(),
                ..DevToolsSnapshot::default()
            }
        }
    };
    if devtools.url.is_empty() {
        devtools.url = url.to_owned();
    }
    if devtools.title.is_empty() {
        devtools.title = url.to_owned();
    }
    devtools.perf.paint_us = paint_us;
    devtools.perf.frame_bytes = capture.rgba.len() as u64;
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
    server.send_frame(&meta, &capture.rgba).await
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
    use axp_browser_present::TcpSidebandClient;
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
                tab_id: DESKTOP_TAB_ID,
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
