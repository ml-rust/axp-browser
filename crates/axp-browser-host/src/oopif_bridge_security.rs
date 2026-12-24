//! Host-side security validation and per-process resource quotas for
//! cross-process OOPIF IPC messages routed by [`super::oopif_bridge::OopifProcessPoolBridge`].
//!
//! Every renderer process is treated as hostile: sender frame ownership, port
//! ownership, same-tab targeting, navigation/sandbox rules, host-only control
//! variants, and per-process resource limits are enforced before delivery.

use url::Url;

use axp_browser_ipc::WireCrossProcessMessage;

use crate::process_pool::ProcessSlotId;
use crate::socket_adapter::SocketPairAdapter;

use super::oopif_bridge::{BridgeState, QueuedPortMessage};

/// Maximum UTF-8 JSON payload size accepted on a single cross-process message (1 MiB).
pub const MAX_CROSS_PROCESS_PAYLOAD_BYTES: usize = 1024 * 1024;
/// Maximum number of queued cross-process messages retained per sending process.
pub const MAX_QUEUED_MESSAGES_PER_PROCESS: usize = 2_048;
/// Maximum number of live transferred or owned `MessagePort`s credited to one process.
pub const MAX_PORTS_PER_PROCESS: usize = 1_024;
/// Maximum number of `MessagePort`s transferred inside a single cross-process message.
pub const MAX_PORTS_PER_MESSAGE: usize = 64;

/// Host-recorded iframe sandbox navigation flags for a frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(super) struct FrameSandboxFlags {
    pub(super) sandboxed: bool,
    pub(super) allow_top_navigation: bool,
}

/// Resolve the authoritative [`ProcessSlotId`] hosting `frame_id`, if live.
pub(super) fn process_slot_for_frame(state: &BridgeState, frame_id: u64) -> Option<ProcessSlotId> {
    if let Some(binding) = state.bindings.get(&frame_id) {
        if binding.crashed {
            return None;
        }
        return Some(binding.slot_id);
    }
    if let Some(&slot_id) = state.parent_slots.get(&frame_id) {
        return Some(slot_id);
    }
    state.policy.frame_owner(frame_id)
}

/// Check that `sender_fid` is currently hosted in `sender_slot` and not crashed.
pub(super) fn verify_sender_frame_owner(
    state: &BridgeState,
    sender_slot: ProcessSlotId,
    sender_fid: u64,
) -> bool {
    process_slot_for_frame(state, sender_fid) == Some(sender_slot)
}

/// Resolve the owning tab ID for `frame_id` from the authoritative `FrameTree`.
pub(super) fn tab_id_for_frame(state: &BridgeState, frame_id: u64) -> Option<u64> {
    if let Some(entry) = state.frame_tree.get(frame_id) {
        return Some(entry.tab_id);
    }
    let binding = state.bindings.get(&frame_id)?;
    if binding.crashed {
        return None;
    }
    state
        .frame_tree
        .get(binding.top_frame_id)
        .map(|entry| entry.tab_id)
}

/// Enforce that both `sender_fid` and `target_frame_id` exist in the same tab/page.
pub(super) fn verify_same_tab(state: &BridgeState, sender_fid: u64, target_frame_id: u64) -> bool {
    let Some(sender_tab) = tab_id_for_frame(state, sender_fid) else {
        return false;
    };
    let Some(target_tab) = tab_id_for_frame(state, target_frame_id) else {
        return false;
    };
    sender_tab == target_tab
}

/// Resolve the host-authoritative origin for `frame_id`.
pub(super) fn origin_for_frame(state: &BridgeState, frame_id: u64) -> Option<String> {
    if let Some(binding) = state.bindings.get(&frame_id) {
        if binding.crashed {
            return None;
        }
        return Some(binding.origin.clone());
    }
    state.parent_origins.get(&frame_id).cloned()
}

/// Resolve the top-level frame ID for `frame_id`.
fn top_frame_for(state: &BridgeState, frame_id: u64) -> u64 {
    state
        .bindings
        .get(&frame_id)
        .map_or(frame_id, |b| b.top_frame_id)
}

/// Resolve the authoritative OS PID (or registered synthetic PID) for `sender_slot`.
fn pid_for_slot(state: &BridgeState, sender_slot: ProcessSlotId, sender_fid: u64) -> Option<u32> {
    if let Some(proc) = state.processes.get(&sender_slot) {
        return Some(proc.child.pid());
    }
    if let Some(binding) = state.bindings.get(&sender_fid)
        && binding.slot_id == sender_slot
        && binding.renderer_pid != 0
    {
        return Some(binding.renderer_pid);
    }
    if state.parent_slots.get(&sender_fid) == Some(&sender_slot)
        && let Some(&pid) = state.parent_pids.get(&sender_fid)
        && pid != 0
    {
        return Some(pid);
    }
    None
}

