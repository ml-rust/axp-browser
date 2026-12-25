//! Cross-agent message draining, dispatch handlers, and pool ticking.

use std::collections::HashMap;
use std::sync::Arc;

use super::agent_pool::CrossAgentMessage;
use super::agent_ports::{
    complete_transferred_ports, deliver_port_message_to_owner, handle_post_message_msg,
};
use super::agent_routing::{
    MAX_AGENT_MESSAGE_HOPS, PendingAgentOutcome, PendingFetchMetaMap, child_agent_limits,
    is_javascript_url, record_child_outcome, restore_agent_turn_state, sync_agent_local_storage,
    take_agent_turn_state,
};
use super::bench_subresources::{restore_turn_state, take_turn_state};
use super::frame_state::{FrameState, apply_turn_side_effects, normalized_origin, schemeful_site};
use crate::js::{FetchCacheMap, JsLimits, SerializedValue};

/// Drain cross-agent messages in both directions up to [`MAX_AGENT_MESSAGE_HOPS`].
#[allow(clippy::too_many_arguments)]
pub(super) fn drain_agent_messages(
    frame: &mut FrameState,
    initial_messages: &mut Vec<CrossAgentMessage>,
    limits: JsLimits,
    fetch_cache: &Arc<FetchCacheMap>,
    storage_store: &mut HashMap<(String, String), HashMap<String, String>>,
    pending_fetch_meta: &mut PendingFetchMetaMap,
) {
    let top_key = (schemeful_site(&frame.url), normalized_origin(&frame.url));
    let mut local_storage = storage_store.remove(&top_key).unwrap_or_default();
    let local_storage = &mut local_storage;
    let mut queue = std::mem::take(initial_messages);
    let mut hops = 0usize;
    while !queue.is_empty() && hops < MAX_AGENT_MESSAGE_HOPS {
        hops = hops.saturating_add(1);
        let batch = std::mem::take(&mut queue);
        for msg in batch {
            if super::oopif_routing::maybe_queue_remote_cross_agent_msg(frame, &msg) {
                continue;
            }
            match msg {
                pm @ CrossAgentMessage::PostMessage { .. } => handle_post_message_msg(
                    frame,
                    pm,
                    limits,
                    fetch_cache,
                    local_storage,
                    storage_store,
                    pending_fetch_meta,
                    &mut queue,
                ),
                CrossAgentMessage::PortMessage {
                    port_id,
                    peer_id,
                    payload,
                    transferred_port_ids,
                    transferred_port_peers,
                } => handle_port_message_msg(
                    frame,
                    port_id,
                    peer_id,
                    payload,
                    transferred_port_ids,
                    transferred_port_peers,
                    limits,
                    fetch_cache,
                    local_storage,
                    pending_fetch_meta,
                    &mut queue,
                ),
                CrossAgentMessage::Navigate {
                    target_frame_id,
                    url,
                    replace,
                    source_frame_id,
                    source_origin: _,
                } => handle_navigate_msg(frame, target_frame_id, url, replace, source_frame_id),
                CrossAgentMessage::FrameLoaded {
                    parent_frame_id,
                    child_frame_id: _,
                    iframe_slot,
                    generation,
                } => handle_frame_loaded_msg(
                    frame,
                    parent_frame_id,
                    iframe_slot,
                    generation,
                    limits,
                    fetch_cache,
                    local_storage,
                    storage_store,
                    pending_fetch_meta,
                    &mut queue,
                ),
                CrossAgentMessage::Focus { .. }
                | CrossAgentMessage::Blur { .. }
                | CrossAgentMessage::Close { .. } => {}
            }
        }
    }
    storage_store.insert(top_key, std::mem::take(local_storage));
}

#[allow(clippy::too_many_arguments)]
fn handle_port_message_msg(
    frame: &mut FrameState,
    port_id: u64,
    peer_id: u64,
    payload: SerializedValue,
    transferred_port_ids: Vec<u64>,
    transferred_port_peers: Vec<u64>,
    limits: JsLimits,
    fetch_cache: &Arc<FetchCacheMap>,
    local_storage: &mut HashMap<String, String>,
    pending_fetch_meta: &mut PendingFetchMetaMap,
    queue: &mut Vec<CrossAgentMessage>,
) {
    let Some((target_owner, resolved_peer_id, msg_payload, msg_ports, msg_peers)) =
        frame.port_table.enqueue_for_peer(
            port_id,
            peer_id,
            payload,
            transferred_port_ids,
            transferred_port_peers,
        )
    else {
        return;
    };
    let forwarded = deliver_port_message_to_owner(
        frame,
        &target_owner,
        resolved_peer_id,
        msg_payload,
        msg_ports.clone(),
        msg_peers,
        limits,
        fetch_cache,
        local_storage,
        pending_fetch_meta,
        queue,
    );
    if !msg_ports.is_empty() {
        complete_transferred_ports(
            frame,
            &msg_ports,
            &target_owner,
            &forwarded,
            limits,
            fetch_cache,
            local_storage,
            pending_fetch_meta,
            queue,
        );
    }
}

