//! Cross-site OOPIF slot allocation, subprocess commit, and binding registration
//! for [`OopifProcessPoolBridge`].

use axp_browser_ipc::WireCrossProcessMessage;

use crate::error::HostError;
use crate::process_pool::{ProcessSlotId, SiteInstanceKey, origin_from_url};
#[cfg(unix)]
use crate::spawn::spawn_renderer_child_with_profile_and_storage;

#[cfg(unix)]
use super::oopif_bridge::LiveSiteProcess;
use super::oopif_bridge::{
    BridgeState, OopifFrameBinding, OopifProcessPoolBridge, OopifRouteDecision, build_frame_entry,
    classify_child_frame_site, filter_cross_site_referrer,
};

struct PreparedChildSlot {
    slot_id: ProcessSlotId,
    child_frame_id: u64,
    #[cfg_attr(not(unix), allow(dead_code))]
    need_spawn: bool,
    parent_pid: u32,
    parent_length: u32,
}

impl OopifProcessPoolBridge {
    async fn prepare_oopif_child_slot(
        &self,
        tab_id: u64,
        parent_frame_id: u64,
        iframe_slot: u32,
        parent_url: &str,
        key: &SiteInstanceKey,
    ) -> Result<PreparedChildSlot, HostError> {
        let mut state = self.state.lock().await;
        if state.frame_tree.get(parent_frame_id).is_none() {
            drop(state);
            self.register_parent_frame(tab_id, parent_frame_id, parent_url, std::process::id())
                .await?;
            state = self.state.lock().await;
        }
        let parent_pid = state
            .frame_tree
            .get(parent_frame_id)
            .map_or(0, |e| e.renderer_pid);
        let slot_id = state.pool.allocate_or_reuse(key.clone())?;
        let child_frame_id = state
            .parent_slot_to_child
            .get(&(parent_frame_id, iframe_slot))
            .copied()
            .filter(|id| state.bindings.get(id).is_some_and(|b| !b.crashed))
            .unwrap_or_else(|| state.alloc_child_frame_id());
        state.pool.attach_oopif_frame(child_frame_id, slot_id)?;
        if state.policy.site_instance(slot_id) != Some(key) {
            state.policy.bind_process(slot_id, key.clone());
        }
        state.policy.bind_frame(slot_id, child_frame_id)?;
        let parent_length = state
            .bindings
            .values()
            .filter(|b| b.parent_frame_id == parent_frame_id && !b.crashed)
            .count()
            .max(1) as u32;
        let need_spawn = self.has_spawn_config() && !state.processes.contains_key(&slot_id);
        Ok(PreparedChildSlot {
            slot_id,
            child_frame_id,
            need_spawn,
            parent_pid,
            parent_length,
        })
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) async fn route_and_commit_child_inner(
        &self,
        tab_id: u64,
        parent_frame_id: u64,
        iframe_slot: u32,
        iframe_size: Option<(u32, u32)>,
        parent_url: &str,
        raw_url: &str,
        final_url: &str,
        html: &str,
        placeholder_item: Option<&crate::socket_adapter::FetchedSubresource>,
    ) -> Result<Option<OopifFrameBinding>, HostError> {
        let profile_id = self.state.lock().await.profile_id.clone();
        let OopifRouteDecision::CrossSiteOopif { key, .. } =
            classify_child_frame_site(&profile_id, parent_url, final_url)?
        else {
            return Ok(None);
        };

        let prep = self
            .prepare_oopif_child_slot(tab_id, parent_frame_id, iframe_slot, parent_url, &key)
            .await?;

        #[cfg(unix)]
        if prep.need_spawn
            && let Some(cfg) = self.config_clone()
        {
            let (adapter, child) = spawn_renderer_child_with_profile_and_storage(
                &cfg,
                self.cookie_jar_clone(),
                &profile_id,
                self.web_storage_clone(),
            )
            .await?;
            #[cfg(feature = "site-replay")]
            let adapter = {
                let mut adapter = adapter;
                if let Some(store) = self.har_replay_clone() {
                    adapter = adapter.with_har_replay(store);
                }
                if let Some(ua) = self.user_agent_clone() {
                    adapter = adapter.with_user_agent(ua);
                }
                adapter
            };
            let mut state = self.state.lock().await;
            state
                .processes
                .entry(prep.slot_id)
                .or_insert(LiveSiteProcess { adapter, child });
        }

        let (vp_w, vp_h) = iframe_size.unwrap_or((300, 150));
        let (remote_frame_id, renderer_pid, child_outbound) = self
            .commit_in_child_process(
                prep.slot_id,
                tab_id,
                prep.child_frame_id,
                parent_frame_id,
                prep.parent_length,
                (vp_w, vp_h),
                parent_url,
                final_url,
                html,
                prep.parent_pid,
            )
            .await?;
        let (binding, sibling_updates) = record_committed_binding(
            &mut *self.state.lock().await,
            tab_id,
            parent_frame_id,
            iframe_slot,
            prep.child_frame_id,
            remote_frame_id,
            prep.slot_id,
            key,
            raw_url,
            final_url,
            renderer_pid,
        )?;
        self.finish_oopif_child_commit(
            parent_frame_id,
            iframe_slot,
            prep.slot_id,
            &binding,
            placeholder_item,
            sibling_updates,
            child_outbound,
        )
        .await;
        Ok(Some(binding))
    }

