//! Cross-process OOPIF message, port, subresource, capture, and input routing
//! for [`OopifProcessPoolBridge`].

use std::collections::VecDeque;

use axp_browser_ipc::{
    WireCrossProcessMessage, WireInputEvent, WireSubresourceHint, WireSubresourceKind,
};

use crate::adapter::{CaptureResult, InputResult};
use crate::error::HostError;
use crate::process_pool::{SiteInstanceKey, origin_from_url, schemeful_site};
use crate::socket_adapter::SocketPairAdapter;
use crate::spawn::spawn_renderer_child_with_profile_and_storage;

use super::oopif_bridge::{
    BridgeState, LiveSiteProcess, OopifFrameBinding, OopifProcessPoolBridge, build_frame_entry,
    filter_cross_site_referrer,
};

struct ChildPlacementCtx {
    profile_id: String,
    parent_binding: OopifFrameBinding,
    top_fid: u64,
    top_site: String,
    top_origin: String,
    top_slot: Option<crate::process_pool::ProcessSlotId>,
    top_adapter: Option<SocketPairAdapter>,
    top_pid: u32,
    tab_id: u64,
}

impl BridgeState {
    pub(super) fn adapter_for_frame(&self, frame_id: u64) -> Option<(SocketPairAdapter, u64)> {
        if let Some(binding) = self.bindings.get(&frame_id).filter(|b| !b.crashed) {
            if let Some(host_fid) = binding.shared_host_frame_id {
                let adapter = self.parent_adapters.get(&host_fid)?.clone();
                return Some((adapter, host_fid));
            }
            if let Some(proc) = self.processes.get(&binding.slot_id) {
                let remote_fid = if binding.remote_frame_id != 0 {
                    binding.remote_frame_id
                } else {
                    binding.child_frame_id
                };
                return Some((proc.adapter.clone(), remote_fid));
            }
            if self.parent_slots.get(&binding.top_frame_id) == Some(&binding.slot_id) {
                let adapter = self.parent_adapters.get(&binding.top_frame_id)?.clone();
                let remote_fid = if binding.remote_frame_id != 0 {
                    binding.remote_frame_id
                } else {
                    binding.child_frame_id
                };
                return Some((adapter, remote_fid));
            }
            return None;
        }
        let adapter = self.parent_adapters.get(&frame_id)?.clone();
        Some((adapter, frame_id))
    }

    pub(super) fn adapter_and_target_for_binding(
        &self,
        binding: &OopifFrameBinding,
    ) -> Option<(SocketPairAdapter, u64)> {
        if let Some(host_fid) = binding.shared_host_frame_id {
            let adapter = self.parent_adapters.get(&host_fid)?.clone();
            return Some((adapter, host_fid));
        }
        let remote_fid = if binding.remote_frame_id != 0 {
            binding.remote_frame_id
        } else {
            binding.child_frame_id
        };
        if let Some(proc) = self.processes.get(&binding.slot_id) {
            return Some((proc.adapter.clone(), remote_fid));
        }
        if self.parent_slots.get(&binding.top_frame_id) == Some(&binding.slot_id) {
            let adapter = self.parent_adapters.get(&binding.top_frame_id)?.clone();
            return Some((adapter, remote_fid));
        }
        None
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
                port_peers,
                ..
            } => {
                for (idx, &pid) in port_ids.iter().enumerate() {
                    let peer_id = port_peers.get(idx).copied().unwrap_or(0);
                    mark_port_in_transit(&mut state, pid, peer_id, sender_fid);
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
            WireCrossProcessMessage::PortMessage {
                port_id,
                peer_id,
                payload_json,
                transferred_port_ids,
                transferred_port_peers,
            } => {
                register_port_pair(&mut state, port_id, peer_id);
                let resolved_peer = state
                    .port_peers
                    .get(&port_id)
                    .copied()
                    .filter(|&p| p != 0)
                    .unwrap_or(peer_id);
                if resolved_peer == 0 {
                    return None;
                }
                for (idx, &pid) in transferred_port_ids.iter().enumerate() {
                    let t_peer = transferred_port_peers.get(idx).copied().unwrap_or(0);
                    mark_port_in_transit(&mut state, pid, t_peer, sender_fid);
                }
                if state.port_in_transit.contains(&resolved_peer) {
                    state
                        .port_queues
                        .entry(resolved_peer)
                        .or_default()
                        .push_back((payload_json, transferred_port_ids, transferred_port_peers));
                    return None;
                }
                let owner_fid = state.port_owners.get(&resolved_peer).copied()?;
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
            WireCrossProcessMessage::FrameLoaded {
                parent_frame_id, ..
            } => {
                let (adapter, remote_fid) = state.adapter_for_frame(parent_frame_id)?;
                Some((adapter, remote_fid, msg, Vec::new()))
            }
            WireCrossProcessMessage::Navigate {
                target_frame_id, ..
            }
            | WireCrossProcessMessage::Focus { target_frame_id }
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
                let sender_peer_id = state.port_peers.get(&pid).copied().unwrap_or(0);
                for (payload_json, transferred_port_ids, transferred_port_peers) in q {
                    out.push((
                        new_owner_fid,
                        WireCrossProcessMessage::PortMessage {
                            port_id: sender_peer_id,
                            peer_id: pid,
                            payload_json,
                            transferred_port_ids,
                            transferred_port_peers,
                        },
                    ));
                }
            }
        }
        out
    }

