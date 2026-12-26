//! Desktop shell control dispatch, viewer input forwarding, and frame capture helpers.

use std::sync::Arc;

use axp_browser_host::{
    ActorContext, BrowserServerState, EngineAdapter, ExecOptions, HistoryNavKind, LiveTabScheduler,
    SocketPairAdapter,
};
use axp_browser_proto::{
    HostEvent, LastTabCloseBehavior, ShellControlCommand, state_snapshot_bounded,
};

use crate::desktop::{DESKTOP_WINDOW_ID, active_tab_frame};
use crate::desktop_downloads::{self, DesktopDownloads};
pub(crate) use crate::desktop_frame::{handle_viewer_input, push_frame_for, send_captured_frame};
use crate::desktop_permissions;
use crate::desktop_settings::{
    DesktopControlState, HOME_URL, NormalizedSetting, apply_bookmark_setting, apply_tab_mute,
    normalize_setting_for_host, resolve_default_tab_url,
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

/// Validate an external URL handoff, allowing only non-empty `http://` and `https://` URLs
/// with a non-empty host and no ASCII control characters or embedded whitespace.
pub(crate) fn validate_external_url(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    let rest = if trimmed.len() >= 8 && trimmed[..8].eq_ignore_ascii_case("https://") {
        &trimmed[8..]
    } else if trimmed.len() >= 7 && trimmed[..7].eq_ignore_ascii_case("http://") {
        &trimmed[7..]
    } else {
        return Err(format!(
            "OpenExternalUrl only permits http:// and https:// URLs (got `{trimmed}`)"
        ));
    };
    if trimmed
        .bytes()
        .any(|b| b.is_ascii_control() || b.is_ascii_whitespace())
    {
        return Err("OpenExternalUrl URL must not contain whitespace or control bytes".to_owned());
    }
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    let host_port = authority.rsplit_once('@').map_or(authority, |(_, h)| h);
    let host = if let Some(rest_v6) = host_port.strip_prefix('[') {
        rest_v6.split(']').next().unwrap_or("")
    } else {
        host_port.split(':').next().unwrap_or("")
    };
    if host.is_empty() {
        return Err(format!("OpenExternalUrl URL missing host: `{trimmed}`"));
    }
    Ok(trimmed.to_owned())
}

async fn handle_tab_lifecycle_control<A: EngineAdapter + 'static>(
    command: ShellControlCommand,
    ctx: &mut DesktopControlCtx<'_, A>,
    opts: &ExecOptions,
) -> Option<(u64, String)> {
    match command {
        ShellControlCommand::OpenExternalUrl { url, .. } => {
            let validated = match validate_external_url(&url) {
                Ok(u) => u,
                Err(err) => {
                    eprintln!("axp-browser desktop: rejected external url: {err}");
                    return None;
                }
            };
            match ctx
                .state
                .commands()
                .create_tab(
                    &ActorContext::Human,
                    DESKTOP_WINDOW_ID,
                    Some(ctx.profile_id),
                    &validated,
                    opts,
                )
                .await
            {
                Ok(t) => Some((t.frame_id, t.url)),
                Err(err) => {
                    eprintln!("axp-browser desktop: open_external_url({validated}) failed: {err}");
                    None
                }
            }
        }
        ShellControlCommand::CreateTab { url } => {
            let fallback_url;
            let raw_target = match url.as_deref() {
                Some(u) if !u.trim().is_empty() => u,
                _ => {
                    fallback_url = resolve_default_tab_url(&ctx.control_state.settings);
                    fallback_url.as_str()
                }
            };
            let resolved =
                crate::desktop_view_source::resolve_create_tab_url(ctx.state, raw_target).await;
            let target = resolved.as_str();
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
            close_tab_with_policy(ctx.state, ctx.control_state, ctx.profile_id, tab_id, opts).await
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
            workspace_id,
            tab_id,
            ..
        } => {
            apply_switch_workspace(
                ctx.state,
                Some(&ctx.downloads.event_tx),
                &workspace_id,
                tab_id,
                opts,
            )
            .await
        }
        _ => None,
    }
}

