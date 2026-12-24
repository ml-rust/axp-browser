//! Desktop shell control dispatch, viewer input forwarding, and frame capture helpers.

use axp_browser_host::{
    ActorContext, BrowserServerState, EngineAdapter, ExecOptions, SocketPairAdapter,
};
use axp_browser_ipc::WireInputEvent;
use axp_browser_present::{DamageRect, SidebandFrameMeta, ViewerInputEvent};
use axp_browser_proto::{DevToolsPerfMetrics, DevToolsSnapshot, ShellControlCommand, WELCOME_URL};

use crate::desktop::{DESKTOP_WINDOW_ID, active_tab_frame};
use crate::desktop_downloads::{self, DesktopDownloads};
use crate::desktop_permissions;
use crate::desktop_transport::DesktopSidebandSession;

/// Borrowed context for handling a single [`ShellControlCommand`] in the desktop host loop.
pub(crate) struct DesktopControlCtx<'a> {
    pub(crate) profile_id: &'a str,
    pub(crate) server: &'a mut DesktopSidebandSession,
    pub(crate) state: &'a BrowserServerState<SocketPairAdapter>,
    pub(crate) downloads: &'a DesktopDownloads,
    pub(crate) apply_update_on_restart: &'a mut bool,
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

async fn push_frame_for(
    server: &mut DesktopSidebandSession,
    state: &BrowserServerState<SocketPairAdapter>,
    frame_id: u64,
    url: &str,
    size: (u32, u32),
    frame_seq: &mut u64,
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
    )
    .await
}

async fn navigate_and_push_frame_mode(
    server: &mut DesktopSidebandSession,
    state: &BrowserServerState<SocketPairAdapter>,
    tab_id: u64,
    url: &str,
    replace: bool,
    size: (u32, u32),
    frame_seq: &mut u64,
) -> Result<bool, String> {
    let nav_res = if replace {
        state
            .commands()
            .navigate_replace(&ActorContext::Human, tab_id, url, &ExecOptions::default())
            .await
    } else {
        state
            .commands()
            .navigate(&ActorContext::Human, tab_id, url, &ExecOptions::default())
            .await
    };
    let nav = match nav_res {
        Ok(nav) => nav,
        Err(err) => {
            eprintln!("axp-browser desktop: navigate({url}) failed: {err}");
            return Ok(false);
        }
    };
    push_frame_for(server, state, nav.frame_id, &nav.url, size, frame_seq).await?;
    Ok(true)
}

async fn navigate_and_push_frame(
    server: &mut DesktopSidebandSession,
    state: &BrowserServerState<SocketPairAdapter>,
    tab_id: u64,
    url: &str,
    size: (u32, u32),
    frame_seq: &mut u64,
) -> Result<bool, String> {
    navigate_and_push_frame_mode(server, state, tab_id, url, false, size, frame_seq).await
}

/// Forward a viewer input event to the active tab and push an updated frame if needed.
pub(crate) async fn handle_viewer_input(
    server: &mut DesktopSidebandSession,
    state: &BrowserServerState<SocketPairAdapter>,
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
    let Some((tab_id, frame_id, url)) = active_tab_frame(state).await else {
        return Ok(());
    };
    let outcome = match state.commands().send_human_input(tab_id, wire_event).await {
        Ok(outcome) => outcome,
        Err(err) => {
            eprintln!("axp-browser desktop: send_human_input failed: {err}");
            return Ok(());
        }
    };
    if let Some(target_url) = outcome.navigate_url {
        let _ = navigate_and_push_frame_mode(
            server,
            state,
            tab_id,
            &target_url,
            outcome.navigate_replace,
            size,
            frame_seq,
        )
        .await?;
        return Ok(());
    }
    if outcome.applied {
        push_frame_for(server, state, frame_id, &url, size, frame_seq).await?;
    }
    Ok(())
}

/// Dispatch a privileged desktop control command to downloads, crashes, permissions, or tabs.
pub(crate) async fn handle_desktop_control(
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
        ctx.state.permission_broker(),
        ctx.state.prompt_coordinator(),
    ) {
        return Ok(());
    }
    handle_tab_control(command, ctx).await
}

