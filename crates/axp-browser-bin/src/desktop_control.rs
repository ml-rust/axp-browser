//! Desktop shell control dispatch, viewer input forwarding, and frame capture helpers.

use std::sync::Arc;

use axp_browser_host::{
    ActorContext, BrowserServerState, EngineAdapter, ExecOptions, HistoryNavKind, LiveTabScheduler,
    SocketPairAdapter,
};
use axp_browser_ipc::WireInputEvent;
use axp_browser_present::{DamageRect, SidebandFrameMeta, ViewerInputEvent};
use axp_browser_proto::{
    DevToolsPerfMetrics, DevToolsSnapshot, HostEvent, ShellControlCommand, state_snapshot_bounded,
};

use crate::desktop::{DESKTOP_WINDOW_ID, active_tab_frame};
use crate::desktop_downloads::{self, DesktopDownloads};
use crate::desktop_permissions;
use crate::desktop_settings::{
    DesktopControlState, NormalizedSetting, normalize_setting_for_host, resolve_default_tab_url,
};
use crate::desktop_transport::DesktopSidebandSession;

/// Borrowed context for handling a single [`ShellControlCommand`] in the desktop host loop.
pub(crate) struct DesktopControlCtx<'a, A: EngineAdapter + 'static = SocketPairAdapter> {
    pub(crate) profile_id: &'a str,
    pub(crate) server: &'a mut DesktopSidebandSession,
    pub(crate) state: &'a Arc<BrowserServerState<A>>,
    pub(crate) scheduler: &'a mut LiveTabScheduler<A>,
    pub(crate) downloads: &'a DesktopDownloads,
    pub(crate) control_state: &'a mut DesktopControlState,
    pub(crate) apply_update_on_restart: &'a mut bool,
    pub(crate) devtools_open: &'a mut bool,
    pub(crate) size: (u32, u32),
    pub(crate) frame_seq: &'a mut u64,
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

async fn push_frame_for<A: EngineAdapter + 'static>(
    server: &mut DesktopSidebandSession,
    state: &BrowserServerState<A>,
    frame_id: u64,
    url: &str,
    size: (u32, u32),
    frame_seq: &mut u64,
    include_devtools: bool,
) -> Result<(), String> {
    *frame_seq = frame_seq.saturating_add(1);
    send_captured_frame(
        server,
        state.adapter(),
        frame_id,
        url,
        size.0,
        size.1,
        *frame_seq,
        include_devtools,
    )
    .await
}

/// Forward a viewer input event to the active tab without blocking on network navigation.
///
/// Returns `Ok(Some((tab_id, url, replace)))` when the input triggered a link/script navigation
/// that the caller should spawn asynchronously via [`LiveTabScheduler::spawn_user_navigation`].
pub(crate) async fn handle_viewer_input<A: EngineAdapter + 'static>(
    server: &mut DesktopSidebandSession,
    state: &BrowserServerState<A>,
    event: ViewerInputEvent,
    size: (u32, u32),
    frame_seq: &mut u64,
    include_devtools: bool,
) -> Result<Option<(u64, String, bool)>, String> {
    if matches!(
        event,
        ViewerInputEvent::AckFrame { .. } | ViewerInputEvent::PointerMove { .. }
    ) {
        return Ok(None);
    }
    let Some(wire_event) = viewer_to_wire_input(event) else {
        return Ok(None);
    };
    let Some((tab_id, frame_id, url)) = active_tab_frame(state).await else {
        return Ok(None);
    };
    let outcome = match state
        .commands()
        .send_input_no_nav(&ActorContext::Human, tab_id, wire_event)
        .await
    {
        Ok(outcome) => outcome,
        Err(err) => {
            eprintln!("axp-browser desktop: send_input_no_nav failed: {err}");
            return Ok(None);
        }
    };
    if let Some(target_url) = outcome.navigate_url {
        return Ok(Some((tab_id, target_url, outcome.navigate_replace)));
    }
    if outcome.applied {
        let (fid, next_url) = active_tab_frame(state)
            .await
            .map_or((frame_id, url), |(_, f, u)| (f, u));
        push_frame_for(
            server,
            state,
            fid,
            &next_url,
            size,
            frame_seq,
            include_devtools,
        )
        .await?;
    }
    Ok(None)
}

/// Dispatch a privileged desktop control command to downloads, crashes, permissions, or tabs.
pub(crate) async fn handle_desktop_control<A: EngineAdapter + 'static>(
    command: ShellControlCommand,
    ctx: DesktopControlCtx<'_, A>,
) -> Result<(), String> {
    if let ShellControlCommand::SetDevToolsOpen { open } = command {
        *ctx.devtools_open = open;
        if open && let Some((_, fid, url)) = active_tab_frame(ctx.state).await {
            push_frame_for(
                ctx.server,
                ctx.state,
                fid,
                &url,
                ctx.size,
                ctx.frame_seq,
                true,
            )
            .await?;
        }
        return Ok(());
    }
    if desktop_downloads::handle_download_control(&command, &ctx.downloads.manager).await {
        return Ok(());
    }
    if crate::panic_hook::handle_crash_control(&command).await {
        return Ok(());
    }
    if desktop_permissions::handle_permission_control(
        &command,
        ctx.profile_id,
        ctx.state.permission_broker(),
        ctx.state.prompt_coordinator(),
    ) {
        return Ok(());
    }
    handle_tab_control(command, ctx).await
}

