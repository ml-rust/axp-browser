//! Wire conversion and queueing helpers for cross-process OOPIF messages.

use axp_browser_ipc::WireCrossProcessMessage;

use super::agent_pool::CrossAgentMessage;
use super::frame_state::FrameState;

/// Convert a [`CrossAgentMessage`] targeting a remote frame into a [`WireCrossProcessMessage`].
pub(super) fn cross_agent_to_wire(msg: &CrossAgentMessage) -> WireCrossProcessMessage {
    match msg {
        CrossAgentMessage::PostMessage {
            target_frame_id,
            source_frame_id,
            source_origin,
            target_origin,
            payload,
            port_ids,
            port_peers,
            ..
        } => WireCrossProcessMessage::PostMessage {
            target_frame_id: *target_frame_id,
            source_frame_id: *source_frame_id,
            source_origin: source_origin.clone(),
            target_origin: target_origin.clone(),
            payload_json: payload.to_wire_json(),
            port_ids: port_ids.clone(),
            port_peers: port_peers.clone(),
        },
        CrossAgentMessage::PortMessage {
            port_id,
            peer_id,
            payload,
            transferred_port_ids,
            transferred_port_peers,
        } => WireCrossProcessMessage::PortMessage {
            port_id: *port_id,
            peer_id: *peer_id,
            payload_json: payload.to_wire_json(),
            transferred_port_ids: transferred_port_ids.clone(),
            transferred_port_peers: transferred_port_peers.clone(),
        },
        CrossAgentMessage::Navigate {
            target_frame_id,
            url,
            replace,
            source_frame_id,
            ..
        } => WireCrossProcessMessage::Navigate {
            target_frame_id: *target_frame_id,
            url: url.clone(),
            replace: *replace,
            source_frame_id: *source_frame_id,
        },
        CrossAgentMessage::Focus { target_frame_id } => WireCrossProcessMessage::Focus {
            target_frame_id: *target_frame_id,
        },
        CrossAgentMessage::Blur { target_frame_id } => WireCrossProcessMessage::Blur {
            target_frame_id: *target_frame_id,
        },
        CrossAgentMessage::Close { target_frame_id } => WireCrossProcessMessage::Close {
            target_frame_id: *target_frame_id,
        },
        CrossAgentMessage::FrameLoaded {
            parent_frame_id,
            child_frame_id,
            iframe_slot,
            ..
        } => WireCrossProcessMessage::FrameLoaded {
            parent_frame_id: *parent_frame_id,
            child_frame_id: *child_frame_id,
            iframe_slot: *iframe_slot,
        },
    }
}

/// Queue `msg` for host-routed delivery to another renderer process if its target is remote.
/// Returns `true` when queued (caller MUST NOT attempt local delivery).
pub(super) fn maybe_queue_remote_cross_agent_msg(
    frame: &mut FrameState,
    msg: &CrossAgentMessage,
) -> bool {
    let target_remote = match msg {
        CrossAgentMessage::PostMessage {
            target_frame_id, ..
        }
        | CrossAgentMessage::Navigate {
            target_frame_id, ..
        }
        | CrossAgentMessage::Focus { target_frame_id }
        | CrossAgentMessage::Blur { target_frame_id }
        | CrossAgentMessage::Close { target_frame_id } => {
            frame.frame_tree.is_remote_frame(*target_frame_id)
        }
        CrossAgentMessage::FrameLoaded {
            parent_frame_id, ..
        } => frame.frame_tree.is_remote_frame(*parent_frame_id),
        CrossAgentMessage::PortMessage {
            port_id, peer_id, ..
        } => {
            let resolved_peer = frame.port_table.peer_of(*port_id).unwrap_or(*peer_id);
            frame.port_table.owner_of(*port_id).is_none()
                && frame.port_table.owner_of(resolved_peer).is_none()
        }
    };
    if !target_remote {
        return false;
    }
    frame
        .pending_cross_process_messages
        .push(cross_agent_to_wire(msg));
    true
}
