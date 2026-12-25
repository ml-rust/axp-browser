//! Cross-agent `MessagePort` transfer registration and delivery helpers.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use super::agent_pool::CrossAgentMessage;
use super::agent_routing::{
    PendingFetchMetaMap, child_agent_limits, record_child_outcome, restore_agent_turn_state,
    sync_agent_local_storage, take_agent_turn_state,
};
use super::bench_subresources::{restore_turn_state, take_turn_state};
use super::frame_state::{FrameState, apply_turn_side_effects};
use super::port_table::{MessagePortTable, PortOwner};
use crate::js::{FetchCacheMap, JsLimits, SerializedValue};

/// Register any transferred `MessagePort`s found in `msgs` as owned by `sender_owner`
/// and mark them in transit immediately so subsequent messages in the same batch queue in FIFO order.
pub(super) fn register_outbound_ports(
    port_table: &mut MessagePortTable,
    sender_owner: &PortOwner,
    msgs: &[CrossAgentMessage],
) -> HashSet<u64> {
    let mut forwarded = HashSet::new();
    for msg in msgs {
        let (ids, peers) = match msg {
            CrossAgentMessage::PostMessage {
                port_ids,
                port_peers,
                ..
            } => (port_ids.as_slice(), port_peers.as_slice()),
            CrossAgentMessage::PortMessage {
                transferred_port_ids,
                transferred_port_peers,
                ..
            } => (
                transferred_port_ids.as_slice(),
                transferred_port_peers.as_slice(),
            ),
            _ => continue,
        };
        for (idx, &pid) in ids.iter().enumerate() {
            if pid != 0 {
                let peer_id = peers.get(idx).copied().unwrap_or(0);
                port_table.ensure_registered(pid, peer_id, sender_owner.clone());
                port_table.begin_transfer(pid);
                forwarded.insert(pid);
            }
        }
    }
    forwarded
}