/// Return `true` when `port_id`'s upper 32 bits match the sending process's PID.
fn port_pid_matches(
    state: &BridgeState,
    sender_slot: ProcessSlotId,
    sender_fid: u64,
    port_id: u64,
) -> bool {
    let Some(expected_pid) = pid_for_slot(state, sender_slot, sender_fid) else {
        return false;
    };
    (port_id >> 32) == u64::from(expected_pid)
}

/// Count live ports in `state.port_owners` owned by any frame hosted in `slot_id`.
pub(super) fn count_ports_for_slot(state: &BridgeState, slot_id: ProcessSlotId) -> usize {
    state
        .port_owners
        .values()
        .filter(|&&owner_fid| process_slot_for_frame(state, owner_fid) == Some(slot_id))
        .count()
}

/// Validate that `sender_fid` (in `sender_slot`) may send on `port_id` with `peer_id`.
pub(super) fn validate_port_use(
    state: &BridgeState,
    sender_slot: ProcessSlotId,
    sender_fid: u64,
    port_id: u64,
    peer_id: u64,
) -> bool {
    if port_id == 0 || peer_id == port_id {
        return false;
    }
    if let Some(&owner) = state.port_owners.get(&port_id) {
        return owner == sender_fid;
    }
    if peer_id != 0
        && let Some(&peer_owner) = state.port_owners.get(&peer_id)
        && peer_owner != sender_fid
    {
        return false;
    }
    if !port_pid_matches(state, sender_slot, sender_fid, port_id) {
        return false;
    }
    if peer_id != 0
        && !state.port_owners.contains_key(&peer_id)
        && !port_pid_matches(state, sender_slot, sender_fid, peer_id)
    {
        return false;
    }
    let mut new_ports = 1usize;
    if peer_id != 0 && !state.port_owners.contains_key(&peer_id) {
        new_ports = new_ports.saturating_add(1);
    }
    count_ports_for_slot(state, sender_slot).saturating_add(new_ports) <= MAX_PORTS_PER_PROCESS
}

/// Validate that `sender_fid` (in `sender_slot`) may transfer all `(port_ids, port_peers)`.
pub(super) fn validate_port_transfers(
    state: &BridgeState,
    sender_slot: ProcessSlotId,
    sender_fid: u64,
    port_ids: &[u64],
    port_peers: &[u64],
    already_counted_new_ports: usize,
) -> bool {
    if port_ids.len() > MAX_PORTS_PER_MESSAGE || port_peers.len() > MAX_PORTS_PER_MESSAGE {
        return false;
    }
    let mut new_ports = Vec::new();
    for (idx, &pid) in port_ids.iter().enumerate() {
        let peer_id = port_peers.get(idx).copied().unwrap_or(0);
        if pid == 0 || peer_id == pid {
            return false;
        }
        if let Some(&owner) = state.port_owners.get(&pid) {
            if owner != sender_fid {
                return false;
            }
            if peer_id != 0
                && state
                    .port_peers
                    .get(&pid)
                    .is_some_and(|&known_peer| known_peer != peer_id)
            {
                return false;
            }
            continue;
        }
        if peer_id != 0
            && let Some(&peer_owner) = state.port_owners.get(&peer_id)
            && peer_owner != sender_fid
        {
            return false;
        }
        if !port_pid_matches(state, sender_slot, sender_fid, pid) {
            return false;
        }
        if !new_ports.contains(&pid) {
            new_ports.push(pid);
        }
        if peer_id != 0 && !state.port_owners.contains_key(&peer_id) {
            if !port_pid_matches(state, sender_slot, sender_fid, peer_id) {
                return false;
            }
            if !new_ports.contains(&peer_id) {
                new_ports.push(peer_id);
            }
        }
    }
    count_ports_for_slot(state, sender_slot)
        .saturating_add(already_counted_new_ports)
        .saturating_add(new_ports.len())
        <= MAX_PORTS_PER_PROCESS
}

/// Check whether `url` is a `javascript:` URL ignoring leading whitespace and ASCII case.
fn is_javascript_url(url: &str) -> bool {
    url.trim_start()
        .get(..11)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case("javascript:"))
}

