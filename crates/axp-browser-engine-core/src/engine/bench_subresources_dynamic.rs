//! Dynamic `<script>` and `<img>` event dispatch for completed subresources.

use std::collections::HashMap;
use std::sync::Arc;

use crate::js::{FetchCacheMap, JsLimits, JsRunOutcome};

use super::bench_subresources::{
    find_matching_dynamic_tag_slots, restore_turn_state, take_turn_state,
};
use super::frame_state::{FrameState, append_pending_fetch_hints, apply_turn_side_effects};

pub(super) type PendingFetchMetaMap =
    HashMap<u64, (crate::js::FetchCacheMode, Vec<(String, String)>, String)>;

#[allow(clippy::too_many_arguments)]
pub(super) fn dispatch_dynamic_script_event_on_frame(
    frame: &mut FrameState,
    raw_url: &str,
    event_type: &str,
    limits: JsLimits,
    fetch_cache: &Arc<FetchCacheMap>,
    local_storage: &mut HashMap<String, String>,
    origin: &str,
    pending_fetch_meta: &mut PendingFetchMetaMap,
) {
    dispatch_dynamic_element_event_on_frame(
        frame,
        "script",
        raw_url,
        event_type,
        limits,
        fetch_cache,
        local_storage,
        origin,
        pending_fetch_meta,
    );
}

#[allow(clippy::too_many_arguments)]
pub(super) fn dispatch_dynamic_image_event_on_frame(
    frame: &mut FrameState,
    raw_url: &str,
    event_type: &str,
    limits: JsLimits,
    fetch_cache: &Arc<FetchCacheMap>,
    local_storage: &mut HashMap<String, String>,
    origin: &str,
    pending_fetch_meta: &mut PendingFetchMetaMap,
) {
    dispatch_dynamic_element_event_on_frame(
        frame,
        "img",
        raw_url,
        event_type,
        limits,
        fetch_cache,
        local_storage,
        origin,
        pending_fetch_meta,
    );
}

#[allow(clippy::too_many_arguments)]
fn dispatch_dynamic_element_event_on_frame(
    frame: &mut FrameState,
    tag_name: &str,
    raw_url: &str,
    event_type: &str,
    limits: JsLimits,
    fetch_cache: &Arc<FetchCacheMap>,
    local_storage: &mut HashMap<String, String>,
    origin: &str,
    pending_fetch_meta: &mut PendingFetchMetaMap,
) {
    let script_slots = find_matching_dynamic_tag_slots(frame, tag_name, raw_url);
    if script_slots.is_empty() || frame.js_actor.is_none() {
        return;
    }
    for &pair in &script_slots {
        frame.completed_script_slots.insert(pair);
    }
    let frame_url = frame.url.clone();
    let raf_mode = frame.js_raf_mode;
    let farbling_seed = frame.js_farbling_seed;
    for (slot_idx, slot_gen) in script_slots {
        let turn_state = take_turn_state(frame, local_storage);
        let (returned, dispatch_res) = match frame.js_actor.as_mut() {
            Some(actor) => actor.dispatch_dom_event(
                turn_state,
                slot_idx,
                slot_gen,
                event_type.to_owned(),
                false,
                false,
                None,
                limits,
                Some(frame_url.clone()),
                Arc::clone(fetch_cache),
                raf_mode,
                farbling_seed,
            ),
            None => (turn_state, Ok(JsRunOutcome::default())),
        };
        restore_turn_state(frame, local_storage, returned);
        match dispatch_res {
            Ok(outcome) => {
                apply_turn_side_effects(frame, &outcome);
                append_pending_fetch_hints(
                    &mut frame.pending_tick_subresources,
                    &outcome.pending_fetches,
                );
                for pf in &outcome.pending_fetches {
                    let req_origin = pf
                        .request_origin
                        .clone()
                        .unwrap_or_else(|| origin.to_owned());
                    pending_fetch_meta.insert(
                        pf.request_id,
                        (pf.cache_mode, pf.headers.clone(), req_origin),
                    );
                }
            }
            Err(error) => frame.last_script_error = Some(error.to_string()),
        }
    }
}