#[allow(clippy::too_many_arguments)]
pub(super) fn deliver_port_message_to_owner(
    frame: &mut FrameState,
    owner: &PortOwner,
    port_id: u64,
    payload: SerializedValue,
    transferred_port_ids: Vec<u64>,
    transferred_port_peers: Vec<u64>,
    limits: JsLimits,
    fetch_cache: &Arc<FetchCacheMap>,
    local_storage: &mut HashMap<String, String>,
    pending_fetch_meta: &mut PendingFetchMetaMap,
    queue: &mut Vec<CrossAgentMessage>,
) -> HashSet<u64> {
    match owner {
        PortOwner::ChildAgent(key) => {
            let parent_tree = frame.frame_tree.clone();
            let child_limits = child_agent_limits(limits);
            let module_sources = Arc::clone(&frame.module_sources);
            let raf_mode = frame.js_raf_mode;
            let farbling_seed = frame.js_farbling_seed;
            let Some(agent) = frame.agent_pool.get_agent_mut(key) else {
                return HashSet::new();
            };
            let primary_fid = agent.primary_frame_id;
            let (child_url, child_origin) = agent.docs.get(&primary_fid).map_or_else(
                || (String::new(), "null".to_owned()),
                |d| (d.url.clone(), d.origin.clone()),
            );
            let turn_state = take_agent_turn_state(agent, &parent_tree);
            let (returned, outcome, err) = agent.actor.deliver_port_message(
                turn_state,
                port_id,
                payload,
                transferred_port_ids,
                transferred_port_peers,
                child_limits,
                (!child_url.is_empty()).then_some(child_url),
                Arc::clone(fetch_cache),
                module_sources,
                raf_mode,
                farbling_seed,
            );
            restore_agent_turn_state(agent, returned);
            if let Some(error) = err {
                frame.last_script_error = Some(error.to_string());
            }
            let forwarded = register_outbound_ports(
                &mut frame.port_table,
                owner,
                &outcome.outbound_agent_messages,
            );
            record_child_outcome(frame, &child_origin, &outcome, pending_fetch_meta, queue);
            forwarded
        }
        PortOwner::TopAgent => {
            if frame.js_actor.is_none() {
                return HashSet::new();
            }
            let url = frame.url.clone();
            let raf_mode = frame.js_raf_mode;
            let farbling_seed = frame.js_farbling_seed;
            let module_sources = Arc::clone(&frame.module_sources);
            let turn_state = take_turn_state(frame, local_storage);
            let Some(actor) = frame.js_actor.as_mut() else {
                restore_turn_state(frame, local_storage, turn_state);
                return HashSet::new();
            };
            let (returned, outcome, err) = actor.deliver_port_message(
                turn_state,
                port_id,
                payload,
                transferred_port_ids,
                transferred_port_peers,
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
            let forwarded = register_outbound_ports(
                &mut frame.port_table,
                owner,
                &outcome.outbound_agent_messages,
            );
            queue.extend(outcome.outbound_agent_messages.iter().cloned());
            forwarded
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn complete_transferred_ports(
    frame: &mut FrameState,
    port_ids: &[u64],
    target_owner: &PortOwner,
    forwarded_by_target: &HashSet<u64>,
    limits: JsLimits,
    fetch_cache: &Arc<FetchCacheMap>,
    local_storage: &mut HashMap<String, String>,
    pending_fetch_meta: &mut PendingFetchMetaMap,
    queue: &mut Vec<CrossAgentMessage>,
) {
    for &pid in port_ids {
        if pid == 0 || forwarded_by_target.contains(&pid) {
            continue;
        }
        let queued = frame
            .port_table
            .complete_transfer(pid, target_owner.clone());
        for (q_payload, q_transferred, q_transferred_peers) in queued {
            let nested_forwarded = deliver_port_message_to_owner(
                frame,
                target_owner,
                pid,
                q_payload,
                q_transferred.clone(),
                q_transferred_peers,
                limits,
                fetch_cache,
                local_storage,
                pending_fetch_meta,
                queue,
            );
            if !q_transferred.is_empty() {
                complete_transferred_ports(
                    frame,
                    &q_transferred,
                    target_owner,
                    &nested_forwarded,
                    limits,
                    fetch_cache,
                    local_storage,
                    pending_fetch_meta,
                    queue,
                );
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn handle_post_message_msg(
    frame: &mut FrameState,
    msg: CrossAgentMessage,
    limits: JsLimits,
    fetch_cache: &Arc<FetchCacheMap>,
    local_storage: &mut HashMap<String, String>,
    storage_store: &mut HashMap<(String, String), HashMap<String, String>>,
    pending_fetch_meta: &mut PendingFetchMetaMap,
    queue: &mut Vec<CrossAgentMessage>,
) {
    let CrossAgentMessage::PostMessage {
        target_frame_id,
        target_epoch,
        source_frame_id,
        source_origin: _,
        target_origin,
        payload,
        port_ids,
        port_peers,
    } = msg
    else {
        return;
    };
    let Some(target_node) = frame.frame_tree.node(target_frame_id) else {
        return;
    };
    if target_node.closed || (target_epoch != 0 && target_node.epoch != target_epoch) {
        return;
    }
    let sender_owner = frame
        .agent_pool
        .key_for_frame(source_frame_id)
        .cloned()
        .map_or(PortOwner::TopAgent, PortOwner::ChildAgent);
    for (idx, &pid) in port_ids.iter().enumerate() {
        if pid != 0 {
            let peer_id = port_peers.get(idx).copied().unwrap_or(0);
            frame
                .port_table
                .ensure_registered(pid, peer_id, sender_owner.clone());
            frame.port_table.begin_transfer(pid);
        }
    }
    let auth_source_origin = frame
        .frame_tree
        .node(source_frame_id)
        .map_or_else(|| "null".to_owned(), |n| n.origin.clone());
    let target_key = frame.agent_pool.key_for_frame(target_frame_id).cloned();
    let child_origin = target_node.origin.clone();
    let child_opaque = target_node.opaque_origin;
    let child_url = target_node.url.clone();
    let (target_owner, forwarded) = if let Some(key) = target_key {
        deliver_post_message_to_child(
            frame,
            key,
            target_frame_id,
            source_frame_id,
            auth_source_origin,
            target_origin,
            payload,
            port_ids.clone(),
            port_peers,
            child_origin,
            child_opaque,
            child_url,
            limits,
            fetch_cache,
            storage_store,
            pending_fetch_meta,
            queue,
        )
    } else if frame.js_actor.is_some() {
        deliver_post_message_to_top(
            frame,
            target_frame_id,
            source_frame_id,
            auth_source_origin,
            target_origin,
            payload,
            port_ids.clone(),
            port_peers,
            limits,
            fetch_cache,
            local_storage,
            queue,
        )
    } else {
        return;
    };
    if !port_ids.is_empty() {
        complete_transferred_ports(
            frame,
            &port_ids,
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

#[allow(clippy::too_many_arguments)]
fn deliver_post_message_to_child(
    frame: &mut FrameState,
    key: super::agent_pool::AgentKey,
    target_frame_id: u64,
    source_frame_id: u64,
    auth_source_origin: String,
    target_origin: String,
    payload: SerializedValue,
    port_ids: Vec<u64>,
    port_peers: Vec<u64>,
    child_origin: String,
    child_opaque: bool,
    child_url: String,
    limits: JsLimits,
    fetch_cache: &Arc<FetchCacheMap>,
    storage_store: &mut HashMap<(String, String), HashMap<String, String>>,
    pending_fetch_meta: &mut PendingFetchMetaMap,
    queue: &mut Vec<CrossAgentMessage>,
) -> (PortOwner, HashSet<u64>) {
    let owner = PortOwner::ChildAgent(key.clone());
    let parent_tree = frame.frame_tree.clone();
    let child_limits = child_agent_limits(limits);
    let module_sources = Arc::clone(&frame.module_sources);
    let raf_mode = frame.js_raf_mode;
    let farbling_seed = frame.js_farbling_seed;
    let mut ls_snap = None;
    let forwarded = if let Some(agent) = frame.agent_pool.get_agent_mut(&key) {
        let primary_url = agent
            .docs
            .get(&agent.primary_frame_id)
            .map(|d| d.url.clone());
        let before_ls = agent.local_storage.clone();
        let turn_state = take_agent_turn_state(agent, &parent_tree);
        let (returned, outcome, err) = agent.actor.deliver_remote_message(
            turn_state,
            target_frame_id,
            source_frame_id,
            auth_source_origin,
            target_origin,
            payload,
            port_ids,
            port_peers,
            child_limits,
            primary_url.or(Some(child_url)),
            Arc::clone(fetch_cache),
            module_sources,
            raf_mode,
            farbling_seed,
        );
        restore_agent_turn_state(agent, returned);
        ls_snap = Some((before_ls, agent.local_storage.clone()));
        if let Some(error) = err {
            frame.last_script_error = Some(error.to_string());
        }
        let fwd = register_outbound_ports(
            &mut frame.port_table,
            &owner,
            &outcome.outbound_agent_messages,
        );
        record_child_outcome(frame, &child_origin, &outcome, pending_fetch_meta, queue);
        fwd
    } else {
        HashSet::new()
    };
    if let Some((before_ls, after_ls)) = ls_snap {
        sync_agent_local_storage(
            frame,
            &child_origin,
            child_opaque,
            &before_ls,
            &after_ls,
            storage_store,
        );
    }
    (owner, forwarded)
}

#[allow(clippy::too_many_arguments)]
fn deliver_post_message_to_top(
    frame: &mut FrameState,
    target_frame_id: u64,
    source_frame_id: u64,
    auth_source_origin: String,
    target_origin: String,
    payload: SerializedValue,
    port_ids: Vec<u64>,
    port_peers: Vec<u64>,
    limits: JsLimits,
    fetch_cache: &Arc<FetchCacheMap>,
    local_storage: &mut HashMap<String, String>,
    queue: &mut Vec<CrossAgentMessage>,
) -> (PortOwner, HashSet<u64>) {
    let owner = PortOwner::TopAgent;
    let url = frame.url.clone();
    let raf_mode = frame.js_raf_mode;
    let farbling_seed = frame.js_farbling_seed;
    let module_sources = Arc::clone(&frame.module_sources);
    let turn_state = take_turn_state(frame, local_storage);
    let forwarded = if let Some(actor) = frame.js_actor.as_mut() {
        let (returned, outcome, err) = actor.deliver_remote_message(
            turn_state,
            target_frame_id,
            source_frame_id,
            auth_source_origin,
            target_origin,
            payload,
            port_ids,
            port_peers,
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
        let fwd = register_outbound_ports(
            &mut frame.port_table,
            &owner,
            &outcome.outbound_agent_messages,
        );
        queue.extend(outcome.outbound_agent_messages.iter().cloned());
        fwd
    } else {
        restore_turn_state(frame, local_storage, turn_state);
        HashSet::new()
    };
    (owner, forwarded)
}
