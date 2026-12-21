//! Live `AF_UNIX` presentation sideband accept loop wired to [`BrowserServerState`].

use std::sync::Arc;

use axp_browser_present::{SidebandServer, ViewerInputEvent};
use tokio::net::{UnixListener, UnixStream};
use tokio::sync::watch;

use crate::adapter::EngineAdapter;
use crate::error::HostError;
use crate::server::state::BrowserServerState;
use crate::viewer::ViewerBridge;

/// Default maximum capture width used when publishing live viewer frames.
pub const DEFAULT_SIDEBAND_CAPTURE_WIDTH: u32 = 1280;
/// Default maximum capture height used when publishing live viewer frames.
pub const DEFAULT_SIDEBAND_CAPTURE_HEIGHT: u32 = 720;

#[derive(Debug, Clone, Copy)]
struct SidebandTabBinding {
    tab_id: u64,
    root_frame_id: u64,
    viewport_rev: u64,
    bound_control_gen: u64,
}

/// Accept viewer sideband connections on `listener`, authenticate them against active tab
/// surface tokens, publish live captured frames, and dispatch human input until `shutdown_rx`
/// resolves to `true`.
pub async fn run_sideband_accept_loop<A: EngineAdapter + 'static>(
    listener: UnixListener,
    state: Arc<BrowserServerState<A>>,
    expected_uid: u32,
    mut shutdown_rx: watch::Receiver<bool>,
) {
    loop {
        let accept_res = tokio::select! {
            biased;
            changed = shutdown_rx.changed() => {
                if changed.is_err() || *shutdown_rx.borrow() {
                    break;
                }
                continue;
            }
            res = listener.accept() => res,
        };
        let Ok((stream, _)) = accept_res else {
            break;
        };
        let state_clone = Arc::clone(&state);
        let conn_shutdown = shutdown_rx.clone();
        tokio::spawn(async move {
            handle_sideband_connection(stream, state_clone, expected_uid, conn_shutdown).await;
        });
    }
}

async fn collect_surface_candidates<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
) -> Vec<(SidebandTabBinding, String)> {
    let snapshots = state.list_snapshots();
    let mut candidates = Vec::new();
    for snap in snapshots {
        if let Ok(tab) = state.get_tab(snap.tab_id).await
            && let Some(token) = tab.surface_token
        {
            candidates.push((
                SidebandTabBinding {
                    tab_id: tab.tab_id,
                    root_frame_id: tab.root_frame_id,
                    viewport_rev: tab.viewport_rev,
                    bound_control_gen: tab.arbiter.control_generation(),
                },
                token,
            ));
        }
    }
    candidates
}

async fn capture_and_publish<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    bridge: &ViewerBridge,
    frame_id: u64,
    viewport_rev: u64,
) -> Result<(), HostError> {
    let capture = state
        .adapter()
        .capture(
            frame_id,
            DEFAULT_SIDEBAND_CAPTURE_WIDTH,
            DEFAULT_SIDEBAND_CAPTURE_HEIGHT,
        )
        .await?;
    let _ = bridge
        .publish_frame(
            frame_id,
            viewport_rev,
            capture.width,
            capture.height,
            &capture.rgba,
        )
        .await?;
    Ok(())
}

async fn handle_sideband_connection<A: EngineAdapter + 'static>(
    stream: UnixStream,
    state: Arc<BrowserServerState<A>>,
    expected_uid: u32,
    mut shutdown_rx: watch::Receiver<bool>,
) {
    let candidates = collect_surface_candidates(&state).await;
    let Ok((server, binding)) =
        SidebandServer::authenticate_viewer_matching(stream, &candidates, expected_uid).await
    else {
        return;
    };
    let mut bridge = ViewerBridge::new(server);
    if capture_and_publish(&state, &bridge, binding.root_frame_id, binding.viewport_rev)
        .await
        .is_err()
    {
        return;
    }

    loop {
        let event = tokio::select! {
            biased;
            changed = shutdown_rx.changed() => {
                if changed.is_err() || *shutdown_rx.borrow() {
                    return;
                }
                continue;
            }
            res = bridge.recv_input() => match res {
                Ok(ev) => ev,
                Err(_) => return,
            },
        };
        if matches!(event, ViewerInputEvent::AckFrame { .. }) {
            continue;
        }
        let Ok(tab) = state.get_tab(binding.tab_id).await else {
            return;
        };
        if let Ok(Some(_)) = bridge
            .dispatch_input(
                state.adapter(),
                &tab.arbiter,
                tab.root_frame_id,
                binding.bound_control_gen,
                event,
            )
            .await
        {
            let _ = capture_and_publish(&state, &bridge, tab.root_frame_id, tab.viewport_rev).await;
        }
    }
}
