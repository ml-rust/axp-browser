//! Cross-process OOPIF message, port, subresource, capture, and input routing
//! for [`OopifProcessPoolBridge`].

use std::collections::VecDeque;

use axp_browser_ipc::{WireCrossProcessMessage, WireInputEvent};

use crate::adapter::{CaptureResult, InputResult};
use crate::error::HostError;
use crate::socket_adapter::SocketPairAdapter;

use super::oopif_bridge::{BridgeState, OopifProcessPoolBridge};

impl BridgeState {
    pub(super) fn adapter_for_frame(&self, frame_id: u64) -> Option<(SocketPairAdapter, u64)> {
        if let Some(binding) = self.bindings.get(&frame_id).filter(|b| !b.crashed) {
            let proc = self.processes.get(&binding.slot_id)?;
            let remote_fid = if binding.remote_frame_id != 0 {
                binding.remote_frame_id
            } else {
                binding.child_frame_id
            };
            return Some((proc.adapter.clone(), remote_fid));
        }
        let adapter = self.parent_adapters.get(&frame_id)?.clone();
        Some((adapter, frame_id))
    }
}

fn entangled_peer(port_id: u64) -> u64 {
    if port_id == 0 {
        0
    } else if port_id % 2 == 1 {
        port_id.saturating_add(1)
    } else {
        port_id.saturating_sub(1)
    }
}

impl OopifProcessPoolBridge {
    /// Register the parent renderer adapter for cross-process message delivery.
    pub async fn register_parent_adapter(&self, parent_frame_id: u64, adapter: SocketPairAdapter) {
        self.state
            .lock()
            .await
            .parent_adapters
            .insert(parent_frame_id, adapter);
    }

    /// Route outbound [`WireCrossProcessMessage`]s emitted by `source_frame_id`,
    /// stamping `source_origin` authoritatively from the host's frame/binding tables.
    pub async fn route_cross_process_messages(
        &self,
        source_frame_id: u64,
        messages: Vec<WireCrossProcessMessage>,
    ) {
        if messages.is_empty() {
            return;
        }
        let mut queue: VecDeque<(u64, WireCrossProcessMessage)> =
            messages.into_iter().map(|m| (source_frame_id, m)).collect();
        let mut hops = 0usize;
        while let Some((sender_fid, msg)) = queue.pop_front() {
            if hops >= 1024 {
                break;
            }
            hops = hops.saturating_add(1);
            let delivery = self.prepare_cross_process_delivery(sender_fid, msg).await;
            let Some((adapter, target_fid, stamped, follow_up_ports)) = delivery else {
                continue;
            };
            let _ = adapter
                .deliver_cross_process_message(target_fid, stamped)
                .await;
            if !follow_up_ports.is_empty() {
                let drained = self
                    .complete_transferred_ports(target_fid, &follow_up_ports)
                    .await;
                for (q_fid, q_msg) in drained {
                    queue.push_back((q_fid, q_msg));
                }
            }
        }
    }

