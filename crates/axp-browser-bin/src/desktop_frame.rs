//! Viewer input forwarding and RGBA/DevTools frame capture helpers for desktop sessions.

use axp_browser_host::{ActorContext, BrowserServerState, EngineAdapter};
use axp_browser_ipc::WireInputEvent;
use axp_browser_present::{DamageRect, SidebandFrameMeta, ViewerInputEvent};
use axp_browser_proto::{DevToolsPerfMetrics, DevToolsSnapshot};

use crate::desktop::active_tab_frame;
use crate::desktop_settings::resolve_tab_title;
use crate::desktop_transport::DesktopSidebandSession;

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

pub(crate) async fn push_frame_for<A: EngineAdapter + 'static>(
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
/// that the caller should spawn asynchronously via `LiveTabScheduler::spawn_user_navigation`.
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
        snap.title = resolve_tab_title(&snap.title, url);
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