async fn close_tab_with_policy<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    control_state: &DesktopControlState,
    profile_id: &str,
    tab_id: u64,
    opts: &ExecOptions,
) -> Option<(u64, String)> {
    let closed = state
        .commands()
        .close_tab(&ActorContext::Human, tab_id, opts)
        .await
        .ok()?;
    if let Some(next) = closed.next_active_tab_id {
        return state
            .get_tab(next)
            .await
            .ok()
            .map(|t| (t.root_frame_id, t.url));
    }
    if control_state.settings.last_tab_close_behavior == LastTabCloseBehavior::ShowHomePage {
        return state
            .commands()
            .create_tab(
                &ActorContext::Human,
                DESKTOP_WINDOW_ID,
                Some(profile_id),
                HOME_URL,
                opts,
            )
            .await
            .ok()
            .map(|t| (t.frame_id, t.url));
    }
    None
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
    emit_state_snapshot(state, event_tx, "state://browser/workspaces", rev, payload);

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
            emit_state_snapshot(state, event_tx, "state://browser/settings", rev, payload);
        }
        NormalizedSetting::TabMute(val) => apply_tab_mute(state, DESKTOP_WINDOW_ID, val).await,
        NormalizedSetting::Bookmark { add, value } => {
            apply_bookmark_setting(state, add, &value);
            let rev = state.next_rev();
            let payload = state
                .build_state_snapshot("state://browser/bookmarks")
                .await
                .unwrap_or_else(|| r#"{"bookmarks":[],"total_count":0}"#.to_owned());
            emit_state_snapshot(state, event_tx, "state://browser/bookmarks", rev, payload);
        }
    }
}

fn emit_state_snapshot<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    event_tx: Option<&tokio::sync::mpsc::Sender<HostEvent>>,
    uri: &str,
    rev: u64,
    payload: String,
) {
    let snapshot = state_snapshot_bounded(uri.to_owned(), rev, payload);
    if let Some(tx) = event_tx {
        let _ = tx.try_send(snapshot);
    } else {
        state.notify_state_changed(uri, rev);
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
    emit_state_snapshot(state, event_tx, "state://browser/ui", rev, payload);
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
        ShellControlCommand::ResetZoom { tab_id } => match control_state.reset_zoom(tab_id) {
            Ok(_) => emit_ui_snapshot(state, control_state, event_tx, Some(tab_id), None),
            Err(err) => eprintln!("axp-browser desktop: ResetZoom failed: {err}"),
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
            apply_extension_set_enabled(state, event_tx, &id, enabled);
        }
        other => {
            eprintln!(
                "axp-browser desktop: unhandled control command {}",
                other.kind_name()
            );
        }
    }
}

