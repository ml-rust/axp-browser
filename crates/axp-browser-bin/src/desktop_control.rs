//! Desktop shell control dispatch, viewer input forwarding, and frame capture helpers.

use std::sync::Arc;

use axp_browser_host::{
    ActorContext, BrowserServerState, EngineAdapter, ExecOptions, HistoryNavKind, LiveTabScheduler,
    SocketPairAdapter,
};
use axp_browser_ipc::WireInputEvent;
use axp_browser_present::{DamageRect, SidebandFrameMeta, ViewerInputEvent};
use axp_browser_proto::{DevToolsPerfMetrics, DevToolsSnapshot, ShellControlCommand, WELCOME_URL};

use crate::desktop::{DESKTOP_WINDOW_ID, active_tab_frame};
use crate::desktop_downloads::{self, DesktopDownloads};
use crate::desktop_permissions;
use crate::desktop_transport::DesktopSidebandSession;

/// Borrowed context for handling a single [`ShellControlCommand`] in the desktop host loop.
pub(crate) struct DesktopControlCtx<'a, A: EngineAdapter + 'static = SocketPairAdapter> {
    pub(crate) profile_id: &'a str,
    pub(crate) server: &'a mut DesktopSidebandSession,
    pub(crate) state: &'a Arc<BrowserServerState<A>>,
    pub(crate) scheduler: &'a mut LiveTabScheduler<A>,
    pub(crate) downloads: &'a DesktopDownloads,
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
            let target = url.as_deref().unwrap_or(WELCOME_URL);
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
        _ => None,
    }
}

fn normalize_setting_for_host(
    key: &str,
    value: &str,
) -> Result<Option<(&'static str, serde_json::Value)>, String> {
    match key {
        "theme" => match value.to_ascii_lowercase().as_str() {
            "dark" | "true" => Ok(Some(("theme_dark", serde_json::Value::Bool(true)))),
            "light" | "false" => Ok(Some(("theme_dark", serde_json::Value::Bool(false)))),
            "system" => Ok(None),
            _ => Err(format!("unsupported theme value `{value}`")),
        },
        "theme_dark" => parse_bool_setting("theme_dark", value),
        "default_zoom_percent" | "default_zoom" => {
            let zoom: u64 = value
                .parse()
                .map_err(|err| format!("invalid zoom value `{value}`: {err}"))?;
            Ok(Some(("default_zoom", serde_json::Value::from(zoom))))
        }
        "search_suggestions" => parse_bool_setting("search_suggestions", value),
        "show_home_button" => parse_bool_setting("show_home_button", value),
        "check_for_updates" => parse_bool_setting("check_for_updates", value),
        "ask_download_location" => parse_bool_setting("ask_download_location", value),
        "javascript_enabled" => parse_bool_setting("javascript_enabled", value),
        "do_not_track" => parse_bool_setting("do_not_track", value),
        "onboarding_completed" => parse_bool_setting("onboarding_completed", value),
        "max_concurrent_downloads" => {
            let max: u64 = value
                .parse()
                .map_err(|err| format!("invalid max_concurrent_downloads `{value}`: {err}"))?;
            Ok(Some((
                "max_concurrent_downloads",
                serde_json::Value::from(max),
            )))
        }
        "home_url" => Ok(Some((
            "home_url",
            serde_json::Value::String(value.to_owned()),
        ))),
        "download_dir" => {
            let v = if value.is_empty() {
                serde_json::Value::Null
            } else {
                serde_json::Value::String(value.to_owned())
            };
            Ok(Some(("download_dir", v)))
        }
        _ => Ok(None),
    }
}