fn handle_navigation_control<A: EngineAdapter + 'static>(
    command: ShellControlCommand,
    ctx: &mut DesktopControlCtx<'_, A>,
) {
    match command {
        ShellControlCommand::Navigate { tab_id, url } => {
            ctx.state
                .prompt_coordinator()
                .cancel_tab(tab_id, Some(&ctx.downloads.event_tx));
            let state = Arc::clone(ctx.state);
            let probe = ctx.downloads.probe_handle();
            ctx.scheduler
                .spawn_navigation_future(tab_id, move |mut cancel| async move {
                    let intercepted = tokio::select! {
                        biased;
                        () = async {
                            while !*cancel.borrow() {
                                if cancel.changed().await.is_err() {
                                    std::future::pending::<()>().await;
                                }
                            }
                        } => return None,
                        res = desktop_downloads::check_http_download_intercept_probe(&probe, &url) => res,
                    };
                    if intercepted.is_some() || *cancel.borrow() {
                        return None;
                    }
                    match state
                        .commands()
                        .navigate_cancellable(
                            &ActorContext::Human,
                            tab_id,
                            &url,
                            false,
                            &ExecOptions::default(),
                            cancel,
                        )
                        .await
                    {
                        Ok(nav) => nav,
                        Err(err) => {
                            eprintln!("axp-browser desktop: navigate({url}) failed: {err}");
                            None
                        }
                    }
                });
        }
        ShellControlCommand::Back { tab_id } => {
            ctx.state
                .prompt_coordinator()
                .cancel_tab(tab_id, Some(&ctx.downloads.event_tx));
            ctx.scheduler
                .spawn_history_navigation(tab_id, HistoryNavKind::Back);
        }
        ShellControlCommand::Forward { tab_id } => {
            ctx.state
                .prompt_coordinator()
                .cancel_tab(tab_id, Some(&ctx.downloads.event_tx));
            ctx.scheduler
                .spawn_history_navigation(tab_id, HistoryNavKind::Forward);
        }
        ShellControlCommand::Reload { tab_id } => {
            ctx.state
                .prompt_coordinator()
                .cancel_tab(tab_id, Some(&ctx.downloads.event_tx));
            ctx.scheduler
                .spawn_history_navigation(tab_id, HistoryNavKind::Reload);
        }
        _ => {}
    }
}

async fn handle_tab_lifecycle_control<A: EngineAdapter + 'static>(
    command: ShellControlCommand,
    ctx: &mut DesktopControlCtx<'_, A>,
    opts: &ExecOptions,
) -> Option<(u64, String)> {
    match command {
        ShellControlCommand::CreateTab { url } => {
            let fallback_url;
            let target = match url.as_deref() {
                Some(u) if !u.trim().is_empty() => u,
                _ => {
                    fallback_url = resolve_default_tab_url(&ctx.control_state.settings);
                    fallback_url.as_str()
                }
            };
            match ctx
                .state
                .commands()
                .create_tab(
                    &ActorContext::Human,
                    DESKTOP_WINDOW_ID,
                    Some(ctx.profile_id),
                    target,
                    opts,
                )
                .await
            {
                Ok(t) => Some((t.frame_id, t.url)),
                Err(err) => {
                    eprintln!("axp-browser desktop: create_tab({target}) failed: {err}");
                    None
                }
            }
        }
        ShellControlCommand::CloseTab { tab_id } => {
            ctx.scheduler.cancel_tab_navigation(tab_id);
            ctx.state
                .prompt_coordinator()
                .cancel_tab(tab_id, Some(&ctx.downloads.event_tx));
            let closed = match ctx
                .state
                .commands()
                .close_tab(&ActorContext::Human, tab_id, opts)
                .await
            {
                Ok(closed) => closed,
                Err(err) => {
                    eprintln!("axp-browser desktop: close_tab({tab_id}) failed: {err}");
                    return None;
                }
            };
            let next = closed.next_active_tab_id?;
            match ctx.state.get_tab(next).await {
                Ok(t) => Some((t.root_frame_id, t.url)),
                Err(err) => {
                    eprintln!("axp-browser desktop: get_tab({next}) after close failed: {err}");
                    None
                }
            }
        }
        ShellControlCommand::ActivateTab { tab_id } => match ctx
            .state
            .commands()
            .activate_tab(&ActorContext::Human, DESKTOP_WINDOW_ID, tab_id, opts)
            .await
        {
            Ok(t) => Some((t.frame_id, t.url)),
            Err(err) => {
                eprintln!("axp-browser desktop: activate_tab({tab_id}) failed: {err}");
                None
            }
        },
        ShellControlCommand::SwitchWorkspace {
            profile_id,
            workspace_id,
            tab_id,
        } => handle_switch_workspace(profile_id, workspace_id, tab_id, ctx, opts).await,
        _ => None,
    }
}

