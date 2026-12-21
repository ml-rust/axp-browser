//! Shared `ObservationCache` helpers and 80/20 head/tail retention for `observe` and `query`.

use axp_browser_ipc::WireObservation;
use axp_core::Error as AxpError;

use crate::adapter::EngineAdapter;
use crate::cache::DEFAULT_CONFIRM_REVISION_TIMEOUT;
use crate::error::HostError;
use crate::server::provider::schemas::map_host_err;
use crate::server::state::BrowserServerState;

pub(super) fn cache_if_patch<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    tab_id: u64,
    max_nodes: u32,
    obs: &WireObservation,
) {
    if let WireObservation::Patch(patch) = obs
        && patch.is_snapshot
        && let Ok(mut cache) = state.observation_cache().lock()
    {
        cache.insert_with_max_nodes(tab_id, patch.clone(), max_nodes);
    }
}

pub(super) fn invalidate_tab_cache<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    tab_id: u64,
) {
    if let Ok(mut cache) = state.observation_cache().lock() {
        cache.invalidate_tab(tab_id);
    }
}

pub(super) fn invalidate_frame_cache<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    frame_id: u64,
) {
    if let Ok(mut cache) = state.observation_cache().lock() {
        cache.invalidate_frame(frame_id);
    }
}

pub(super) async fn fetch_cached_observation<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    tab_id: u64,
    frame_id: u64,
    max_nodes: u32,
) -> Result<WireObservation, AxpError> {
    let hit = state
        .observation_cache()
        .lock()
        .ok()
        .and_then(|cache| cache.lookup(frame_id))
        .filter(|cached| cached.max_nodes == max_nodes);
    if let Some(cached) = hit {
        return Ok(WireObservation::Patch(cached.patch));
    }
    let obs = state
        .adapter()
        .observe(frame_id, None, max_nodes)
        .await
        .map_err(map_host_err)?;
    cache_if_patch(state, tab_id, max_nodes, &obs);
    Ok(obs)
}

pub(super) async fn fetch_consistent_observation<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    tab_id: u64,
    frame_id: u64,
    max_nodes: u32,
) -> Result<WireObservation, AxpError> {
    let last_known_rev = state
        .observation_cache()
        .lock()
        .ok()
        .and_then(|cache| cache.get(frame_id).map(|entry| entry.mutation_seq))
        .unwrap_or(0);
    let wm = tokio::time::timeout(
        DEFAULT_CONFIRM_REVISION_TIMEOUT,
        state.adapter().watermark(frame_id),
    )
    .await
    .map_err(|_| map_host_err(HostError::RendererUnresponsive { last_known_rev }))?
    .map_err(map_host_err)?;

    let hit = state.observation_cache().lock().ok().and_then(|mut cache| {
        if let Some(cached) = cache
            .lookup_if_fresh(frame_id, wm.document_epoch, wm.mutation_seq)
            .filter(|entry| entry.max_nodes == max_nodes)
        {
            Some(cached)
        } else {
            cache.invalidate_frame(frame_id);
            None
        }
    });
    if let Some(cached) = hit {
        return Ok(WireObservation::Patch(cached.patch));
    }

    let obs = tokio::time::timeout(
        DEFAULT_CONFIRM_REVISION_TIMEOUT,
        state.adapter().observe(frame_id, None, max_nodes),
    )
    .await
    .map_err(|_| map_host_err(HostError::RendererUnresponsive { last_known_rev }))?
    .map_err(map_host_err)?;
    cache_if_patch(state, tab_id, max_nodes, &obs);
    Ok(obs)
}

/// Retain 80% head and 20% tail items when `all.len() > cap`, returning `(kept, dropped)`.
pub(super) fn apply_head_tail_budget<T>(mut all: Vec<T>, cap: usize) -> (Vec<T>, usize) {
    if all.len() <= cap {
        return (all, 0);
    }
    if cap == 0 {
        let dropped = all.len();
        return (Vec::new(), dropped);
    }
    let head_count = ((cap * 4) / 5).max(1);
    let tail_count = cap.saturating_sub(head_count);
    let dropped = all.len().saturating_sub(cap);
    let tail_start = all.len().saturating_sub(tail_count);
    let tail = all.split_off(tail_start);
    all.truncate(head_count);
    all.extend(tail);
    (all, dropped)
}