fn parse_bool_setting(
    key: &'static str,
    value: &str,
) -> Result<Option<(&'static str, serde_json::Value)>, String> {
    let parsed: bool = value
        .parse()
        .map_err(|err| format!("invalid boolean value `{value}` for `{key}`: {err}"))?;
    Ok(Some((key, serde_json::Value::Bool(parsed))))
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
            let normalized = match normalize_setting_for_host(&key, &value) {
                Ok(Some(pair)) => pair,
                Ok(None) => {
                    eprintln!(
                        "axp-browser desktop: SettingsUpdate({key}={value}) has no host mapping"
                    );
                    return;
                }
                Err(err) => {
                    eprintln!("axp-browser desktop: SettingsUpdate({key}={value}) invalid: {err}");
                    return;
                }
            };
            if let Err(err) = state.commands().set_setting(
                &ActorContext::Human,
                normalized.0,
                normalized.1,
                &ExecOptions::default(),
            ) {
                eprintln!(
                    "axp-browser desktop: set_setting({}) failed: {err}",
                    normalized.0
                );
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
        _ => {}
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
        | ShellControlCommand::ActivateTab { .. } => {
            handle_tab_lifecycle_control(command, &mut ctx, &opts).await
        }
        ShellControlCommand::ApplyUpdateOnRestart => {
            *ctx.apply_update_on_restart = true;
            None
        }
        _ => {
            apply_control_command(ctx.state, command).await;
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
    use axp_browser_proto::{ControlOwner, HostEvent};

    fn test_state() -> (
        Arc<BrowserServerState<InProcessTestAdapter>>,
        tokio::sync::mpsc::Receiver<HostEvent>,
    ) {
        let adapter = Arc::new(InProcessTestAdapter::new());
        let (tx, rx) = tokio::sync::mpsc::channel(32);
        let mut opts = BrowserServerOptions::insecure_for_tests();
        opts.download_event_tx = Some(tx);
        let state = Arc::new(
            BrowserServerState::with_options(adapter, opts).expect("create test server state"),
        );
        (state, rx)
    }

    #[tokio::test]
    async fn settings_update_persists_and_emits_state_changed() {
        let (state, mut rx) = test_state();

        apply_control_command(
            &state,
            ShellControlCommand::SettingsUpdate {
                key: "theme".to_owned(),
                value: "Dark".to_owned(),
            },
        )
        .await;
        let snap = state.commands().get_settings().expect("get_settings");
        assert!(snap.theme_dark);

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
            ShellControlCommand::SettingsUpdate {
                key: "default_zoom_percent".to_owned(),
                value: "120".to_owned(),
            },
        )
        .await;
        let snap = state.commands().get_settings().expect("get_settings");
        assert_eq!(snap.settings.default_zoom_percent, 120);
    }

    #[tokio::test]
    async fn agent_control_takeover_pause_resume_disconnect_updates_arbiter() {
        let (state, _rx) = test_state();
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
            ShellControlCommand::AgentControl {
                action: "takeover".to_owned(),
            },
        )
        .await;
        let after_takeover = state.get_tab(tab.tab_id).await.expect("get_tab");
        assert_eq!(after_takeover.arbiter.owner(), ControlOwner::Human);

        apply_control_command(
            &state,
            ShellControlCommand::AgentControl {
                action: "resume".to_owned(),
            },
        )
        .await;
        let after_resume = state.get_tab(tab.tab_id).await.expect("get_tab");
        assert_ne!(after_resume.arbiter.owner(), ControlOwner::Human);

        apply_control_command(
            &state,
            ShellControlCommand::AgentControl {
                action: "pause".to_owned(),
            },
        )
        .await;
        let after_pause = state.get_tab(tab.tab_id).await.expect("get_tab");
        assert_eq!(after_pause.arbiter.owner(), ControlOwner::Human);

        apply_control_command(
            &state,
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
        let (state, _rx) = test_state();
        apply_control_command(
            &state,
            ShellControlCommand::SyncConfigure {
                enabled: true,
                backend: "local_dir".to_owned(),
                endpoint: None,
                token_ref: None,
                allow_loopback_http: false,
            },
        )
        .await;
        apply_control_command(&state, ShellControlCommand::SyncTrigger).await;
        apply_control_command(
            &state,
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
        let (state, mut rx) = test_state();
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

        apply_control_command(&state, ShellControlCommand::SyncTrigger).await;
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
}