fn fallback_workspaces_snapshot_json(workspace_id: &str) -> String {
    let payload = serde_json::json!({
        "workspaces": [{
            "id": workspace_id,
            "name": workspace_id,
            "active": true,
        }],
        "total_count": 1,
    });
    serde_json::to_string(&payload).unwrap_or_else(|_| "{}".to_owned())
}

async fn apply_switch_workspace<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    event_tx: Option<&tokio::sync::mpsc::Sender<HostEvent>>,
    workspace_id: &str,
    tab_id: Option<u64>,
    opts: &ExecOptions,
) -> Option<(u64, String)> {
    let switched = state
        .commands()
        .switch_workspace(&ActorContext::Human, workspace_id, opts);
    let rev = state.next_rev();
    let payload = match switched {
        Ok(_) => state
            .build_state_snapshot("state://browser/workspaces")
            .await
            .unwrap_or_else(|| fallback_workspaces_snapshot_json(workspace_id)),
        Err(err) => {
            eprintln!(
                "axp-browser desktop: switch_workspace({workspace_id}) store miss ({err}); broadcasting snapshot"
            );
            fallback_workspaces_snapshot_json(workspace_id)
        }
    };
    let snapshot = state_snapshot_bounded("state://browser/workspaces".to_owned(), rev, payload);
    if let Some(tx) = event_tx {
        let _ = tx.try_send(snapshot);
    } else {
        state.notify_state_changed("state://browser/workspaces", rev);
    }

    let focus_tab = tab_id?;
    match state
        .commands()
        .activate_tab(&ActorContext::Human, DESKTOP_WINDOW_ID, focus_tab, opts)
        .await
    {
        Ok(t) => Some((t.frame_id, t.url)),
        Err(err) => {
            eprintln!(
                "axp-browser desktop: activate_tab({focus_tab}) during SwitchWorkspace failed: {err}"
            );
            None
        }
    }
}

async fn handle_switch_workspace<A: EngineAdapter + 'static>(
    _profile_id: String,
    workspace_id: String,
    tab_id: Option<u64>,
    ctx: &mut DesktopControlCtx<'_, A>,
    opts: &ExecOptions,
) -> Option<(u64, String)> {
    apply_switch_workspace(
        ctx.state,
        Some(&ctx.downloads.event_tx),
        &workspace_id,
        tab_id,
        opts,
    )
    .await
}

async fn apply_settings_update<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    control_state: &mut DesktopControlState,
    event_tx: Option<&tokio::sync::mpsc::Sender<HostEvent>>,
    key: &str,
    value: &str,
) {
    let normalized = match normalize_setting_for_host(key, value) {
        Ok(setting) => setting,
        Err(err) => {
            eprintln!("axp-browser desktop: SettingsUpdate({key}={value}) invalid: {err}");
            return;
        }
    };
    match normalized {
        NormalizedSetting::HostCommand {
            key: host_key,
            value: host_val,
        } => {
            if let Err(err) = state.commands().set_setting(
                &ActorContext::Human,
                host_key,
                host_val.clone(),
                &ExecOptions::default(),
            ) {
                eprintln!("axp-browser desktop: set_setting({host_key}) failed: {err}");
                return;
            }
            control_state.sync_host_setting(host_key, &host_val);
        }
        NormalizedSetting::Desktop(mutation) => {
            control_state.apply_desktop_mutation(&mutation);
            let rev = state.next_rev();
            let payload = control_state.settings_snapshot_json(state);
            let snapshot =
                state_snapshot_bounded("state://browser/settings".to_owned(), rev, payload);
            if let Some(tx) = event_tx {
                let _ = tx.try_send(snapshot);
            } else {
                state.notify_state_changed("state://browser/settings", rev);
            }
        }
    }
}

fn emit_ui_snapshot<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    control_state: &DesktopControlState,
    event_tx: Option<&tokio::sync::mpsc::Sender<HostEvent>>,
    tab_id: Option<u64>,
    window_id: Option<u64>,
) {
    let rev = state.next_rev();
    let payload = control_state.ui_snapshot_json(tab_id, window_id);
    let snapshot = state_snapshot_bounded("state://browser/ui".to_owned(), rev, payload);
    if let Some(tx) = event_tx {
        let _ = tx.try_send(snapshot);
    } else {
        state.notify_state_changed("state://browser/ui", rev);
    }
}