fn apply_extension_set_enabled<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    event_tx: Option<&tokio::sync::mpsc::Sender<HostEvent>>,
    id: &str,
    enabled: bool,
) {
    let Some(store) = state.durable_store() else {
        eprintln!(
            "axp-browser desktop: ExtensionSetEnabled({id}={enabled}): no durable store configured"
        );
        return;
    };
    match store.get_extension(id) {
        Ok(Some(mut record)) => {
            record.enabled = enabled;
            if let Err(err) = store.put_extension(&record) {
                eprintln!("axp-browser desktop: put_extension({id}) failed: {err}");
                return;
            }
            let rev = state.next_rev();
            let extensions = store.list_extensions().unwrap_or_default();
            let payload = serde_json::to_string(&serde_json::json!({
                "revision": rev,
                "extensions": extensions,
            }))
            .unwrap_or_else(|_| "{}".to_owned());
            emit_state_snapshot(state, event_tx, "state://browser/extensions", rev, payload);
        }
        Ok(None) => {
            eprintln!("axp-browser desktop: ExtensionSetEnabled: extension `{id}` not found");
        }
        Err(err) => {
            eprintln!("axp-browser desktop: get_extension({id}) failed: {err}");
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
        ShellControlCommand::OpenExternalUrl { .. }
        | ShellControlCommand::CreateTab { .. }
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::desktop_settings::resolve_tab_title;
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

        // Delta +1000 is a normal relative delta (no magic reset sentinel): 250 + 1000 = 1250.
        apply_control_command(
            &state,
            &mut control_state,
            Some(&tx),
            ShellControlCommand::SetZoom {
                tab_id: 7,
                delta_milli: 1000,
            },
        )
        .await;
        assert_eq!(control_state.tab_zoom_milli.get(&7), Some(&1250));

        // Explicit ResetZoom resets zoom cleanly back to 1000 (100%).
        assert!(crate::desktop_settings::is_allowed_desktop_control_command(
            &ShellControlCommand::ResetZoom { tab_id: 7 }
        ));
        assert!(control_state.reset_zoom(0).is_err());
        apply_control_command(
            &state,
            &mut control_state,
            Some(&tx),
            ShellControlCommand::ResetZoom { tab_id: 7 },
        )
        .await;
        assert_eq!(control_state.tab_zoom_milli.get(&7), Some(&1000));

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
        assert_eq!(snapshots.len(), 6);
        let first: serde_json::Value = serde_json::from_str(&snapshots[0]).expect("valid json");
        assert_eq!(first["tab_id"], 7);
        assert_eq!(first["zoom_milli"], 1250);
        let plus_thousand: serde_json::Value =
            serde_json::from_str(&snapshots[2]).expect("valid json");
        assert_eq!(plus_thousand["tab_id"], 7);
        assert_eq!(plus_thousand["zoom_milli"], 1250);
        let reset: serde_json::Value = serde_json::from_str(&snapshots[3]).expect("valid json");
        assert_eq!(reset["tab_id"], 7);
        assert_eq!(reset["zoom_milli"], 1000);
        let fifth: serde_json::Value = serde_json::from_str(&snapshots[4]).expect("valid json");
        assert_eq!(fifth["window_id"], 1);
        assert_eq!(fifth["split_pane_enabled"], true);
        let sixth: serde_json::Value = serde_json::from_str(&snapshots[5]).expect("valid json");
        assert_eq!(sixth["split_pane_enabled"], false);
    }

    #[test]
    fn open_external_url_allows_http_https_and_rejects_unsafe_schemes() {
        assert_eq!(
            validate_external_url("https://example.com/docs?q=1").expect("https allowed"),
            "https://example.com/docs?q=1"
        );
        assert_eq!(
            validate_external_url("http://example.org:8080/").expect("http allowed"),
            "http://example.org:8080/"
        );
        for rejected in [
            "",
            "   ",
            "view-source:https://example.com/",
            "javascript:alert(1)",
            "file:///etc/passwd",
            "data:text/html,<h1>x</h1>",
            "browsr://settings",
            "https://",
            "https:///missing-host",
            "https://example.com/\nnewline",
        ] {
            assert!(
                validate_external_url(rejected).is_err(),
                "expected OpenExternalUrl rejection for `{rejected}`"
            );
        }
    }

    #[tokio::test]
    async fn bookmark_settings_update_broadcasts_bookmarks_snapshot() {
        let (state, tx, mut rx) = test_state();
        let mut control_state = DesktopControlState::default();

        apply_control_command(
            &state,
            &mut control_state,
            Some(&tx),
            ShellControlCommand::SettingsUpdate {
                key: "bookmark.add".to_owned(),
                value: r#"{"url":"https://example.test/bm","title":"BM"}"#.to_owned(),
            },
        )
        .await;

        let mut found = false;
        while let Ok(ev) = rx.try_recv() {
            if let HostEvent::StateSnapshot {
                uri,
                revision,
                payload_json,
            } = ev
                && uri == "state://browser/bookmarks"
                && revision > 0
            {
                let parsed: serde_json::Value =
                    serde_json::from_str(&payload_json).expect("valid json");
                assert!(parsed["bookmarks"].is_array());
                found = true;
            }
        }
        assert!(found, "expected state://browser/bookmarks snapshot");
        assert!(crate::desktop_settings::is_allowed_desktop_control_command(
            &ShellControlCommand::OpenExternalUrl {
                url: "https://example.test".to_owned(),
                activation_token: None,
            }
        ));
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

    #[tokio::test]
    async fn extra_desktop_settings_apply_persist_and_broadcast_snapshot() {
        let (state, tx, mut rx) = test_state();
        let temp_dir = std::env::temp_dir().join(format!(
            "axp-desktop-extra-settings-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos())
        ));
        std::fs::create_dir_all(&temp_dir).expect("create temp dir");
        let mut control_state = DesktopControlState {
            settings_dir: Some(temp_dir.clone()),
            ..DesktopControlState::default()
        };

        let updates = [
            ("last_tab_close_behavior", "close_window"),
            ("bookmarks_bar", "true"),
            ("sidebar_mode", "compact"),
            ("open_on_startup", "continue_session"),
            ("confirm_before_closing", "false"),
            ("toolbar_density", "comfortable"),
            ("show_tab_previews", "false"),
            ("restore_pinned_tabs", "false"),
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

        assert_eq!(
            control_state.settings.last_tab_close_behavior,
            LastTabCloseBehavior::CloseWindow
        );
        assert!(control_state.extra.bookmarks_bar);
        assert_eq!(control_state.extra.sidebar_mode, "compact");
        assert_eq!(control_state.extra.open_on_startup, "continue_session");
        assert!(!control_state.extra.confirm_before_closing);
        assert_eq!(control_state.extra.toolbar_density, "comfortable");
        assert!(!control_state.extra.show_tab_previews);
        assert!(!control_state.extra.restore_pinned_tabs);

        // Toggle bookmarks_bar and sidebar_mode.
        for (key, value) in [
            ("bookmarks_bar", "toggle"),
            ("sidebar_mode", "auto_hide"),
            ("sidebar_mode", "collapsed"),
            ("sidebar_mode", "expanded"),
            ("last_tab_close_behavior", "show_home_page"),
        ] {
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
        assert!(!control_state.extra.bookmarks_bar);
        assert_eq!(control_state.extra.sidebar_mode, "expanded");
        assert_eq!(
            control_state.settings.last_tab_close_behavior,
            LastTabCloseBehavior::ShowHomePage
        );

        let reloaded = DesktopControlState::from_host_state(&state, Some(&temp_dir));
        assert_eq!(
            reloaded.settings.last_tab_close_behavior,
            LastTabCloseBehavior::ShowHomePage
        );
        assert_eq!(reloaded.extra.open_on_startup, "continue_session");
        assert_eq!(reloaded.extra.toolbar_density, "comfortable");
        assert!(!reloaded.extra.show_tab_previews);

        let mut last_snapshot = None;
        while let Ok(ev) = rx.try_recv() {
            if let HostEvent::StateSnapshot {
                uri, payload_json, ..
            } = ev
                && uri == "state://browser/settings"
            {
                last_snapshot = Some(payload_json);
            }
        }
        let parsed: serde_json::Value =
            serde_json::from_str(&last_snapshot.expect("settings snapshot")).expect("valid json");
        assert_eq!(parsed["last_tab_close_behavior"], "show_home_page");
        assert_eq!(parsed["bookmarks_bar"], false);
        assert_eq!(parsed["sidebar_mode"], "expanded");
        assert_eq!(parsed["open_on_startup"], "continue_session");
        assert_eq!(parsed["toolbar_density"], "comfortable");
        assert_eq!(parsed["settings"]["sidebar_mode"], "expanded");

        let _ = std::fs::remove_dir_all(&temp_dir);
    }

    #[tokio::test]
    async fn tab_mute_and_bookmark_settings_update_host_authoritatively() {
        let (state, tx, _rx) = test_state();
        let mut control_state = DesktopControlState::default();
        let tab = state
            .commands()
            .create_tab(
                &ActorContext::Human,
                DESKTOP_WINDOW_ID,
                Some("default"),
                "https://www.google.com/",
                &ExecOptions::default(),
            )
            .await
            .expect("create tab");
        assert!(!state.get_tab(tab.tab_id).await.expect("get tab").muted);

        apply_control_command(
            &state,
            &mut control_state,
            Some(&tx),
            ShellControlCommand::SettingsUpdate {
                key: "tab.mute".to_owned(),
                value: "toggle".to_owned(),
            },
        )
        .await;
        assert!(state.get_tab(tab.tab_id).await.expect("get tab").muted);

        apply_control_command(
            &state,
            &mut control_state,
            Some(&tx),
            ShellControlCommand::SettingsUpdate {
                key: "tab.mute".to_owned(),
                value: "false".to_owned(),
            },
        )
        .await;
        assert!(!state.get_tab(tab.tab_id).await.expect("get tab").muted);

        apply_control_command(
            &state,
            &mut control_state,
            Some(&tx),
            ShellControlCommand::SettingsUpdate {
                key: "bookmark.add".to_owned(),
                value: r#"{"url":"https://www.google.com/","title":"Google","folder":"search"}"#
                    .to_owned(),
            },
        )
        .await;
        let saved = state
            .commands()
            .list_bookmarks(None)
            .expect("list bookmarks");
        assert_eq!(saved.len(), 1);
        assert_eq!(saved[0].url, "https://www.google.com/");
        assert_eq!(saved[0].title, "Google");

        apply_control_command(
            &state,
            &mut control_state,
            Some(&tx),
            ShellControlCommand::SettingsUpdate {
                key: "bookmark.remove".to_owned(),
                value: "https://www.google.com/".to_owned(),
            },
        )
        .await;
        let after = state
            .commands()
            .list_bookmarks(None)
            .expect("list bookmarks");
        assert!(after.is_empty());
    }

    #[tokio::test]
    async fn close_last_tab_respects_last_tab_close_behavior() {
        let (state, _tx, _rx) = test_state();
        let mut control_state = DesktopControlState::default();
        let opts = ExecOptions::default();

        let t1 = state
            .commands()
            .create_tab(
                &ActorContext::Human,
                DESKTOP_WINDOW_ID,
                Some("default"),
                "https://www.google.com/",
                &opts,
            )
            .await
            .expect("create t1");

        // Default ShowHomePage: closing the last tab opens browsr://home.
        let replacement =
            close_tab_with_policy(&state, &control_state, "default", t1.tab_id, &opts).await;
        assert!(replacement.is_some());
        let (_, new_url) = replacement.expect("replacement home tab");
        assert_eq!(new_url, HOME_URL);
        let tabs = state.commands().list_tabs(None).await;
        assert_eq!(tabs.len(), 1);
        assert_eq!(tabs[0].url, HOME_URL);

        // CloseWindow: closing the last tab leaves 0 tabs.
        control_state.settings.last_tab_close_behavior = LastTabCloseBehavior::CloseWindow;
        let after_close =
            close_tab_with_policy(&state, &control_state, "default", tabs[0].tab_id, &opts).await;
        assert!(after_close.is_none());
        assert!(state.commands().list_tabs(None).await.is_empty());
    }

    #[tokio::test]
    async fn tab_title_fallback_and_enriched_snapshot_never_show_about_blank() {
        assert_eq!(
            resolve_tab_title("Google", "https://www.google.com/"),
            "Google"
        );
        assert_eq!(
            resolve_tab_title("", "https://www.google.com/"),
            "google.com"
        );
        assert_eq!(
            resolve_tab_title("about:blank", "https://www.google.com/"),
            "google.com"
        );
        assert_eq!(resolve_tab_title("", "browsr://home"), "New Tab");
        assert_eq!(
            resolve_tab_title("about:blank", "browsr://settings"),
            "Settings"
        );
        assert_eq!(resolve_tab_title("", "about:blank"), "New Tab");

        let (state, _tx, _rx) = test_state();
        let tab = state
            .commands()
            .create_tab(
                &ActorContext::Human,
                DESKTOP_WINDOW_ID,
                Some("default"),
                "https://www.google.com/",
                &ExecOptions::default(),
            )
            .await
            .expect("create tab");
        let raw = state
            .build_state_snapshot("state://browser/tabs")
            .await
            .expect("raw tabs snapshot");
        let enriched = crate::desktop_settings::enrich_tabs_snapshot_json(&state, &raw).await;
        let parsed: serde_json::Value = serde_json::from_str(&enriched).expect("valid json");
        let tabs = parsed["tabs"].as_array().expect("tabs array");
        assert_eq!(tabs.len(), 1);
        assert_eq!(tabs[0]["tab_id"], tab.tab_id);
        let title = tabs[0]["title"].as_str().expect("title string");
        assert!(!title.is_empty());
        assert_ne!(title, "about:blank");
    }
}
