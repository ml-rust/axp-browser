//! Cross-agent `MessagePort` transfer registration and delivery helpers.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use super::agent_pool::CrossAgentMessage;
use super::agent_routing::{
    child_agent_limits, record_child_outcome, restore_agent_turn_state, take_agent_turn_state,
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
        let ids = match msg {
            CrossAgentMessage::PostMessage { port_ids, .. } => port_ids.as_slice(),
            CrossAgentMessage::PortMessage {
                transferred_port_ids,
                ..
            } => transferred_port_ids.as_slice(),
            _ => continue,
        };
        for &pid in ids {
            if pid != 0 {
                port_table.ensure_registered(pid, sender_owner.clone());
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
    limits: JsLimits,
    fetch_cache: &Arc<FetchCacheMap>,
    local_storage: &mut HashMap<String, String>,
    pending_fetch_meta: &mut HashMap<
        u64,
        (crate::js::FetchCacheMode, Vec<(String, String)>, String),
    >,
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
    pending_fetch_meta: &mut HashMap<
        u64,
        (crate::js::FetchCacheMode, Vec<(String, String)>, String),
    >,
    queue: &mut Vec<CrossAgentMessage>,
) {
    for &pid in port_ids {
        if pid == 0 || forwarded_by_target.contains(&pid) {
            continue;
        }
        let queued = frame
            .port_table
            .complete_transfer(pid, target_owner.clone());
        for (q_payload, q_transferred) in queued {
            let nested_forwarded = deliver_port_message_to_owner(
                frame,
                target_owner,
                pid,
                q_payload,
                q_transferred.clone(),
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