async fn apply_agent_action<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    tab_id: u64,
    action: &str,
) {
    let res = match action {
        "takeover" | "pause" => {
            state
                .mutate_tab(tab_id, |tab| {
                    let next_gen = tab.arbiter.request_human_control();
                    tab.arbiter.finish_takeover();
                    next_gen
                })
                .await
        }
        "resume" => {
            state
                .mutate_tab(tab_id, |tab| tab.arbiter.release_human_control(true))
                .await
        }
        "disconnect" => {
            state
                .mutate_tab(tab_id, |tab| {
                    tab.arbiter.detach();
                    tab.surface_token = None;
                    tab.arbiter.control_generation()
                })
                .await
        }
        other => {
            eprintln!("axp-browser desktop: unsupported AgentControl action `{other}`");
            return;
        }
    };
    match res {
        Ok(next_gen) => {
            if let Err(err) = state.adapter().push_control_generation(next_gen).await {
                eprintln!(
                    "axp-browser desktop: push_control_generation({next_gen}) failed for tab {tab_id}: {err}"
                );
            }
        }
        Err(err) => {
            eprintln!(
                "axp-browser desktop: agent control `{action}` failed for tab {tab_id}: {err}"
            );
        }
    }
}

fn apply_sync_configure<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    enabled: bool,
    backend: &str,
    endpoint: Option<&str>,
    token_ref: Option<&str>,
    allow_loopback_http: bool,
) {
    #[cfg(feature = "sync")]
    {
        match state.subsystems().configure_sync(
            enabled,
            backend,
            endpoint,
            token_ref,
            allow_loopback_http,
        ) {
            Ok(status) => {
                let rev = state.next_rev();
                state.notify_state_changed("state://browser/sync", rev);
                if enabled && !status.configured {
                    eprintln!(
                        "axp-browser desktop: SyncConfigure(enabled={enabled}, backend={backend}): sync engine not configured"
                    );
                }
            }
            Err(err) => {
                eprintln!(
                    "axp-browser desktop: SyncConfigure(enabled={enabled}, backend={backend}) failed: {err}"
                );
            }
        }
    }
    #[cfg(not(feature = "sync"))]
    {
        let _ = (
            state,
            enabled,
            backend,
            endpoint,
            token_ref,
            allow_loopback_http,
        );
        eprintln!(
            "axp-browser desktop: SyncConfigure ignored (sync feature disabled at build time)"
        );
    }
}

fn apply_sync_trigger<A: EngineAdapter + 'static>(state: &BrowserServerState<A>) {
    #[cfg(feature = "sync")]
    {
        if let Err(err) = state.subsystems().sync_push() {
            eprintln!("axp-browser desktop: SyncTrigger push failed: {err}");
        }
        if let Err(err) = state.subsystems().sync_pull() {
            eprintln!("axp-browser desktop: SyncTrigger pull failed: {err}");
        }
        let rev = state.next_rev();
        state.notify_state_changed("state://browser/sync", rev);
    }
    #[cfg(not(feature = "sync"))]
    {
        let _ = state;
        eprintln!("axp-browser desktop: SyncTrigger ignored (sync feature disabled at build time)");
    }
}

async fn apply_control_command<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    control_state: &mut DesktopControlState,
    event_tx: Option<&tokio::sync::mpsc::Sender<HostEvent>>,
    command: ShellControlCommand,
) {
    match command {
        ShellControlCommand::TakeOver { tab_id } => {
            apply_agent_action(state, tab_id, "takeover").await;
        }
        ShellControlCommand::ResumeAgent { tab_id } => {
            apply_agent_action(state, tab_id, "resume").await;
        }
        ShellControlCommand::AgentControl { action } => {
            let Some(tab_id) = state.active_tab_id(DESKTOP_WINDOW_ID) else {
                eprintln!("axp-browser desktop: AgentControl({action}) with no active tab");
                return;
            };
            apply_agent_action(state, tab_id, &action).await;
        }
        ShellControlCommand::SettingsUpdate { key, value } => {
            apply_settings_update(state, control_state, event_tx, &key, &value).await;
        }
        ShellControlCommand::SetZoom {
            tab_id,
            delta_milli,
        } => match control_state.apply_zoom(tab_id, delta_milli) {
            Ok(_) => emit_ui_snapshot(state, control_state, event_tx, Some(tab_id), None),
            Err(err) => eprintln!("axp-browser desktop: SetZoom failed: {err}"),
        },
        ShellControlCommand::ToggleSplitPane { window_id } => {
            match control_state.toggle_split_pane(window_id) {
                Ok(_) => emit_ui_snapshot(state, control_state, event_tx, None, Some(window_id)),
                Err(err) => eprintln!("axp-browser desktop: ToggleSplitPane failed: {err}"),
            }
        }
        ShellControlCommand::SyncConfigure {
            enabled,
            backend,
            endpoint,
            token_ref,
            allow_loopback_http,
        } => {
            apply_sync_configure(
                state,
                enabled,
                &backend,
                endpoint.as_deref(),
                token_ref.as_deref(),
                allow_loopback_http,
            );
        }
        ShellControlCommand::SyncTrigger => {
            apply_sync_trigger(state);
        }
        ShellControlCommand::ExtensionSetEnabled { id, enabled } => {
            let Some(store) = state.durable_store() else {
                eprintln!(
                    "axp-browser desktop: ExtensionSetEnabled({id}={enabled}): no durable store configured"
                );
                return;
            };
            match store.get_extension(&id) {
                Ok(Some(mut record)) => {
                    record.enabled = enabled;
                    if let Err(err) = store.put_extension(&record) {
                        eprintln!("axp-browser desktop: put_extension({id}) failed: {err}");
                    }
                }
                Ok(None) => {
                    eprintln!(
                        "axp-browser desktop: ExtensionSetEnabled: extension `{id}` not found"
                    );
                }
                Err(err) => {
                    eprintln!("axp-browser desktop: get_extension({id}) failed: {err}");
                }
            }
        }
        other => {
            eprintln!(
                "axp-browser desktop: unhandled control command {}",
                other.kind_name()
            );
        }
    }
}