/// Validate a renderer-originated `Navigate` message against HTML navigation and sandbox rules.
pub(super) fn validate_navigate(
    state: &BridgeState,
    sender_fid: u64,
    target_frame_id: u64,
    raw_url: &str,
) -> bool {
    let trimmed = raw_url.trim();
    if trimmed.is_empty() {
        return false;
    }
    let sender_origin = origin_for_frame(state, sender_fid).unwrap_or_else(|| "null".to_owned());
    let target_origin =
        origin_for_frame(state, target_frame_id).unwrap_or_else(|| "null".to_owned());
    let top_fid = top_frame_for(state, sender_fid);
    if target_frame_id == top_fid && sender_fid != top_fid {
        let sandbox = state
            .frame_sandbox_flags
            .get(&sender_fid)
            .copied()
            .unwrap_or_default();
        if sandbox.sandboxed && !sandbox.allow_top_navigation {
            return false;
        }
    }
    if is_javascript_url(trimmed) {
        return sender_origin != "null"
            && target_origin != "null"
            && sender_origin == target_origin;
    }
    let Ok(parsed) = Url::parse(trimmed) else {
        return false;
    };
    match parsed.scheme() {
        "http" | "https" => true,
        "about" => trimmed.eq_ignore_ascii_case("about:blank"),
        "javascript" => {
            sender_origin != "null" && target_origin != "null" && sender_origin == target_origin
        }
        _ => false,
    }
}

/// Reject host-only control messages when `is_host_synthesized` is `false`.
pub(super) fn is_host_only_control_message(msg: &WireCrossProcessMessage) -> bool {
    matches!(
        msg,
        WireCrossProcessMessage::FrameLoaded { .. }
            | WireCrossProcessMessage::TreeChanged { .. }
            | WireCrossProcessMessage::Resize { .. }
    )
}

/// Check payload byte limit for messages carrying JSON payloads.
pub(super) fn payload_within_limit(payload_json: &str) -> bool {
    payload_json.len() <= MAX_CROSS_PROCESS_PAYLOAD_BYTES
}

/// Return `true` if `sender_slot` can enqueue one more message without exceeding
/// [`MAX_QUEUED_MESSAGES_PER_PROCESS`].
pub(super) fn can_enqueue_for_slot(state: &BridgeState, sender_slot: ProcessSlotId) -> bool {
    state
        .process_queued_counts
        .get(&sender_slot)
        .copied()
        .unwrap_or(0)
        < MAX_QUEUED_MESSAGES_PER_PROCESS
}

/// Increment the queued-message counter for `sender_slot`.
pub(super) fn record_queued_for_slot(state: &mut BridgeState, sender_slot: ProcessSlotId) {
    let count = state.process_queued_counts.entry(sender_slot).or_insert(0);
    *count = count.saturating_add(1);
}

/// Decrement the queued-message counter for `sender_slot`.
pub(super) fn release_queued_for_slot(state: &mut BridgeState, sender_slot: ProcessSlotId) {
    if let Some(count) = state.process_queued_counts.get_mut(&sender_slot) {
        *count = count.saturating_sub(1);
        if *count == 0 {
            state.process_queued_counts.remove(&sender_slot);
        }
    }
}

pub(super) type PreparedDelivery = (SocketPairAdapter, u64, WireCrossProcessMessage, Vec<u64>);

/// Validate and prepare a cross-process message for delivery.
pub(super) fn validate_and_prepare_delivery(
    state: &mut BridgeState,
    sender_slot: ProcessSlotId,
    sender_fid: u64,
    msg: WireCrossProcessMessage,
    is_host_synthesized: bool,
) -> Option<PreparedDelivery> {
    if is_host_synthesized {
        return prepare_host_synthesized_delivery(state, msg);
    }
    if is_host_only_control_message(&msg)
        || !verify_sender_frame_owner(state, sender_slot, sender_fid)
    {
        return None;
    }
    let auth_origin = origin_for_frame(state, sender_fid).unwrap_or_else(|| "null".to_owned());
    match msg {
        WireCrossProcessMessage::PostMessage {
            target_frame_id,
            source_frame_id: _,
            target_origin,
            payload_json,
            port_ids,
            port_peers,
            ..
        } => prepare_post_message(
            state,
            sender_slot,
            sender_fid,
            target_frame_id,
            auth_origin,
            target_origin,
            payload_json,
            port_ids,
            port_peers,
        ),
        WireCrossProcessMessage::PortMessage {
            port_id,
            peer_id,
            payload_json,
            transferred_port_ids,
            transferred_port_peers,
        } => prepare_port_message(
            state,
            sender_slot,
            sender_fid,
            port_id,
            peer_id,
            payload_json,
            transferred_port_ids,
            transferred_port_peers,
        ),
        WireCrossProcessMessage::Navigate {
            target_frame_id,
            url,
            replace,
            source_frame_id: _,
        } => {
            if !verify_same_tab(state, sender_fid, target_frame_id)
                || !validate_navigate(state, sender_fid, target_frame_id, &url)
            {
                return None;
            }
            let (adapter, remote_fid) = state.adapter_for_frame(target_frame_id)?;
            Some((
                adapter,
                remote_fid,
                WireCrossProcessMessage::Navigate {
                    target_frame_id,
                    url,
                    replace,
                    source_frame_id: sender_fid,
                },
                Vec::new(),
            ))
        }
        WireCrossProcessMessage::Focus { target_frame_id }
        | WireCrossProcessMessage::Blur { target_frame_id }
        | WireCrossProcessMessage::Close { target_frame_id } => {
            if !verify_same_tab(state, sender_fid, target_frame_id) {
                return None;
            }
            let (adapter, remote_fid) = state.adapter_for_frame(target_frame_id)?;
            Some((adapter, remote_fid, msg, Vec::new()))
        }
        WireCrossProcessMessage::FrameLoaded { .. }
        | WireCrossProcessMessage::TreeChanged { .. }
        | WireCrossProcessMessage::Resize { .. } => None,
    }
}