fn handle_navigate_msg(
    frame: &mut FrameState,
    target_frame_id: u64,
    url: String,
    replace: bool,
    source_frame_id: u64,
) {
    let src_origin = frame
        .frame_tree
        .node(source_frame_id)
        .map_or_else(|| "null".to_owned(), |n| n.origin.clone());
    let dst_origin = frame
        .frame_tree
        .node(target_frame_id)
        .map_or_else(|| "null".to_owned(), |n| n.origin.clone());
    if is_javascript_url(&url) && (src_origin == "null" || src_origin != dst_origin) {
        return;
    }
    if target_frame_id == frame.frame_tree.root_frame_id() {
        frame.pending_navigation = Some((url, replace));
    }
}

#[allow(clippy::too_many_arguments)]
fn handle_frame_loaded_msg(
    frame: &mut FrameState,
    parent_frame_id: u64,
    iframe_slot: u32,
    generation: u32,
    limits: JsLimits,
    fetch_cache: &Arc<FetchCacheMap>,
    local_storage: &mut HashMap<String, String>,
    storage_store: &mut HashMap<(String, String), HashMap<String, String>>,
    pending_fetch_meta: &mut PendingFetchMetaMap,
    queue: &mut Vec<CrossAgentMessage>,
) {
    if parent_frame_id != frame.frame_tree.current_doc_frame_id() {
        super::agent_nested::fire_agent_frame_loaded(
            frame,
            parent_frame_id,
            iframe_slot,
            generation,
            limits,
            fetch_cache,
            storage_store,
            pending_fetch_meta,
            queue,
        );
        return;
    }
    if frame.js_actor.is_none() {
        return;
    }
    let url = frame.url.clone();
    let raf_mode = frame.js_raf_mode;
    let farbling_seed = frame.js_farbling_seed;
    let module_sources = Arc::clone(&frame.module_sources);
    let turn_state = take_turn_state(frame, local_storage);
    if let Some(actor) = frame.js_actor.as_mut() {
        let (returned, outcome, err) = actor.fire_iframe_onload(
            turn_state,
            iframe_slot,
            generation,
            limits,
            Some(url),
            Arc::clone(fetch_cache),
            module_sources,
            raf_mode,
            farbling_seed,
        );
        restore_turn_state(frame, local_storage, returned);
        if let Some(error) = err {
            frame.last_script_error = Some(error.to_string());
        }
        apply_turn_side_effects(frame, &outcome);
        queue.extend(outcome.outbound_agent_messages.iter().cloned());
    } else {
        restore_turn_state(frame, local_storage, turn_state);
    }
}

/// Tick every live [`OriginAgent`] independently of the parent frame's fuel and drain messages.
#[allow(clippy::too_many_arguments)]
pub(super) fn tick_agent_pool(
    frame: &mut FrameState,
    advance_ms: u64,
    run_raf: bool,
    limits: JsLimits,
    fetch_cache: &Arc<FetchCacheMap>,
    storage_store: &mut HashMap<(String, String), HashMap<String, String>>,
    pending_fetch_meta: &mut PendingFetchMetaMap,
) -> (u32, u32, Option<u64>) {
    if frame.agent_pool.agent_count() == 0 {
        return (0, 0, None);
    }
    let child_limits = child_agent_limits(limits);
    let parent_tree = frame.frame_tree.clone();
    let module_sources = Arc::clone(&frame.module_sources);
    let raf_mode = frame.js_raf_mode;
    let farbling_seed = frame.js_farbling_seed;

    let mut total_timers = 0u32;
    let mut total_raf = 0u32;
    let mut min_due: Option<u64> = None;
    let mut pending_outcomes: Vec<PendingAgentOutcome> = Vec::new();
    let mut outbound = Vec::new();

    for (_key, agent) in frame.agent_pool.iter_mut() {
        let primary_fid = agent.primary_frame_id;
        let Some((child_url, child_origin, child_opaque)) = agent
            .docs
            .get(&primary_fid)
            .map(|d| (d.url.clone(), d.origin.clone(), d.opaque_origin))
        else {
            continue;
        };
        let before_ls = agent.local_storage.clone();
        let turn_state = take_agent_turn_state(agent, &parent_tree);
        let (returned, tick, _err) = agent.actor.tick_frame(
            turn_state,
            advance_ms,
            run_raf,
            child_limits,
            Some(child_url),
            Arc::clone(fetch_cache),
            Arc::clone(&module_sources),
            raf_mode,
            farbling_seed,
        );
        restore_agent_turn_state(agent, returned);
        let after_ls = agent.local_storage.clone();
        total_timers = total_timers.saturating_add(tick.pending_timers);
        total_raf = total_raf.saturating_add(tick.pending_raf);
        if let Some(due) = tick.next_due_ms {
            min_due = Some(min_due.map_or(due, |cur| cur.min(due)));
        }
        pending_outcomes.push((
            child_origin,
            child_opaque,
            tick.outcome,
            before_ls,
            after_ls,
        ));
    }

    for (child_origin, child_opaque, outcome, before_ls, after_ls) in pending_outcomes {
        sync_agent_local_storage(
            frame,
            &child_origin,
            child_opaque,
            &before_ls,
            &after_ls,
            storage_store,
        );
        record_child_outcome(
            frame,
            &child_origin,
            &outcome,
            pending_fetch_meta,
            &mut outbound,
        );
    }
    drain_agent_messages(
        frame,
        &mut outbound,
        limits,
        fetch_cache,
        storage_store,
        pending_fetch_meta,
    );
    (total_timers, total_raf, min_due)
}