    async fn prepare_cross_process_delivery(
        &self,
        sender_fid: u64,
        msg: WireCrossProcessMessage,
    ) -> Option<(SocketPairAdapter, u64, WireCrossProcessMessage, Vec<u64>)> {
        let mut state = self.state.lock().await;
        let auth_origin = state
            .bindings
            .get(&sender_fid)
            .map(|b| b.origin.clone())
            .or_else(|| state.parent_origins.get(&sender_fid).cloned())
            .unwrap_or_else(|| "null".to_owned());
        match msg {
            WireCrossProcessMessage::PostMessage {
                target_frame_id,
                source_frame_id: _,
                target_origin,
                payload_json,
                port_ids,
                ..
            } => {
                for &pid in &port_ids {
                    if pid != 0 {
                        state.port_owners.entry(pid).or_insert(sender_fid);
                        state
                            .port_owners
                            .entry(entangled_peer(pid))
                            .or_insert(sender_fid);
                        state.port_in_transit.insert(pid);
                    }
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
                    },
                    port_ids,
                ))
            }
            WireCrossProcessMessage::PortMessage {
                port_id,
                payload_json,
                transferred_port_ids,
            } => {
                let peer_id = entangled_peer(port_id);
                for &pid in &transferred_port_ids {
                    if pid != 0 {
                        state.port_owners.entry(pid).or_insert(sender_fid);
                        state
                            .port_owners
                            .entry(entangled_peer(pid))
                            .or_insert(sender_fid);
                        state.port_in_transit.insert(pid);
                    }
                }
                if state.port_in_transit.contains(&peer_id) {
                    state
                        .port_queues
                        .entry(peer_id)
                        .or_default()
                        .push_back((payload_json, transferred_port_ids));
                    return None;
                }
                let owner_fid = state.port_owners.get(&peer_id).copied()?;
                let (adapter, remote_fid) = state.adapter_for_frame(owner_fid)?;
                Some((
                    adapter,
                    remote_fid,
                    WireCrossProcessMessage::PortMessage {
                        port_id: peer_id,
                        payload_json,
                        transferred_port_ids: transferred_port_ids.clone(),
                    },
                    transferred_port_ids,
                ))
            }
            WireCrossProcessMessage::FrameLoaded {
                parent_frame_id,
                child_frame_id,
                iframe_slot,
            } => {
                let (adapter, remote_fid) = state.adapter_for_frame(parent_frame_id)?;
                Some((
                    adapter,
                    remote_fid,
                    WireCrossProcessMessage::FrameLoaded {
                        parent_frame_id,
                        child_frame_id,
                        iframe_slot,
                    },
                    Vec::new(),
                ))
            }
            WireCrossProcessMessage::Navigate {
                target_frame_id,
                url,
                replace,
                source_frame_id,
            } => {
                let (adapter, remote_fid) = state.adapter_for_frame(target_frame_id)?;
                Some((
                    adapter,
                    remote_fid,
                    WireCrossProcessMessage::Navigate {
                        target_frame_id,
                        url,
                        replace,
                        source_frame_id,
                    },
                    Vec::new(),
                ))
            }
            WireCrossProcessMessage::Focus { target_frame_id }
            | WireCrossProcessMessage::Blur { target_frame_id }
            | WireCrossProcessMessage::Close { target_frame_id }
            | WireCrossProcessMessage::TreeChanged {
                target_frame_id, ..
            }
            | WireCrossProcessMessage::Resize {
                target_frame_id, ..
            } => {
                let (adapter, remote_fid) = state.adapter_for_frame(target_frame_id)?;
                Some((adapter, remote_fid, msg, Vec::new()))
            }
        }
    }

    async fn complete_transferred_ports(
        &self,
        new_owner_fid: u64,
        port_ids: &[u64],
    ) -> Vec<(u64, WireCrossProcessMessage)> {
        let mut state = self.state.lock().await;
        let mut out = Vec::new();
        for &pid in port_ids {
            if pid == 0 {
                continue;
            }
            state.port_in_transit.remove(&pid);
            state.port_owners.insert(pid, new_owner_fid);
            if let Some(q) = state.port_queues.remove(&pid) {
                for (payload_json, transferred_port_ids) in q {
                    out.push((
                        new_owner_fid,
                        WireCrossProcessMessage::PortMessage {
                            port_id: entangled_peer(pid),
                            payload_json,
                            transferred_port_ids,
                        },
                    ));
                }
            }
        }
        out
    }

    /// Tick all live OOPIF child site processes under `parent_frame_id`, drain their
    /// subresources (fetched with the child's own origin), and route outbound messages.
    pub async fn tick_children_and_route(
        &self,
        parent_frame_id: u64,
        advance_ms: u64,
        run_raf: bool,
    ) {
        let children: Vec<(u64, u64, SocketPairAdapter)> = {
            let state = self.state.lock().await;
            state
                .bindings
                .values()
                .filter(|b| b.parent_frame_id == parent_frame_id && !b.crashed)
                .filter_map(|b| {
                    let proc = state.processes.get(&b.slot_id)?;
                    Some((b.child_frame_id, b.remote_frame_id, proc.adapter.clone()))
                })
                .collect()
        };
        for (child_fid, remote_fid, adapter) in children {
            let target_fid = if remote_fid != 0 {
                remote_fid
            } else {
                child_fid
            };
            if let Ok(tick) = adapter
                .tick_frame_single_process(target_fid, advance_ms, run_raf)
                .await
            {
                if !tick.pending_subresources.is_empty() {
                    let _ = adapter
                        .fetch_and_push_subresources_batch(target_fid, tick.pending_subresources)
                        .await;
                }
                if !tick.outbound_cross_process_messages.is_empty() {
                    self.route_cross_process_messages(
                        child_fid,
                        tick.outbound_cross_process_messages,
                    )
                    .await;
                }
            }
        }
    }

    /// Capture an OOPIF child frame's RGBA buffer from its dedicated site process.
    pub async fn capture_child(
        &self,
        child_frame_id: u64,
        width: u32,
        height: u32,
    ) -> Result<Option<CaptureResult>, HostError> {
        let target = {
            let state = self.state.lock().await;
            let Some(binding) = state.bindings.get(&child_frame_id).filter(|b| !b.crashed) else {
                return Ok(None);
            };
            let Some(proc) = state.processes.get(&binding.slot_id) else {
                return Ok(None);
            };
            let fid = if binding.remote_frame_id != 0 {
                binding.remote_frame_id
            } else {
                binding.child_frame_id
            };
            (proc.adapter.clone(), fid)
        };
        target
            .0
            .capture_single_process(target.1, width, height)
            .await
            .map(Some)
    }

    /// Forward an input event to an OOPIF child frame's dedicated site process.
    pub async fn send_input_to_child(
        &self,
        child_frame_id: u64,
        event: WireInputEvent,
    ) -> Result<Option<InputResult>, HostError> {
        let target = {
            let state = self.state.lock().await;
            let Some(binding) = state.bindings.get(&child_frame_id).filter(|b| !b.crashed) else {
                return Ok(None);
            };
            let Some(proc) = state.processes.get(&binding.slot_id) else {
                return Ok(None);
            };
            let fid = if binding.remote_frame_id != 0 {
                binding.remote_frame_id
            } else {
                binding.child_frame_id
            };
            (proc.adapter.clone(), fid)
        };
        target
            .0
            .send_input_single_process(target.1, event)
            .await
            .map(Some)
    }
}