#[allow(clippy::too_many_arguments)]
fn prepare_post_message(
    state: &mut BridgeState,
    sender_slot: ProcessSlotId,
    sender_fid: u64,
    target_frame_id: u64,
    auth_origin: String,
    target_origin: String,
    payload_json: String,
    port_ids: Vec<u64>,
    port_peers: Vec<u64>,
) -> Option<PreparedDelivery> {
    if !verify_same_tab(state, sender_fid, target_frame_id)
        || !payload_within_limit(&payload_json)
        || !validate_port_transfers(state, sender_slot, sender_fid, &port_ids, &port_peers, 0)
    {
        return None;
    }
    for (idx, &pid) in port_ids.iter().enumerate() {
        let peer_id = port_peers.get(idx).copied().unwrap_or(0);
        mark_port_in_transit(state, pid, peer_id, sender_fid);
    }
    let (adapter, remote_fid) = state.adapter_for_frame(target_frame_id)?;
    Some((
        adapter,
        remote_fid,
        WireCrossProcessMessage::PostMessage {
            target_frame_id,
            source_frame_id: sender_fid,
            source_origin: auth_origin,
            target_origin,
            payload_json,
            port_ids: port_ids.clone(),
            port_peers,
        },
        port_ids,
    ))
}

#[allow(clippy::too_many_arguments)]
fn prepare_port_message(
    state: &mut BridgeState,
    sender_slot: ProcessSlotId,
    sender_fid: u64,
    port_id: u64,
    peer_id: u64,
    payload_json: String,
    transferred_port_ids: Vec<u64>,
    transferred_port_peers: Vec<u64>,
) -> Option<PreparedDelivery> {
    if !payload_within_limit(&payload_json)
        || !validate_port_use(state, sender_slot, sender_fid, port_id, peer_id)
    {
        return None;
    }
    let mut extra_ports = usize::from(!state.port_owners.contains_key(&port_id));
    if peer_id != 0 && !state.port_owners.contains_key(&peer_id) {
        extra_ports = extra_ports.saturating_add(1);
    }
    if !validate_port_transfers(
        state,
        sender_slot,
        sender_fid,
        &transferred_port_ids,
        &transferred_port_peers,
        extra_ports,
    ) {
        return None;
    }
    register_port_pair(state, port_id, peer_id);
    state.port_owners.entry(port_id).or_insert(sender_fid);
    let resolved_peer = state
        .port_peers
        .get(&port_id)
        .copied()
        .filter(|&p| p != 0)
        .unwrap_or(peer_id);
    if resolved_peer == 0 {
        return None;
    }
    state.port_owners.entry(resolved_peer).or_insert(sender_fid);
    for (idx, &pid) in transferred_port_ids.iter().enumerate() {
        let t_peer = transferred_port_peers.get(idx).copied().unwrap_or(0);
        mark_port_in_transit(state, pid, t_peer, sender_fid);
    }
    if state.port_in_transit.contains(&resolved_peer) {
        if !can_enqueue_for_slot(state, sender_slot) {
            return None;
        }
        record_queued_for_slot(state, sender_slot);
        state
            .port_queues
            .entry(resolved_peer)
            .or_default()
            .push_back(QueuedPortMessage {
                sender_slot,
                sender_fid,
                sender_port_id: port_id,
                payload_json,
                transferred_port_ids,
                transferred_port_peers,
            });
        return None;
    }
    let owner_fid = state.port_owners.get(&resolved_peer).copied()?;
    if !verify_same_tab(state, sender_fid, owner_fid) {
        return None;
    }
    let (adapter, remote_fid) = state.adapter_for_frame(owner_fid)?;
    Some((
        adapter,
        remote_fid,
        WireCrossProcessMessage::PortMessage {
            port_id: resolved_peer,
            peer_id: port_id,
            payload_json,
            transferred_port_ids: transferred_port_ids.clone(),
            transferred_port_peers,
        },
        transferred_port_ids,
    ))
}