async fn handle_tab_control<A: EngineAdapter + 'static>(
    command: ShellControlCommand,
    mut ctx: DesktopControlCtx<'_, A>,
) -> Result<(), String> {
    let opts = ExecOptions::default();
    let frame = match &command {
        ShellControlCommand::Navigate { .. }
        | ShellControlCommand::Back { .. }
        | ShellControlCommand::Forward { .. }
        | ShellControlCommand::Reload { .. } => {
            handle_navigation_control(command, &mut ctx);
            None
        }
        ShellControlCommand::CreateTab { .. }
        | ShellControlCommand::CloseTab { .. }
        | ShellControlCommand::ActivateTab { .. }
        | ShellControlCommand::SwitchWorkspace { .. } => {
            handle_tab_lifecycle_control(command, &mut ctx, &opts).await
        }
        ShellControlCommand::ApplyUpdateOnRestart => {
            *ctx.apply_update_on_restart = true;
            None
        }
        _ => {
            apply_control_command(
                ctx.state,
                ctx.control_state,
                Some(&ctx.downloads.event_tx),
                command,
            )
            .await;
            None
        }
    };
    if let Some((fid, url)) = frame {
        push_frame_for(
            ctx.server,
            ctx.state,
            fid,
            &url,
            ctx.size,
            ctx.frame_seq,
            *ctx.devtools_open,
        )
        .await?;
    }
    Ok(())
}