    /// Tick all live OOPIF child/grandchild site processes under `root_parent_frame_id`,
    /// drain their subresources with recursive site-isolation placement, and route outbound messages.
    pub async fn tick_children_and_route(
        &self,
        root_parent_frame_id: u64,
        advance_ms: u64,
        run_raf: bool,
    ) {
        let children: Vec<(u64, u64, SocketPairAdapter)> = {
            let state = self.state.lock().await;
            state
                .bindings
                .values()
                .filter(|b| {
                    (b.top_frame_id == root_parent_frame_id
                        || b.parent_frame_id == root_parent_frame_id)
                        && !b.crashed
                        && b.shared_host_frame_id.is_none()
                })
                .filter_map(|b| {
                    let (adapter, target_fid) = state.adapter_and_target_for_binding(b)?;
                    Some((b.child_frame_id, target_fid, adapter))
                })
                .collect()
        };
        for (child_fid, target_fid, adapter) in children {
            if let Ok(tick) = adapter
                .tick_frame_single_process(target_fid, advance_ms, run_raf)
                .await
            {
                if !tick.pending_subresources.is_empty() {
                    let (doc_hints, other_hints): (Vec<_>, Vec<_>) = tick
                        .pending_subresources
                        .into_iter()
                        .partition(|h| h.kind == WireSubresourceKind::Document);
                    if !other_hints.is_empty() {
                        let _ = adapter
                            .fetch_and_push_subresources_batch(target_fid, other_hints)
                            .await;
                    }
                    if !doc_hints.is_empty() {
                        Box::pin(self.route_child_document_hints(
                            child_fid, target_fid, &adapter, doc_hints,
                        ))
                        .await;
                    }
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

    async fn route_child_document_hints(
        &self,
        parent_child_fid: u64,
        parent_remote_fid: u64,
        parent_adapter: &SocketPairAdapter,
        hints: Vec<WireSubresourceHint>,
    ) {
        for hint in hints {
            Box::pin(self.route_one_child_document_hint(
                parent_child_fid,
                parent_remote_fid,
                parent_adapter,
                hint,
            ))
            .await;
        }
    }

    async fn route_one_child_document_hint(
        &self,
        parent_child_fid: u64,
        parent_remote_fid: u64,
        parent_adapter: &SocketPairAdapter,
        hint: WireSubresourceHint,
    ) {
        let Some((base_url, item)) = parent_adapter
            .fetch_document_hint(parent_remote_fid, hint)
            .await
        else {
            return;
        };
        if !(200..300).contains(&item.status) {
            let _ = parent_adapter
                .push_same_site_document_direct(parent_remote_fid, &base_url, &item)
                .await;
            return;
        }
        let Some(child_url) = item
            .final_url
            .as_deref()
            .filter(|u| !u.is_empty())
            .map(str::to_owned)
            .or_else(|| {
                url::Url::parse(&base_url)
                    .ok()
                    .and_then(|b| b.join(&item.raw_url).ok())
                    .map(String::from)
            })
        else {
            return;
        };
        let Some(ctx) = self.child_placement_context(parent_child_fid).await else {
            return;
        };
        let mid_site = schemeful_site(&ctx.parent_binding.final_url);
        let child_site = schemeful_site(&child_url);
        if mid_site == "null" || child_site == "null" || child_site == mid_site {
            let mut outbound = parent_adapter
                .push_same_site_document_direct(parent_remote_fid, &base_url, &item)
                .await;
            if let Ok(follow) = parent_adapter
                .tick_frame_single_process(parent_remote_fid, 0, false)
                .await
            {
                outbound.extend(follow.outbound_cross_process_messages);
            }
            if !outbound.is_empty() {
                self.route_cross_process_messages(parent_child_fid, outbound)
                    .await;
            }
            return;
        }
        Box::pin(self.place_cross_site_grandchild(
            parent_child_fid,
            parent_remote_fid,
            parent_adapter,
            &item,
            &child_url,
            ctx,
        ))
        .await;
    }

    async fn child_placement_context(&self, parent_child_fid: u64) -> Option<ChildPlacementCtx> {
        let state = self.state.lock().await;
        let parent_binding = state.bindings.get(&parent_child_fid).cloned()?;
        let top_fid = parent_binding.top_frame_id;
        let top_url = state.parent_urls.get(&top_fid).cloned().unwrap_or_default();
        let top_origin = state
            .parent_origins
            .get(&top_fid)
            .cloned()
            .unwrap_or_else(|| origin_from_url(&top_url));
        let top_slot = state.parent_slots.get(&top_fid).copied();
        let top_adapter = state.parent_adapters.get(&top_fid).cloned();
        let top_pid = state
            .parent_pids
            .get(&top_fid)
            .copied()
            .unwrap_or_else(std::process::id);
        let tab_id = state.frame_tree.get(top_fid).map_or(1, |e| e.tab_id);
        Some(ChildPlacementCtx {
            profile_id: state.profile_id.clone(),
            parent_binding,
            top_fid,
            top_site: schemeful_site(&top_url),
            top_origin,
            top_slot,
            top_adapter,
            top_pid,
            tab_id,
        })
    }

    async fn place_cross_site_grandchild(
        &self,
        parent_child_fid: u64,
        parent_remote_fid: u64,
        parent_adapter: &SocketPairAdapter,
        item: &crate::socket_adapter::FetchedSubresource,
        child_url: &str,
        ctx: ChildPlacementCtx,
    ) {
        let html = std::str::from_utf8(&item.body).unwrap_or("");
        let iframe_slot = item.iframe_slot.unwrap_or(0);
        let vp_size = item.iframe_size.unwrap_or((300, 150));
        let child_origin = origin_from_url(child_url);
        let Ok(site_key) = SiteInstanceKey::from_url(&ctx.profile_id, child_url) else {
            return;
        };
        let child_site = schemeful_site(child_url);
        let Some((gc_fid, slot_id, target_adapter, pid, shared_host_fid)) = self
            .resolve_grandchild_target(
                parent_child_fid,
                iframe_slot,
                &site_key,
                &child_site,
                &child_origin,
                &ctx,
            )
            .await
        else {
            return;
        };
        parent_adapter
            .push_oopif_placeholder(parent_remote_fid, item, gc_fid, &child_origin, iframe_slot)
            .await;
        let filtered_ref = filter_cross_site_referrer(&ctx.parent_binding.final_url, child_url);
        let Ok((nav, child_outbound)) = target_adapter
            .open_url_with_html_direct(
                ctx.tab_id,
                gc_fid,
                parent_child_fid,
                ctx.top_fid,
                1,
                vp_size,
                &filtered_ref,
                child_url,
                html,
            )
            .await
        else {
            return;
        };
        let remote_fid = if shared_host_fid.is_some() {
            nav.frame_id
        } else {
            gc_fid
        };
        {
            let mut state = self.state.lock().await;
            state
                .slot_origins
                .entry(slot_id)
                .or_default()
                .insert(child_origin.clone());
            state.frame_tree.remove(gc_fid);
            let _ = state.frame_tree.attach_child_frame(
                gc_fid,
                build_frame_entry(ctx.tab_id, Some(parent_child_fid), pid, slot_id.as_u64()),
            );
            state
                .parent_slot_to_child
                .insert((parent_child_fid, iframe_slot), gc_fid);
            state.bindings.insert(
                gc_fid,
                OopifFrameBinding {
                    parent_frame_id: parent_child_fid,
                    top_frame_id: ctx.top_fid,
                    shared_host_frame_id: shared_host_fid,
                    iframe_slot,
                    child_frame_id: gc_fid,
                    remote_frame_id: remote_fid,
                    slot_id,
                    site_key,
                    raw_url: item.raw_url.clone(),
                    final_url: child_url.to_owned(),
                    origin: child_origin,
                    renderer_pid: pid,
                    crashed: false,
                },
            );
        }
        let mut to_route = child_outbound;
        to_route.push(WireCrossProcessMessage::FrameLoaded {
            parent_frame_id: parent_child_fid,
            child_frame_id: gc_fid,
            iframe_slot,
        });
        self.route_cross_process_messages(gc_fid, to_route).await;
    }

    async fn resolve_grandchild_target(
        &self,
        parent_child_fid: u64,
        iframe_slot: u32,
        site_key: &SiteInstanceKey,
        child_site: &str,
        child_origin: &str,
        ctx: &ChildPlacementCtx,
    ) -> Option<(
        u64,
        crate::process_pool::ProcessSlotId,
        SocketPairAdapter,
        u32,
        Option<u64>,
    )> {
        if child_site == ctx.top_site
            && let (Some(ts), Some(ta)) = (ctx.top_slot, ctx.top_adapter.clone())
        {
            let mut state = self.state.lock().await;
            let gc_fid = state
                .parent_slot_to_child
                .get(&(parent_child_fid, iframe_slot))
                .copied()
                .filter(|id| state.bindings.get(id).is_some_and(|b| !b.crashed))
                .unwrap_or_else(|| state.alloc_child_frame_id());
            let _ = state.pool.attach_oopif_frame(gc_fid, ts);
            let _ = state.policy.bind_frame(ts, gc_fid);
            let shared = (child_origin == ctx.top_origin).then_some(ctx.top_fid);
            return Some((gc_fid, ts, ta, ctx.top_pid, shared));
        }
        let (gc_fid, slot_id, need_spawn) = {
            let mut state = self.state.lock().await;
            let slot_id = state.pool.allocate_or_reuse(site_key.clone()).ok()?;
            let gc_fid = state
                .parent_slot_to_child
                .get(&(parent_child_fid, iframe_slot))
                .copied()
                .filter(|id| state.bindings.get(id).is_some_and(|b| !b.crashed))
                .unwrap_or_else(|| state.alloc_child_frame_id());
            let _ = state.pool.attach_oopif_frame(gc_fid, slot_id);
            if state.policy.site_instance(slot_id) != Some(site_key) {
                state.policy.bind_process(slot_id, site_key.clone());
            }
            let _ = state.policy.bind_frame(slot_id, gc_fid);
            let need_spawn =
                self.config_clone().is_some() && !state.processes.contains_key(&slot_id);
            (gc_fid, slot_id, need_spawn)
        };
        if need_spawn
            && let Some(cfg) = self.config_clone()
            && let Ok((adapter, child)) = spawn_renderer_child_with_profile_and_storage(
                &cfg,
                self.cookie_jar_clone(),
                &ctx.profile_id,
                self.web_storage_clone(),
            )
            .await
        {
            let mut state = self.state.lock().await;
            state
                .processes
                .entry(slot_id)
                .or_insert(LiveSiteProcess { adapter, child });
        }
        let mut state = self.state.lock().await;
        if let Some(p) = state.processes.get(&slot_id) {
            Some((gc_fid, slot_id, p.adapter.clone(), p.child.pid(), None))
        } else {
            let _ = state.alloc_synthetic_pid();
            None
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