async fn handle_navigation_control(
    command: ShellControlCommand,
    ctx: &mut DesktopControlCtx<'_>,
    opts: &ExecOptions,
) -> Result<Option<(u64, String)>, String> {
    match command {
        ShellControlCommand::Navigate { tab_id, url } => {
            if desktop_downloads::check_http_download_intercept(ctx.downloads, &url)
                .await
                .is_some()
            {
                return Ok(None);
            }
            ctx.state.prompt_coordinator().cancel_tab(tab_id, None);
            let _ = navigate_and_push_frame(
                ctx.server,
                ctx.state,
                tab_id,
                &url,
                ctx.size,
                ctx.frame_seq,
            )
            .await?;
            Ok(None)
        }
        ShellControlCommand::Back { tab_id } => {
            ctx.state.prompt_coordinator().cancel_tab(tab_id, None);
            Ok(ctx
                .state
                .commands()
                .go_back(&ActorContext::Human, tab_id, opts)
                .await
                .ok()
                .map(|n| (n.frame_id, n.url)))
        }
        ShellControlCommand::Forward { tab_id } => {
            ctx.state.prompt_coordinator().cancel_tab(tab_id, None);
            Ok(ctx
                .state
                .commands()
                .go_forward(&ActorContext::Human, tab_id, opts)
                .await
                .ok()
                .map(|n| (n.frame_id, n.url)))
        }
        ShellControlCommand::Reload { tab_id } => {
            ctx.state.prompt_coordinator().cancel_tab(tab_id, None);
            Ok(ctx
                .state
                .commands()
                .reload(&ActorContext::Human, tab_id, opts)
                .await
                .ok()
                .map(|n| (n.frame_id, n.url)))
        }
        _ => Ok(None),
    }
}

async fn handle_tab_lifecycle_control(
    command: ShellControlCommand,
    ctx: &DesktopControlCtx<'_>,
    opts: &ExecOptions,
) -> Option<(u64, String)> {
    match command {
        ShellControlCommand::CreateTab { url } => {
            let target = url.as_deref().unwrap_or(WELCOME_URL);
            ctx.state
                .commands()
                .create_tab(
                    &ActorContext::Human,
                    DESKTOP_WINDOW_ID,
                    Some(ctx.profile_id),
                    target,
                    opts,
                )
                .await
                .ok()
                .map(|t| (t.frame_id, t.url))
        }
        ShellControlCommand::CloseTab { tab_id } => {
            ctx.state.prompt_coordinator().cancel_tab(tab_id, None);
            let closed = ctx
                .state
                .commands()
                .close_tab(&ActorContext::Human, tab_id, opts)
                .await
                .ok()?;
            let next = closed.next_active_tab_id?;
            ctx.state
                .get_tab(next)
                .await
                .ok()
                .map(|t| (t.root_frame_id, t.url))
        }
        ShellControlCommand::ActivateTab { tab_id } => ctx
            .state
            .commands()
            .activate_tab(&ActorContext::Human, DESKTOP_WINDOW_ID, tab_id, opts)
            .await
            .ok()
            .map(|t| (t.frame_id, t.url)),
        _ => None,
    }
}

async fn apply_control_command(
    state: &BrowserServerState<SocketPairAdapter>,
    command: ShellControlCommand,
) {
    let (tab_id, res) = match command {
        ShellControlCommand::TakeOver { tab_id } => {
            let res = state
                .mutate_tab(tab_id, |tab| {
                    let next_gen = tab.arbiter.request_human_control();
                    tab.arbiter.finish_takeover();
                    next_gen
                })
                .await;
            (tab_id, res)
        }
        ShellControlCommand::ResumeAgent { tab_id } => {
            let res = state
                .mutate_tab(tab_id, |tab| tab.arbiter.release_human_control(true))
                .await;
            (tab_id, res)
        }
        _ => return,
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
            eprintln!("axp-browser desktop: control transfer failed for tab {tab_id}: {err}");
        }
    }
}

async fn handle_tab_control(
    command: ShellControlCommand,
    mut ctx: DesktopControlCtx<'_>,
) -> Result<(), String> {
    let opts = ExecOptions::default();
    let frame = match &command {
        ShellControlCommand::Navigate { .. }
        | ShellControlCommand::Back { .. }
        | ShellControlCommand::Forward { .. }
        | ShellControlCommand::Reload { .. } => {
            handle_navigation_control(command, &mut ctx, &opts).await?
        }
        ShellControlCommand::CreateTab { .. }
        | ShellControlCommand::CloseTab { .. }
        | ShellControlCommand::ActivateTab { .. } => {
            handle_tab_lifecycle_control(command, &ctx, &opts).await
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
        push_frame_for(ctx.server, ctx.state, fid, &url, ctx.size, ctx.frame_seq).await?;
    }
    Ok(())
}

/// Capture an RGBA frame and live DevTools snapshot from the adapter and send it to the viewer.
pub(crate) async fn send_captured_frame(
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