/// Capture an RGBA frame (and DevTools snapshot only when `include_devtools` is true)
/// and send it to the viewer. Logs and ignores adapter capture failures so a single
/// failed frame never ends the desktop session.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn send_captured_frame<A: EngineAdapter + 'static>(
    server: &mut DesktopSidebandSession,
    adapter: &A,
    frame_id: u64,
    url: &str,
    width: u32,
    height: u32,
    frame_seq: u64,
    include_devtools: bool,
) -> Result<(), String> {
    let start = std::time::Instant::now();
    let capture = match adapter.capture(frame_id, width, height).await {
        Ok(capture) => capture,
        Err(err) => {
            eprintln!("axp-browser desktop: frame capture({frame_id}) failed: {err}");
            return Ok(());
        }
    };
    let paint_us = u32::try_from(start.elapsed().as_micros()).unwrap_or(u32::MAX);
    let devtools = if include_devtools {
        let mut snap = match adapter.query_devtools(frame_id).await {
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
        if snap.url.is_empty() {
            snap.url = url.to_owned();
        }
        if snap.title.is_empty() {
            snap.title = url.to_owned();
        }
        snap.perf.paint_us = paint_us;
        snap.perf.frame_bytes = capture.rgba.len() as u64;
        snap.push_axp_summary(format!(
            "frame={frame_id} seq={frame_seq} {}x{}",
            capture.width, capture.height
        ));
        Some(snap.capped())
    } else {
        None
    };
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
        devtools,
    };
    server.send_frame(&meta, &capture.rgba).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use axp_browser_host::{BrowserServerOptions, InProcessTestAdapter};
    use axp_browser_proto::{
        AutoplayPolicy, ControlOwner, FilterListKind, HostEvent, LayoutPreference, SearchEngine,
        ShieldMode, ThemePreference,
    };

    fn test_state() -> (
        Arc<BrowserServerState<InProcessTestAdapter>>,
        tokio::sync::mpsc::Sender<HostEvent>,
        tokio::sync::mpsc::Receiver<HostEvent>,
    ) {
        let adapter = Arc::new(InProcessTestAdapter::new());
        let (tx, rx) = tokio::sync::mpsc::channel(32);
        let mut opts = BrowserServerOptions::insecure_for_tests();
        opts.download_event_tx = Some(tx.clone());
        let state = Arc::new(
            BrowserServerState::with_options(adapter, opts).expect("create test server state"),
        );
        (state, tx, rx)
    }

    #[tokio::test]
    async fn settings_update_persists_and_emits_state_changed() {
        let (state, tx, mut rx) = test_state();
        let mut control_state = DesktopControlState::default();

        apply_control_command(
            &state,
            &mut control_state,
            Some(&tx),
            ShellControlCommand::SettingsUpdate {
                key: "theme".to_owned(),
                value: "Dark".to_owned(),
            },
        )
        .await;
        let snap = state.commands().get_settings().expect("get_settings");
        assert!(snap.theme_dark);
        assert_eq!(control_state.settings.theme, ThemePreference::Dark);

        let mut saw_settings = false;
        while let Ok(ev) = rx.try_recv() {
            if matches!(ev, HostEvent::StateChanged { ref uri, revision } if uri == "state://browser/settings" && revision > 0)
            {
                saw_settings = true;
            }
        }
        assert!(
            saw_settings,
            "expected HostEvent::StateChanged for settings"
        );

        apply_control_command(
            &state,
            &mut control_state,
            Some(&tx),
            ShellControlCommand::SettingsUpdate {
                key: "default_zoom_percent".to_owned(),
                value: "120".to_owned(),
            },
        )
        .await;
        let snap = state.commands().get_settings().expect("get_settings");
        assert_eq!(snap.settings.default_zoom_percent, 120);
        assert_eq!(control_state.settings.default_zoom_percent, 120);
    }

    #[tokio::test]
    async fn browsr_settings_keys_apply_persist_and_broadcast_snapshot() {
        let (state, tx, mut rx) = test_state();
        let temp_dir = std::env::temp_dir().join(format!(
            "axp-desktop-settings-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos())
        ));
        std::fs::create_dir_all(&temp_dir).expect("create settings temp dir");
        let mut control_state = DesktopControlState {
            settings_dir: Some(temp_dir.clone()),
            ..DesktopControlState::default()
        };

        let updates = [
            ("search_engine", "Kagi"),
            ("layout", "UnifiedSidebar"),
            ("accent_rgb", "#3656c6"),
            ("shield_mode", "Strict"),
            ("filter_list.EasyList", "false"),
            ("filter_list.FanboyAnnoyance", "true"),
            ("theme", "System"),
            ("autoplay_policy", "BlockAll"),
            ("crash_report_endpoint", "https://crashes.example/upload"),
        ];
        for (key, value) in updates {
            apply_control_command(
                &state,
                &mut control_state,
                Some(&tx),
                ShellControlCommand::SettingsUpdate {
                    key: key.to_owned(),
                    value: value.to_owned(),
                },
            )
            .await;
        }

        assert_eq!(control_state.settings.search_engine, SearchEngine::Kagi);
        assert_eq!(
            control_state.settings.layout,
            LayoutPreference::UnifiedSidebar
        );
        assert_eq!(control_state.settings.accent_rgb, [0x36, 0x56, 0xc6]);
        assert_eq!(
            control_state.settings.content_blocking.shield_mode,
            ShieldMode::Strict
        );
        assert!(
            !control_state
                .settings
                .content_blocking
                .enabled_lists
                .contains(&FilterListKind::EasyList)
        );
        assert!(
            control_state
                .settings
                .content_blocking
                .enabled_lists
                .contains(&FilterListKind::FanboyAnnoyance)
        );
        assert_eq!(control_state.settings.theme, ThemePreference::System);
        assert_eq!(
            control_state.settings.autoplay_policy,
            AutoplayPolicy::BlockAll
        );
        assert_eq!(
            control_state.settings.crash_report_endpoint.as_deref(),
            Some("https://crashes.example/upload")
        );

        let persisted = axp_browser_proto::load_settings(&temp_dir).expect("load persisted");
        assert_eq!(persisted, control_state.settings);

        let mut last_snapshot = None;
        while let Ok(ev) = rx.try_recv() {
            if let HostEvent::StateSnapshot {
                uri,
                revision,
                payload_json,
            } = ev
                && uri == "state://browser/settings"
                && revision > 0
            {
                last_snapshot = Some(payload_json);
            }
        }
        let payload = last_snapshot.expect("expected StateSnapshot for state://browser/settings");
        let parsed: serde_json::Value = serde_json::from_str(&payload).expect("valid json");
        assert_eq!(parsed["settings"]["search_engine"], "Kagi");
        assert_eq!(parsed["settings"]["layout"], "UnifiedSidebar");
        assert_eq!(parsed["settings"]["theme"], "System");

        let _ = std::fs::remove_dir_all(&temp_dir);
    }

    #[tokio::test]
    async fn set_zoom_and_toggle_split_pane_update_state_and_broadcast_snapshots() {
        let (state, tx, mut rx) = test_state();
        let mut control_state = DesktopControlState::default();

        apply_control_command(
            &state,
            &mut control_state,
            Some(&tx),
            ShellControlCommand::SetZoom {
                tab_id: 7,
                delta_milli: 250,
            },
        )
        .await;
        assert_eq!(control_state.tab_zoom_milli.get(&7), Some(&1250));

        // Clamping check: subtracting 2000 from 1250 clamps to 250.
        apply_control_command(
            &state,
            &mut control_state,
            Some(&tx),
            ShellControlCommand::SetZoom {
                tab_id: 7,
                delta_milli: -2000,
            },
        )
        .await;
        assert_eq!(control_state.tab_zoom_milli.get(&7), Some(&250));

        apply_control_command(
            &state,
            &mut control_state,
            Some(&tx),
            ShellControlCommand::ToggleSplitPane { window_id: 1 },
        )
        .await;
        assert!(control_state.split_pane_windows.contains(&1));

        apply_control_command(
            &state,
            &mut control_state,
            Some(&tx),
            ShellControlCommand::ToggleSplitPane { window_id: 1 },
        )
        .await;
        assert!(!control_state.split_pane_windows.contains(&1));

        let mut snapshots = Vec::new();
        while let Ok(ev) = rx.try_recv() {
            if let HostEvent::StateSnapshot {
                uri,
                revision,
                payload_json,
            } = ev
                && uri == "state://browser/ui"
                && revision > 0
            {
                snapshots.push(payload_json);
            }
        }
        assert_eq!(snapshots.len(), 4);
        let first: serde_json::Value = serde_json::from_str(&snapshots[0]).expect("valid json");
        assert_eq!(first["tab_id"], 7);
        assert_eq!(first["zoom_milli"], 1250);
        let third: serde_json::Value = serde_json::from_str(&snapshots[2]).expect("valid json");
        assert_eq!(third["window_id"], 1);
        assert_eq!(third["split_pane_enabled"], true);
        let fourth: serde_json::Value = serde_json::from_str(&snapshots[3]).expect("valid json");
        assert_eq!(fourth["split_pane_enabled"], false);
    }

    #[tokio::test]
    async fn agent_control_takeover_pause_resume_disconnect_updates_arbiter() {
        let (state, tx, _rx) = test_state();
        let mut control_state = DesktopControlState::default();
        let tab = state
            .commands()
            .create_tab(
                &ActorContext::Human,
                DESKTOP_WINDOW_ID,
                None,
                "about:blank",
                &ExecOptions::default(),
            )
            .await
            .expect("create_tab");

        apply_control_command(
            &state,
            &mut control_state,
            Some(&tx),
            ShellControlCommand::AgentControl {
                action: "takeover".to_owned(),
            },
        )
        .await;
        let after_takeover = state.get_tab(tab.tab_id).await.expect("get_tab");
        assert_eq!(after_takeover.arbiter.owner(), ControlOwner::Human);

        apply_control_command(
            &state,
            &mut control_state,
            Some(&tx),
            ShellControlCommand::AgentControl {
                action: "resume".to_owned(),
            },
        )
        .await;
        let after_resume = state.get_tab(tab.tab_id).await.expect("get_tab");
        assert_ne!(after_resume.arbiter.owner(), ControlOwner::Human);

        apply_control_command(
            &state,
            &mut control_state,
            Some(&tx),
            ShellControlCommand::AgentControl {
                action: "pause".to_owned(),
            },
        )
        .await;
        let after_pause = state.get_tab(tab.tab_id).await.expect("get_tab");
        assert_eq!(after_pause.arbiter.owner(), ControlOwner::Human);

        apply_control_command(
            &state,
            &mut control_state,
            Some(&tx),
            ShellControlCommand::AgentControl {
                action: "disconnect".to_owned(),
            },
        )
        .await;
        let after_disconnect = state.get_tab(tab.tab_id).await.expect("get_tab");
        assert!(after_disconnect.surface_token.is_none());
    }

    #[tokio::test]
    async fn sync_and_extension_commands_dispatch_without_panicking() {
        let (state, tx, _rx) = test_state();
        let mut control_state = DesktopControlState::default();
        apply_control_command(
            &state,
            &mut control_state,
            Some(&tx),
            ShellControlCommand::SyncConfigure {
                enabled: true,
                backend: "local_dir".to_owned(),
                endpoint: None,
                token_ref: None,
                allow_loopback_http: false,
            },
        )
        .await;
        apply_control_command(
            &state,
            &mut control_state,
            Some(&tx),
            ShellControlCommand::SyncTrigger,
        )
        .await;
        apply_control_command(
            &state,
            &mut control_state,
            Some(&tx),
            ShellControlCommand::ExtensionSetEnabled {
                id: "missing-ext".to_owned(),
                enabled: false,
            },
        )
        .await;
    }

    #[cfg(feature = "sync")]
    #[tokio::test]
    async fn sync_configure_local_backend_and_trigger_emit_state_changed() {
        let (state, tx, mut rx) = test_state();
        let mut control_state = DesktopControlState::default();
        let sync_dir = std::env::temp_dir().join(format!(
            "axp-desktop-sync-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos())
        ));
        std::fs::create_dir_all(&sync_dir).expect("create sync temp dir");

        apply_control_command(
            &state,
            &mut control_state,
            Some(&tx),
            ShellControlCommand::SyncConfigure {
                enabled: true,
                backend: "local_dir".to_owned(),
                endpoint: Some(sync_dir.to_string_lossy().into_owned()),
                token_ref: None,
                allow_loopback_http: false,
            },
        )
        .await;
        let status = state.subsystems().sync_status().expect("sync_status");
        assert!(status.configured);
        assert_eq!(status.backend, "local_dir");

        let mut saw_config_event = false;
        while let Ok(ev) = rx.try_recv() {
            if matches!(ev, HostEvent::StateChanged { ref uri, revision } if uri == "state://browser/sync" && revision > 0)
            {
                saw_config_event = true;
            }
        }
        assert!(
            saw_config_event,
            "expected StateChanged for state://browser/sync after SyncConfigure"
        );

        apply_control_command(
            &state,
            &mut control_state,
            Some(&tx),
            ShellControlCommand::SyncTrigger,
        )
        .await;
        let mut saw_trigger_event = false;
        while let Ok(ev) = rx.try_recv() {
            if matches!(ev, HostEvent::StateChanged { ref uri, revision } if uri == "state://browser/sync" && revision > 0)
            {
                saw_trigger_event = true;
            }
        }
        assert!(
            saw_trigger_event,
            "expected StateChanged for state://browser/sync after SyncTrigger"
        );

        apply_control_command(
            &state,
            &mut control_state,
            Some(&tx),
            ShellControlCommand::SyncConfigure {
                enabled: false,
                backend: "local_dir".to_owned(),
                endpoint: None,
                token_ref: None,
                allow_loopback_http: false,
            },
        )
        .await;
        let disabled = state.subsystems().sync_status().expect("sync_status");
        assert!(!disabled.configured);

        let _ = std::fs::remove_dir_all(&sync_dir);
    }

    #[test]
    fn default_tab_url_respects_onboarding_and_home_url() {
        let mut settings = axp_browser_proto::BrowserSettings::default();
        assert!(!settings.onboarding_completed);
        assert_eq!(
            resolve_default_tab_url(&settings),
            axp_browser_proto::WELCOME_URL
        );

        settings.onboarding_completed = true;
        assert_eq!(
            resolve_default_tab_url(&settings),
            crate::desktop_settings::HOME_URL
        );

        settings.home_url = "   ".to_owned();
        assert_eq!(
            resolve_default_tab_url(&settings),
            crate::desktop_settings::HOME_URL
        );

        settings.home_url = "https://example.org/start".to_owned();
        assert_eq!(
            resolve_default_tab_url(&settings),
            "https://example.org/start"
        );
    }

    #[tokio::test]
    async fn switch_workspace_is_whitelisted_and_broadcasts_state_snapshot() {
        let cmd = ShellControlCommand::SwitchWorkspace {
            profile_id: "default".to_owned(),
            workspace_id: "work".to_owned(),
            tab_id: None,
        };
        assert!(crate::desktop_settings::is_allowed_desktop_control_command(
            &cmd
        ));

        let (state, tx, mut rx) = test_state();
        let tab = state
            .commands()
            .create_tab(
                &ActorContext::Human,
                DESKTOP_WINDOW_ID,
                Some("default"),
                "https://example.com",
                &ExecOptions::default(),
            )
            .await
            .expect("create tab");

        let focused = apply_switch_workspace(
            &state,
            Some(&tx),
            "work",
            Some(tab.tab_id),
            &ExecOptions::default(),
        )
        .await;
        assert_eq!(
            focused,
            Some((tab.frame_id, "https://example.com".to_owned()))
        );

        let mut saw_snapshot = false;
        while let Ok(ev) = rx.try_recv() {
            if let HostEvent::StateSnapshot {
                uri, payload_json, ..
            } = ev
                && uri == "state://browser/workspaces"
            {
                let parsed: serde_json::Value =
                    serde_json::from_str(&payload_json).expect("valid workspaces json");
                let has_work = parsed["workspaces"].as_array().is_some_and(|arr| {
                    arr.iter().any(|w| w["id"] == "work" && w["active"] == true)
                });
                assert!(
                    has_work,
                    "expected active workspace 'work' in {payload_json}"
                );
                saw_snapshot = true;
            }
        }
        assert!(
            saw_snapshot,
            "expected HostEvent::StateSnapshot for state://browser/workspaces"
        );
    }
}