    #[allow(clippy::too_many_arguments)]
    async fn finish_oopif_child_commit(
        &self,
        parent_frame_id: u64,
        iframe_slot: u32,
        slot_id: ProcessSlotId,
        binding: &OopifFrameBinding,
        placeholder_item: Option<&crate::socket_adapter::FetchedSubresource>,
        mut host_msgs: Vec<WireCrossProcessMessage>,
        child_outbound: Vec<WireCrossProcessMessage>,
    ) {
        if let Some(item) = placeholder_item
            && let Some(parent_adapter) = self
                .state
                .lock()
                .await
                .parent_adapters
                .get(&parent_frame_id)
                .cloned()
        {
            parent_adapter
                .push_oopif_placeholder(
                    parent_frame_id,
                    item,
                    binding.child_frame_id,
                    &binding.origin,
                    binding.iframe_slot,
                )
                .await;
        }
        host_msgs.push(WireCrossProcessMessage::FrameLoaded {
            parent_frame_id,
            child_frame_id: binding.child_frame_id,
            iframe_slot,
        });
        if !child_outbound.is_empty() {
            self.route_cross_process_messages_from_slot(
                slot_id,
                binding.child_frame_id,
                child_outbound,
            )
            .await;
        }
        self.route_host_synthesized_messages(binding.child_frame_id, host_msgs)
            .await;
    }

    #[allow(clippy::too_many_arguments)]
    async fn commit_in_child_process(
        &self,
        slot_id: ProcessSlotId,
        tab_id: u64,
        child_frame_id: u64,
        parent_frame_id: u64,
        parent_length: u32,
        viewport_size: (u32, u32),
        referrer: &str,
        final_url: &str,
        html: &str,
        parent_pid: u32,
    ) -> Result<(u64, u32, Vec<WireCrossProcessMessage>), HostError> {
        let (adapter_opt, top_url) = {
            let mut state = self.state.lock().await;
            let top_url = state
                .parent_urls
                .get(&parent_frame_id)
                .cloned()
                .unwrap_or_else(|| referrer.to_owned());
            if let Some(proc) = state.processes.get(&slot_id) {
                (Some((proc.adapter().clone(), proc.pid())), top_url)
            } else {
                let mut pid = state.alloc_synthetic_pid();
                if pid == parent_pid {
                    pid = pid.saturating_add(1);
                }
                return Ok((0, pid, Vec::new()));
            }
        };
        let Some((adapter, pid)) = adapter_opt else {
            return Err(HostError::TransportClosed);
        };
        let filtered_referrer = filter_cross_site_referrer(referrer, final_url);
        match adapter
            .open_url_with_html_direct(
                tab_id,
                child_frame_id,
                parent_frame_id,
                parent_frame_id,
                parent_length,
                viewport_size,
                &filtered_referrer,
                &top_url,
                final_url,
                html,
            )
            .await
        {
            Ok((nav, outbound)) => Ok((nav.frame_id, pid, outbound)),
            Err(err) => {
                let mut state = self.state.lock().await;
                let _ = state.reclaim_crashed_slot(slot_id);
                Err(err)
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn record_committed_binding(
    state: &mut BridgeState,
    tab_id: u64,
    parent_frame_id: u64,
    iframe_slot: u32,
    child_frame_id: u64,
    remote_frame_id: u64,
    slot_id: ProcessSlotId,
    key: SiteInstanceKey,
    raw_url: &str,
    final_url: &str,
    renderer_pid: u32,
) -> Result<(OopifFrameBinding, Vec<WireCrossProcessMessage>), HostError> {
    let origin = origin_from_url(final_url);
    state
        .slot_origins
        .entry(slot_id)
        .or_default()
        .insert(origin.clone());
    state.frame_tree.remove(child_frame_id);
    state.frame_tree.attach_child_frame(
        child_frame_id,
        build_frame_entry(
            tab_id,
            Some(parent_frame_id),
            renderer_pid,
            slot_id.as_u64(),
        ),
    )?;
    let binding = OopifFrameBinding {
        parent_frame_id,
        top_frame_id: parent_frame_id,
        shared_host_frame_id: None,
        iframe_slot,
        child_frame_id,
        remote_frame_id,
        slot_id,
        site_key: key,
        raw_url: raw_url.to_owned(),
        final_url: final_url.to_owned(),
        origin,
        renderer_pid,
        crashed: false,
    };
    state
        .parent_slot_to_child
        .insert((parent_frame_id, iframe_slot), child_frame_id);
    state.bindings.insert(child_frame_id, binding.clone());
    let new_len = state
        .bindings
        .values()
        .filter(|b| b.parent_frame_id == parent_frame_id && !b.crashed)
        .count() as u32;
    let updates = state
        .bindings
        .values()
        .filter(|b| b.parent_frame_id == parent_frame_id && !b.crashed)
        .map(|b| WireCrossProcessMessage::TreeChanged {
            target_frame_id: b.child_frame_id,
            parent_length: new_len,
        })
        .collect();
    Ok((binding, updates))
}
