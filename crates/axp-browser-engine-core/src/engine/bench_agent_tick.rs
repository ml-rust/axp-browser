//! Agent tick and turn-outcome helpers extracted from [`super::bench`].

use std::sync::Arc;

use crate::js::JsLimits;

use super::bench_subresources::{
    record_turn_subresource_hints, restore_turn_state, take_turn_state,
};
use super::frame_state::{FetchCacheMap, FrameState, apply_turn_side_effects, normalized_origin};
use std::collections::HashMap;

pub(super) type TopAgentTickResult = (
    u32,
    u32,
    Option<u64>,
    Vec<crate::js::JsPendingFetch>,
    Vec<u64>,
    Vec<String>,
    Vec<super::agent_pool::CrossAgentMessage>,
);

pub(super) fn take_pending_nav(frame: &mut FrameState, consume: bool) -> (Option<String>, bool) {
    let nav = if consume {
        frame.pending_navigation.take()
    } else {
        frame.pending_navigation.clone()
    };
    nav.map_or((None, false), |(u, r)| (Some(u), r))
}

pub(super) fn run_top_agent_tick(
    frame: &mut FrameState,
    advance_ms: u64,
    run_raf: bool,
    limits: JsLimits,
    fetch_cache: &Arc<FetchCacheMap>,
    local_storage_by_origin: &mut HashMap<(String, String), HashMap<String, String>>,
) -> TopAgentTickResult {
    if frame.js_actor.is_none() {
        return (0, 0, None, Vec::new(), Vec::new(), Vec::new(), Vec::new());
    }
    let key = (
        super::frame_state::schemeful_site(&frame.url),
        normalized_origin(&frame.url),
    );
    let local_storage = local_storage_by_origin.entry(key).or_default();
    let turn_state = take_turn_state(frame, local_storage);
    let url = frame.url.clone();
    let raf_mode = frame.js_raf_mode;
    let farbling_seed = frame.js_farbling_seed;
    let module_sources = Arc::clone(&frame.module_sources);
    let rt_events = std::mem::take(&mut frame.pending_realtime_events);
    if !rt_events.is_empty()
        && let Some(actor) = frame.js_actor.as_mut()
    {
        actor.queue_realtime_events(rt_events);
    }
    let (returned, tick, err) = match frame.js_actor.as_mut() {
        Some(actor) => actor.tick_frame(
            turn_state,
            advance_ms,
            run_raf,
            limits,
            Some(url),
            Arc::clone(fetch_cache),
            module_sources,
            raf_mode,
            farbling_seed,
        ),
        None => (turn_state, Default::default(), None),
    };
    restore_turn_state(frame, local_storage, returned);
    if let Some(error) = err {
        frame.last_script_error = Some(error.to_string());
    }
    apply_turn_side_effects(frame, &tick.outcome);
    (
        tick.pending_timers,
        tick.pending_raf,
        tick.next_due_ms,
        tick.outcome.pending_fetches,
        tick.outcome.settled_fetch_ids,
        tick.outcome.missing_module_urls,
        tick.outcome.outbound_agent_messages,
    )
}

pub(super) fn finish_turn_outcome(
    frame: &mut FrameState,
    outcome: &crate::js::JsRunOutcome,
    max_hints: usize,
) {
    apply_turn_side_effects(frame, outcome);
    record_turn_subresource_hints(frame, outcome, max_hints);
}