fn prepare_host_synthesized_delivery(
    state: &BridgeState,
    msg: WireCrossProcessMessage,
) -> Option<PreparedDelivery> {
    match msg {
        WireCrossProcessMessage::FrameLoaded {
            parent_frame_id, ..
        } => {
            let (adapter, remote_fid) = state.adapter_for_frame(parent_frame_id)?;
            Some((adapter, remote_fid, msg, Vec::new()))
        }
        WireCrossProcessMessage::TreeChanged {
            target_frame_id, ..
        }
        | WireCrossProcessMessage::Resize {
            target_frame_id, ..
        } => {
            let (adapter, remote_fid) = state.adapter_for_frame(target_frame_id)?;
            Some((adapter, remote_fid, msg, Vec::new()))
        }
        _ => None,
    }
}

fn register_port_pair(state: &mut BridgeState, pid: u64, peer_id: u64) {
    if pid != 0 && peer_id != 0 {
        state.port_peers.entry(pid).or_insert(peer_id);
        state.port_peers.entry(peer_id).or_insert(pid);
    }
}

fn mark_port_in_transit(state: &mut BridgeState, pid: u64, peer_id: u64, sender_fid: u64) {
    if pid != 0 {
        register_port_pair(state, pid, peer_id);
        state.port_owners.entry(pid).or_insert(sender_fid);
        let resolved_peer = state.port_peers.get(&pid).copied().unwrap_or(peer_id);
        if resolved_peer != 0 {
            state.port_owners.entry(resolved_peer).or_insert(sender_fid);
        }
        state.port_in_transit.insert(pid);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::oopif_bridge::OopifProcessPoolBridge;
    use crate::socket_adapter::SocketPairAdapter;
    use axp_browser_ipc::FramedTransport;

    fn dummy_adapter() -> SocketPairAdapter {
        let (host_tx, _child_tx) = FramedTransport::pair().expect("transport pair");
        SocketPairAdapter::new(host_tx)
    }

    async fn setup_two_tab_bridge() -> (
        OopifProcessPoolBridge,
        ProcessSlotId,
        ProcessSlotId,
        ProcessSlotId,
        u64,
    ) {
        let bridge = OopifProcessPoolBridge::in_memory("p1");
        let parent1_slot = bridge
            .register_parent_frame(1, 10, "https://app.example.com/top", 1001)
            .await
            .expect("register tab1 parent");
        bridge.register_parent_adapter(10, dummy_adapter()).await;

        let child1 = bridge
            .route_and_commit_child(
                1,
                10,
                1,
                Some((300, 150)),
                "https://app.example.com/top",
                "https://other.test/child",
                "https://other.test/child",
                "<!doctype html><body>child</body>",
            )
            .await
            .expect("route child")
            .expect("cross-site binding");
        bridge
            .register_parent_adapter(child1.child_frame_id, dummy_adapter())
            .await;

        let parent2_slot = bridge
            .register_parent_frame(2, 20, "https://tab2.invalid/top", 2002)
            .await
            .expect("register tab2 parent");
        assert_ne!(
            parent2_slot, parent1_slot,
            "tab 2 must occupy a distinct process slot"
        );
        bridge.register_parent_adapter(20, dummy_adapter()).await;

        (
            bridge,
            parent1_slot,
            child1.slot_id,
            parent2_slot,
            child1.child_frame_id,
        )
    }

    #[tokio::test]
    async fn forged_sender_frame_not_hosted_in_sending_process_rejected() {
        let (bridge, parent1_slot, child1_slot, parent2_slot, child1_fid) =
            setup_two_tab_bridge().await;

        // Child slot claims to send on behalf of parent frame 10.
        let forged_from_child = bridge
            .prepare_cross_process_delivery(
                child1_slot,
                10,
                WireCrossProcessMessage::PostMessage {
                    target_frame_id: 10,
                    source_frame_id: 10,
                    source_origin: "https://app.example.com".to_owned(),
                    target_origin: "*".to_owned(),
                    payload_json: "\"spoof\"".to_owned(),
                    port_ids: Vec::new(),
                    port_peers: Vec::new(),
                },
                false,
            )
            .await;
        assert!(forged_from_child.is_none());

        // Parent slot claims to send on behalf of child frame in another slot.
        let forged_from_parent = bridge
            .prepare_cross_process_delivery(
                parent1_slot,
                child1_fid,
                WireCrossProcessMessage::PostMessage {
                    target_frame_id: 10,
                    source_frame_id: child1_fid,
                    source_origin: "https://other.test".to_owned(),
                    target_origin: "*".to_owned(),
                    payload_json: "\"spoof\"".to_owned(),
                    port_ids: Vec::new(),
                    port_peers: Vec::new(),
                },
                false,
            )
            .await;
        assert!(forged_from_parent.is_none());

        // Tab 2 slot claims to send on behalf of Tab 1 frame.
        let forged_cross_tab_sender = bridge
            .prepare_cross_process_delivery(
                parent2_slot,
                10,
                WireCrossProcessMessage::Focus {
                    target_frame_id: 10,
                },
                false,
            )
            .await;
        assert!(forged_cross_tab_sender.is_none());

        // Valid sender succeeds and host overwrites spoofed source_frame_id and source_origin.
        let valid = bridge
            .prepare_cross_process_delivery(
                parent1_slot,
                10,
                WireCrossProcessMessage::PostMessage {
                    target_frame_id: 10,
                    source_frame_id: 9999,
                    source_origin: "https://evil.example".to_owned(),
                    target_origin: "*".to_owned(),
                    payload_json: "\"ok\"".to_owned(),
                    port_ids: Vec::new(),
                    port_peers: Vec::new(),
                },
                false,
            )
            .await
            .expect("valid sender must pass");
        match valid.2 {
            WireCrossProcessMessage::PostMessage {
                source_frame_id,
                source_origin,
                ..
            } => {
                assert_eq!(source_frame_id, 10);
                assert_eq!(source_origin, "https://app.example.com");
            }
            other => panic!("unexpected message variant: {other:?}"),
        }
    }

    #[tokio::test]
    async fn forged_port_message_and_transfer_owned_by_other_frame_rejected() {
        let (bridge, parent1_slot, child1_slot, _parent2_slot, child1_fid) =
            setup_two_tab_bridge().await;

        let parent_port = (1001_u64 << 32) | 1;
        let parent_peer = (1001_u64 << 32) | 2;
        let child_pid = {
            let state = bridge.state.lock().await;
            state.bindings[&child1_fid].renderer_pid
        };
        let forged_child_port = (u64::from(child_pid) << 32) | 99;

        // Parent registers and owns parent_port / parent_peer.
        let ok = bridge
            .prepare_cross_process_delivery(
                parent1_slot,
                10,
                WireCrossProcessMessage::PortMessage {
                    port_id: parent_port,
                    peer_id: parent_peer,
                    payload_json: "\"init\"".to_owned(),
                    transferred_port_ids: Vec::new(),
                    transferred_port_peers: Vec::new(),
                },
                false,
            )
            .await;
        assert!(ok.is_some());

        // Hostile child tries to send a PortMessage on parent's port.
        let forged_use = bridge
            .prepare_cross_process_delivery(
                child1_slot,
                child1_fid,
                WireCrossProcessMessage::PortMessage {
                    port_id: parent_port,
                    peer_id: parent_peer,
                    payload_json: "\"hijack\"".to_owned(),
                    transferred_port_ids: Vec::new(),
                    transferred_port_peers: Vec::new(),
                },
                false,
            )
            .await;
        assert!(forged_use.is_none());

        // Hostile child tries to transfer parent's port inside PostMessage.
        let forged_transfer = bridge
            .prepare_cross_process_delivery(
                child1_slot,
                child1_fid,
                WireCrossProcessMessage::PostMessage {
                    target_frame_id: 10,
                    source_frame_id: child1_fid,
                    source_origin: "https://other.test".to_owned(),
                    target_origin: "*".to_owned(),
                    payload_json: "\"steal\"".to_owned(),
                    port_ids: vec![parent_port],
                    port_peers: vec![parent_peer],
                },
                false,
            )
            .await;
        assert!(forged_transfer.is_none());

        // Hostile child tries to register a brand-new port claiming parent's PID prefix.
        let forged_pid_prefix = bridge
            .prepare_cross_process_delivery(
                child1_slot,
                child1_fid,
                WireCrossProcessMessage::PortMessage {
                    port_id: (1001_u64 << 32) | 77,
                    peer_id: (1001_u64 << 32) | 78,
                    payload_json: "\"fake-pid\"".to_owned(),
                    transferred_port_ids: Vec::new(),
                    transferred_port_peers: Vec::new(),
                },
                false,
            )
            .await;
        assert!(forged_pid_prefix.is_none());

        // Hostile child tries to mint its own port paired with parent's already-owned peer.
        let forged_peer_hijack = bridge
            .prepare_cross_process_delivery(
                child1_slot,
                child1_fid,
                WireCrossProcessMessage::PortMessage {
                    port_id: forged_child_port,
                    peer_id: parent_port,
                    payload_json: "\"hijack-peer\"".to_owned(),
                    transferred_port_ids: Vec::new(),
                    transferred_port_peers: Vec::new(),
                },
                false,
            )
            .await;
        assert!(forged_peer_hijack.is_none());
    }

    #[tokio::test]
    async fn forged_post_message_targeting_other_tab_rejected() {
        let (bridge, parent1_slot, child1_slot, _parent2_slot, child1_fid) =
            setup_two_tab_bridge().await;

        let cross_tab_post = bridge
            .prepare_cross_process_delivery(
                parent1_slot,
                10,
                WireCrossProcessMessage::PostMessage {
                    target_frame_id: 20,
                    source_frame_id: 10,
                    source_origin: "https://app.example.com".to_owned(),
                    target_origin: "*".to_owned(),
                    payload_json: "\"escape\"".to_owned(),
                    port_ids: Vec::new(),
                    port_peers: Vec::new(),
                },
                false,
            )
            .await;
        assert!(cross_tab_post.is_none());

        let cross_tab_nav = bridge
            .prepare_cross_process_delivery(
                child1_slot,
                child1_fid,
                WireCrossProcessMessage::Navigate {
                    target_frame_id: 20,
                    url: "https://evil.example/pwn".to_owned(),
                    replace: false,
                    source_frame_id: child1_fid,
                },
                false,
            )
            .await;
        assert!(cross_tab_nav.is_none());

        let cross_tab_close = bridge
            .prepare_cross_process_delivery(
                parent1_slot,
                10,
                WireCrossProcessMessage::Close {
                    target_frame_id: 20,
                },
                false,
            )
            .await;
        assert!(cross_tab_close.is_none());
    }

    #[tokio::test]
    async fn forged_navigate_js_file_sandbox_and_spoofed_source() {
        let (bridge, parent1_slot, child1_slot, _parent2_slot, child1_fid) =
            setup_two_tab_bridge().await;

        // Cross-origin javascript: URL refused.
        let cross_origin_js = bridge
            .prepare_cross_process_delivery(
                child1_slot,
                child1_fid,
                WireCrossProcessMessage::Navigate {
                    target_frame_id: 10,
                    url: "  JaVaScRiPt:alert(1)".to_owned(),
                    replace: false,
                    source_frame_id: 10,
                },
                false,
            )
            .await;
        assert!(cross_origin_js.is_none());

        // Non-HTTP(S)/about:blank scheme (file:) refused.
        let file_nav = bridge
            .prepare_cross_process_delivery(
                child1_slot,
                child1_fid,
                WireCrossProcessMessage::Navigate {
                    target_frame_id: 10,
                    url: "file:///etc/passwd".to_owned(),
                    replace: false,
                    source_frame_id: 10,
                },
                false,
            )
            .await;
        assert!(file_nav.is_none());

        // Sandboxed child without allow-top-navigation cannot navigate top frame.
        bridge.set_frame_sandbox(child1_fid, true, false).await;
        let sandboxed_top_nav = bridge
            .prepare_cross_process_delivery(
                child1_slot,
                child1_fid,
                WireCrossProcessMessage::Navigate {
                    target_frame_id: 10,
                    url: "https://example.org/escaped".to_owned(),
                    replace: false,
                    source_frame_id: 10,
                },
                false,
            )
            .await;
        assert!(sandboxed_top_nav.is_none());

        // With allow-top-navigation enabled, host permits HTTPS and overwrites source_frame_id.
        bridge.set_frame_sandbox(child1_fid, true, true).await;
        let allowed_top_nav = bridge
            .prepare_cross_process_delivery(
                child1_slot,
                child1_fid,
                WireCrossProcessMessage::Navigate {
                    target_frame_id: 10,
                    url: "https://example.org/ok".to_owned(),
                    replace: false,
                    source_frame_id: 999_999,
                },
                false,
            )
            .await
            .expect("allowed top navigation must pass");
        match allowed_top_nav.2 {
            WireCrossProcessMessage::Navigate {
                source_frame_id, ..
            } => assert_eq!(source_frame_id, child1_fid),
            other => panic!("unexpected message variant: {other:?}"),
        }

        // Same-origin javascript: URL is allowed and host still sets source_frame_id.
        let same_origin_js = bridge
            .prepare_cross_process_delivery(
                parent1_slot,
                10,
                WireCrossProcessMessage::Navigate {
                    target_frame_id: 10,
                    url: "javascript:void(0)".to_owned(),
                    replace: false,
                    source_frame_id: 777,
                },
                false,
            )
            .await
            .expect("same-origin javascript: must pass");
        match same_origin_js.2 {
            WireCrossProcessMessage::Navigate {
                source_frame_id, ..
            } => assert_eq!(source_frame_id, 10),
            other => panic!("unexpected message variant: {other:?}"),
        }
    }

    #[tokio::test]
    async fn forged_host_only_control_messages_rejected_from_renderer() {
        let (bridge, parent1_slot, child1_slot, _parent2_slot, child1_fid) =
            setup_two_tab_bridge().await;

        let forged_loaded = bridge
            .prepare_cross_process_delivery(
                child1_slot,
                child1_fid,
                WireCrossProcessMessage::FrameLoaded {
                    parent_frame_id: 10,
                    child_frame_id: child1_fid,
                    iframe_slot: 1,
                },
                false,
            )
            .await;
        assert!(forged_loaded.is_none());

        let forged_tree = bridge
            .prepare_cross_process_delivery(
                parent1_slot,
                10,
                WireCrossProcessMessage::TreeChanged {
                    target_frame_id: 10,
                    parent_length: 999,
                },
                false,
            )
            .await;
        assert!(forged_tree.is_none());

        let forged_resize = bridge
            .prepare_cross_process_delivery(
                parent1_slot,
                10,
                WireCrossProcessMessage::Resize {
                    target_frame_id: 10,
                    width: 4096,
                    height: 4096,
                },
                false,
            )
            .await;
        assert!(forged_resize.is_none());

        // Host-synthesized delivery succeeds for FrameLoaded.
        let host_loaded = bridge
            .prepare_cross_process_delivery(
                child1_slot,
                child1_fid,
                WireCrossProcessMessage::FrameLoaded {
                    parent_frame_id: 10,
                    child_frame_id: child1_fid,
                    iframe_slot: 1,
                },
                true,
            )
            .await;
        assert!(host_loaded.is_some());
    }

    #[tokio::test]
    async fn forged_quotas_payload_queue_and_port_count_bounded() {
        let (bridge, parent1_slot, _child1_slot, _parent2_slot, _child1_fid) =
            setup_two_tab_bridge().await;

        // Oversized payload rejected.
        let huge = format!("\"{}\"", "a".repeat(MAX_CROSS_PROCESS_PAYLOAD_BYTES));
        let oversized = bridge
            .prepare_cross_process_delivery(
                parent1_slot,
                10,
                WireCrossProcessMessage::PostMessage {
                    target_frame_id: 10,
                    source_frame_id: 10,
                    source_origin: "https://app.example.com".to_owned(),
                    target_origin: "*".to_owned(),
                    payload_json: huge,
                    port_ids: Vec::new(),
                    port_peers: Vec::new(),
                },
                false,
            )
            .await;
        assert!(oversized.is_none());

        // Per-message port transfer cap enforced.
        let too_many_ports: Vec<u64> = (1..=(MAX_PORTS_PER_MESSAGE as u64 + 1))
            .map(|i| (1001_u64 << 32) | i)
            .collect();
        let over_msg_ports = bridge
            .prepare_cross_process_delivery(
                parent1_slot,
                10,
                WireCrossProcessMessage::PostMessage {
                    target_frame_id: 10,
                    source_frame_id: 10,
                    source_origin: "https://app.example.com".to_owned(),
                    target_origin: "*".to_owned(),
                    payload_json: "\"ports\"".to_owned(),
                    port_ids: too_many_ports,
                    port_peers: Vec::new(),
                },
                false,
            )
            .await;
        assert!(over_msg_ports.is_none());

        // Per-process port count cap enforced.
        {
            let mut state = bridge.state.lock().await;
            for i in 1..=(MAX_PORTS_PER_PROCESS as u64) {
                state.port_owners.insert((1001_u64 << 32) | i, 10);
            }
        }
        let over_proc_ports = bridge
            .prepare_cross_process_delivery(
                parent1_slot,
                10,
                WireCrossProcessMessage::PortMessage {
                    port_id: (1001_u64 << 32) | 50_000,
                    peer_id: (1001_u64 << 32) | 50_001,
                    payload_json: "\"overflow\"".to_owned(),
                    transferred_port_ids: Vec::new(),
                    transferred_port_peers: Vec::new(),
                },
                false,
            )
            .await;
        assert!(over_proc_ports.is_none());

        // Per-process queued message cap enforced when port is in transit.
        let p1 = (1001_u64 << 32) | 1;
        let p2 = (1001_u64 << 32) | 2;
        {
            let mut state = bridge.state.lock().await;
            state.port_peers.insert(p1, p2);
            state.port_peers.insert(p2, p1);
            state.port_in_transit.insert(p2);
            state
                .process_queued_counts
                .insert(parent1_slot, MAX_QUEUED_MESSAGES_PER_PROCESS);
        }
        let over_queue = bridge
            .prepare_cross_process_delivery(
                parent1_slot,
                10,
                WireCrossProcessMessage::PortMessage {
                    port_id: p1,
                    peer_id: p2,
                    payload_json: "\"overflow-q\"".to_owned(),
                    transferred_port_ids: Vec::new(),
                    transferred_port_peers: Vec::new(),
                },
                false,
            )
            .await;
        assert!(over_queue.is_none());
        let state = bridge.state.lock().await;
        assert_eq!(
            state.process_queued_counts.get(&parent1_slot).copied(),
            Some(MAX_QUEUED_MESSAGES_PER_PROCESS)
        );
        assert!(!state.port_queues.contains_key(&p2));
    }
}
