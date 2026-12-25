//! Multi-process `EngineAdapter` spawning one OS renderer child per [`SiteInstanceKey`].

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use axp_browser_ipc::{WireNodeRef, WireObservation};
use axp_browser_net::{CookieJar, PartitionedStorage, TransferBroker, TransferLimits};
use tokio::sync::Mutex;

use crate::adapter::{
    ActRequest, ActionResult, CaptureResult, EngineAdapter, NavigatedState, SettledState,
    WatermarkState,
};
use crate::error::HostError;
use crate::process_pool::{
    CoopCoepGroup, ProcessSlotId, SiteInstanceKey, SiteProcessPool, origin_from_url,
};
use crate::profile_registry::{
    ProfileContext, ProfileKind, ProfileRegistry, default_transfer_root,
};
use crate::receipts::ReceiptLedger;
use crate::security_policy::ChildProcessSecurityPolicy;
use crate::spawn::ChildRendererConfig;
use crate::supervisor::SupervisedRenderer;

#[derive(Debug, Clone, Copy)]
struct FrameRoute {
    tab_id: u64,
    child_frame_id: u64,
}

struct MultiProcessState {
    pool: SiteProcessPool,
    policy: ChildProcessSecurityPolicy,
    processes: HashMap<ProcessSlotId, Arc<SupervisedRenderer>>,
    frame_slots: HashMap<u64, ProcessSlotId>,
    frame_routes: HashMap<u64, FrameRoute>,
    next_frame_id: u64,
    live_control_generation: u64,
}

impl MultiProcessState {
    fn new() -> Self {
        Self {
            pool: SiteProcessPool::new(),
            policy: ChildProcessSecurityPolicy::new(),
            processes: HashMap::new(),
            frame_slots: HashMap::new(),
            frame_routes: HashMap::new(),
            next_frame_id: 1,
            live_control_generation: 0,
        }
    }

    fn alloc_frame_id(&mut self) -> u64 {
        let id = self.next_frame_id;
        self.next_frame_id = self.next_frame_id.saturating_add(1);
        id
    }
}

/// Site-isolated multi-process [`EngineAdapter`] managing one supervised child OS
/// process per `(profile_id, site_origin, coop_coep)` [`SiteInstanceKey`].
pub struct MultiProcessEngine {
    config: ChildRendererConfig,
    profiles: Arc<ProfileRegistry>,
    state: Mutex<MultiProcessState>,
}

impl MultiProcessEngine {
    /// Construct a new [`MultiProcessEngine`] using `config` and the `"default"` profile ID.
    #[must_use]
    pub fn new(config: ChildRendererConfig) -> Self {
        Self::with_profile_id(config, "default")
    }

    /// Construct a new [`MultiProcessEngine`] using `config` and an explicit `profile_id`.
    #[must_use]
    pub fn with_profile_id(config: ChildRendererConfig, profile_id: impl Into<String>) -> Self {
        Self::with_cookie_jar(
            config,
            profile_id,
            Arc::new(std::sync::Mutex::new(CookieJar::new())),
        )
    }

    /// Construct a new [`MultiProcessEngine`] sharing a caller-supplied [`CookieJar`].
    #[must_use]
    pub fn with_cookie_jar(
        config: ChildRendererConfig,
        profile_id: impl Into<String>,
        cookie_jar: Arc<std::sync::Mutex<CookieJar>>,
    ) -> Self {
        let profiles = Arc::new(ProfileRegistry::lazy_in_memory(profile_id, cookie_jar));
        Self::with_profile_registry(config, profiles)
    }

    /// Construct a new [`MultiProcessEngine`] backed by a shared [`ProfileRegistry`].
    #[must_use]
    pub fn with_profile_registry(
        config: ChildRendererConfig,
        profiles: Arc<ProfileRegistry>,
    ) -> Self {
        Self {
            config,
            profiles,
            state: Mutex::new(MultiProcessState::new()),
        }
    }

    /// Construct a new [`MultiProcessEngine`] backed by a persistent `storage.redb` [`CookieJar`]
    /// and a sibling `webstorage.redb` [`PartitionedStorage`] for `localStorage`.
    pub fn open_persistent(
        config: ChildRendererConfig,
        profile_id: impl Into<String>,
        storage_path: &std::path::Path,
    ) -> Result<Self, HostError> {
        let profile_id = profile_id.into();
        let jar = CookieJar::open_persistent(storage_path, &profile_id)
            .map_err(|err| HostError::Server(err.to_string()))?;
        let web_storage_path = storage_path.with_file_name("webstorage.redb");
        let web_storage = PartitionedStorage::open(&web_storage_path)
            .map_err(|err| HostError::Server(err.to_string()))?;
        let receipts = Arc::new(ReceiptLedger::in_memory()?);
        let temp_dir = default_transfer_root()?;
        let upload_root = temp_dir.join("uploads");
        crate::profile_registry::create_dir_0700(&upload_root)?;
        let transfer_broker = Arc::new(Mutex::new(
            TransferBroker::new(temp_dir, TransferLimits::default())
                .map_err(|err| HostError::Storage(err.to_string()))?,
        ));
        let profile_dir = storage_path.parent().map(std::path::Path::to_path_buf);
        let context = Arc::new(ProfileContext::from_parts(
            profile_id,
            ProfileKind::Persistent,
            Arc::new(std::sync::Mutex::new(jar)),
            Some(Arc::new(web_storage)),
            receipts,
            transfer_broker,
            upload_root,
            profile_dir.clone(),
        ));
        let profiles = Arc::new(ProfileRegistry::with_default_context(profile_dir, context));
        Ok(Self::with_profile_registry(config, profiles))
    }

    /// Terminate all renderer slots belonging to `profile_id`, clear their frame routes,
    /// and remove the profile from the registry.
    pub async fn close_profile(&self, profile_id: &str) -> Result<(), HostError> {
        let terminated: Vec<Arc<SupervisedRenderer>> = {
            let mut state = self.state.lock().await;
            let slots: Vec<ProcessSlotId> = state
                .processes
                .keys()
                .copied()
                .filter(|&slot| {
                    state
                        .policy
                        .site_instance(slot)
                        .is_some_and(|key| key.profile_id == profile_id)
                })
                .collect();
            let slot_set: HashSet<ProcessSlotId> = slots.iter().copied().collect();
            let frame_ids: Vec<u64> = state
                .frame_slots
                .iter()
                .filter_map(|(&fid, slot)| slot_set.contains(slot).then_some(fid))
                .collect();
            for fid in frame_ids {
                state.frame_slots.remove(&fid);
                state.frame_routes.remove(&fid);
                state.policy.unbind_frame(fid);
            }
            let mut renderers = Vec::new();
            for slot in slots {
                state.policy.unbind_process(slot);
                state.pool.reclaim_slot(slot);
                if let Some(renderer) = state.processes.remove(&slot) {
                    renderers.push(renderer);
                }
            }
            renderers
        };
        for renderer in terminated {
            let _ = renderer.terminate_child().await;
        }
        let _ = self.profiles.close_profile(profile_id);
        Ok(())
    }

    /// Return the OS process ID currently hosting `frame_id`, if mapped and alive.
    pub async fn process_pid_for_frame(&self, frame_id: u64) -> Option<u32> {
        let renderer = {
            let state = self.state.lock().await;
            let slot_id = *state.frame_slots.get(&frame_id)?;
            Arc::clone(state.processes.get(&slot_id)?)
        };
        renderer.pid().await
    }

    /// Return the number of currently live child renderer OS processes.
    pub async fn active_process_count(&self) -> usize {
        let renderers: Vec<Arc<SupervisedRenderer>> = {
            let state = self.state.lock().await;
            state.processes.values().cloned().collect()
        };
        let mut alive = 0usize;
        for renderer in renderers {
            if renderer.pid().await.is_some() {
                alive = alive.saturating_add(1);
            }
        }
        alive
    }

    async fn resolve_or_spawn_slot(
        &self,
        key: SiteInstanceKey,
    ) -> Result<(ProcessSlotId, Arc<SupervisedRenderer>), HostError> {
        let (slot_id, existing, control_gen) = {
            let mut state = self.state.lock().await;
            let slot_id = state.pool.allocate_or_reuse(key.clone())?;
            if state.policy.site_instance(slot_id) != Some(&key) {
                state.policy.bind_process(slot_id, key.clone());
            }
            let existing = state.processes.get(&slot_id).cloned();
            (slot_id, existing, state.live_control_generation)
        };

        let dead_prev = match existing {
            Some(renderer) if renderer.pid().await.is_some() => {
                return Ok((slot_id, renderer));
            }
            Some(renderer) => Some(renderer),
            None => None,
        };

        let ctx = match self.profiles.get_or_open(&key.profile_id) {
            Ok(ctx) => ctx,
            Err(err) => {
                self.reclaim_unused_slot(slot_id).await;
                return Err(err);
            }
        };
        let spawned = match SupervisedRenderer::start_with_storage(
            self.config.clone(),
            Arc::clone(&ctx.cookie_jar),
            key.profile_id.as_str(),
            ctx.web_storage.clone(),
        )
        .await
        {
            Ok(renderer) => Arc::new(renderer),
            Err(err) => {
                self.reclaim_unused_slot(slot_id).await;
                return Err(err);
            }
        };
        if control_gen > 0 {
            let _ = spawned.push_control_generation(control_gen).await?;
        }

        let (winner, duplicate) = {
            let mut state = self.state.lock().await;
            let same_as_dead = state
                .processes
                .get(&slot_id)
                .zip(dead_prev.as_ref())
                .is_some_and(|(cur, dead)| Arc::ptr_eq(cur, dead));
            if !state.processes.contains_key(&slot_id) || same_as_dead {
                state.processes.insert(slot_id, Arc::clone(&spawned));
                (spawned, None)
            } else if let Some(current) = state.processes.get(&slot_id).cloned() {
                (current, Some(spawned))
            } else {
                state.processes.insert(slot_id, Arc::clone(&spawned));
                (spawned, None)
            }
        };

        if let Some(extra) = duplicate {
            let _ = extra.terminate_child().await;
        }
        Ok((slot_id, winner))
    }

    async fn reclaim_unused_slot(&self, slot_id: ProcessSlotId) {
        let mut state = self.state.lock().await;
        if !state.processes.contains_key(&slot_id)
            && !state.frame_slots.values().any(|&s| s == slot_id)
        {
            state.pool.reclaim_slot(slot_id);
            state.policy.unbind_process(slot_id);
        }
    }

    async fn route_for_frame(
        &self,
        frame_id: u64,
    ) -> Result<(ProcessSlotId, FrameRoute, Arc<SupervisedRenderer>), HostError> {
        let state = self.state.lock().await;
        let slot_id = *state
            .frame_slots
            .get(&frame_id)
            .ok_or(HostError::UnknownFrame(frame_id))?;
        state.policy.check_frame_access(slot_id, frame_id)?;
        let route = *state
            .frame_routes
            .get(&frame_id)
            .ok_or(HostError::UnknownFrame(frame_id))?;
        let renderer = state
            .processes
            .get(&slot_id)
            .cloned()
            .ok_or(HostError::TransportClosed)?;
        Ok((slot_id, route, renderer))
    }
}

impl EngineAdapter for MultiProcessEngine {
    async fn open_url(&self, tab_id: u64, url: &str) -> Result<NavigatedState, HostError> {
        self.open_url_in_profile(tab_id, self.profiles.default_profile_id(), url)
            .await
    }

    async fn open_url_in_profile(
        &self,
        tab_id: u64,
        profile_id: &str,
        url: &str,
    ) -> Result<NavigatedState, HostError> {
        let key = site_key_for_url(profile_id, url)?;
        let (slot_id, renderer) = self.resolve_or_spawn_slot(key).await?;
        let child_nav = renderer.open_url(tab_id, url).await?;

        let global_frame_id = {
            let mut state = self.state.lock().await;
            let frame_id = state.alloc_frame_id();
            state.policy.bind_frame(slot_id, frame_id)?;
            state.frame_slots.insert(frame_id, slot_id);
            state.frame_routes.insert(
                frame_id,
                FrameRoute {
                    tab_id,
                    child_frame_id: child_nav.frame_id,
                },
            );
            frame_id
        };

        Ok(NavigatedState {
            tab_id: child_nav.tab_id,
            frame_id: global_frame_id,
            origin_id: child_nav.origin_id,
            document_epoch: child_nav.document_epoch,
            url: child_nav.url,
        })
    }

    async fn navigate(
        &self,
        tab_id: u64,
        frame_id: u64,
        url: &str,
    ) -> Result<NavigatedState, HostError> {
        let profile_id = {
            let state = self.state.lock().await;
            state
                .frame_slots
                .get(&frame_id)
                .and_then(|&slot_id| state.policy.site_instance(slot_id))
                .map_or_else(
                    || self.profiles.default_profile_id().to_owned(),
                    |key| key.profile_id.clone(),
                )
        };
        self.navigate_in_profile(tab_id, frame_id, &profile_id, url)
            .await
    }

    async fn navigate_in_profile(
        &self,
        tab_id: u64,
        frame_id: u64,
        profile_id: &str,
        url: &str,
    ) -> Result<NavigatedState, HostError> {
        let (old_slot, route, old_renderer) = self.route_for_frame(frame_id).await?;
        {
            let state = self.state.lock().await;
            if let Some(old_key) = state.policy.site_instance(old_slot)
                && old_key.profile_id != profile_id
            {
                return Err(HostError::SiteIsolationViolation(format!(
                    "frame {frame_id} belongs to profile `{}` and cannot navigate in profile `{profile_id}`",
                    old_key.profile_id
                )));
            }
        }
        let key = site_key_for_url(profile_id, url)?;
        let (target_slot, target_renderer) = self.resolve_or_spawn_slot(key).await?;

        let child_nav = if target_slot == old_slot {
            old_renderer
                .navigate(tab_id, route.child_frame_id, url)
                .await?
        } else {
            let nav = target_renderer.open_url(tab_id, url).await?;
            let mut state = self.state.lock().await;
            state.policy.rebind_frame(old_slot, target_slot, frame_id)?;
            state.frame_slots.insert(frame_id, target_slot);
            state.frame_routes.insert(
                frame_id,
                FrameRoute {
                    tab_id,
                    child_frame_id: nav.frame_id,
                },
            );
            nav
        };

        Ok(NavigatedState {
            tab_id: child_nav.tab_id,
            frame_id,
            origin_id: child_nav.origin_id,
            document_epoch: child_nav.document_epoch,
            url: child_nav.url,
        })
    }

    async fn watermark(&self, frame_id: u64) -> Result<WatermarkState, HostError> {
        let (_, route, renderer) = self.route_for_frame(frame_id).await?;
        let mut wm = renderer.watermark(route.child_frame_id).await?;
        wm.frame_id = frame_id;
        Ok(wm)
    }

    async fn wait_settled(
        &self,
        frame_id: u64,
        quiet_window_ms: u64,
        max_wait_ms: u64,
    ) -> Result<SettledState, HostError> {
        let (_, route, renderer) = self.route_for_frame(frame_id).await?;
        let mut settled = renderer
            .wait_settled(route.child_frame_id, quiet_window_ms, max_wait_ms)
            .await?;
        settled.frame_id = frame_id;
        Ok(settled)
    }

    async fn observe(
        &self,
        frame_id: u64,
        since_cursor: Option<u64>,
        max_nodes: u32,
    ) -> Result<WireObservation, HostError> {
        let (_, route, renderer) = self.route_for_frame(frame_id).await?;
        let observation = renderer
            .observe(route.child_frame_id, since_cursor, max_nodes)
            .await?;
        Ok(rewrite_observation_frame_id(observation, frame_id))
    }

    async fn find(
        &self,
        frame_id: u64,
        query: &str,
        limit: u32,
    ) -> Result<Vec<WireNodeRef>, HostError> {
        let (_, route, renderer) = self.route_for_frame(frame_id).await?;
        let mut matches = renderer.find(route.child_frame_id, query, limit).await?;
        for node_ref in &mut matches {
            node_ref.frame_id = frame_id;
        }
        Ok(matches)
    }

    async fn act(&self, request: ActRequest) -> Result<ActionResult, HostError> {
        let (_, route, renderer) = self.route_for_frame(request.frame_id).await?;
        renderer
            .act(ActRequest {
                frame_id: route.child_frame_id,
                ..request
            })
            .await
    }

    async fn push_control_generation(&self, control_generation: u64) -> Result<u64, HostError> {
        let renderers: Vec<Arc<SupervisedRenderer>> = {
            let mut state = self.state.lock().await;
            if control_generation > state.live_control_generation {
                state.live_control_generation = control_generation;
            }
            state.processes.values().cloned().collect()
        };
        let mut min_acked: Option<u64> = None;
        let mut first_err: Option<HostError> = None;
        for renderer in renderers {
            match renderer.push_control_generation(control_generation).await {
                Ok(child_ack) => {
                    min_acked = Some(min_acked.map_or(child_ack, |cur| cur.min(child_ack)));
                }
                Err(err) => {
                    if first_err.is_none() {
                        first_err = Some(err);
                    }
                }
            }
        }
        match first_err {
            Some(err) => Err(err),
            None => Ok(min_acked.unwrap_or(control_generation)),
        }
    }

    async fn capture(
        &self,
        frame_id: u64,
        max_width: u32,
        max_height: u32,
    ) -> Result<CaptureResult, HostError> {
        let (_, route, renderer) = self.route_for_frame(frame_id).await?;
        renderer
            .capture(route.child_frame_id, max_width, max_height)
            .await
    }

    async fn send_input(
        &self,
        frame_id: u64,
        event: axp_browser_ipc::WireInputEvent,
    ) -> Result<crate::adapter::InputResult, HostError> {
        let (_, route, renderer) = self.route_for_frame(frame_id).await?;
        renderer.send_input(route.child_frame_id, event).await
    }

    async fn query_devtools(
        &self,
        frame_id: u64,
    ) -> Result<axp_browser_proto::DevToolsSnapshot, HostError> {
        let (_, route, renderer) = self.route_for_frame(frame_id).await?;
        renderer.query_devtools(route.child_frame_id).await
    }

    async fn navigate_cancellable_in_profile(
        &self,
        tab_id: u64,
        frame_id: u64,
        profile_id: &str,
        url: &str,
        cancel: tokio::sync::watch::Receiver<bool>,
    ) -> Result<Option<NavigatedState>, HostError> {
        if *cancel.borrow() {
            return Ok(None);
        }
        let (_, route, renderer) = self.route_for_frame(frame_id).await?;
        let Some(mut nav) = EngineAdapter::navigate_cancellable_in_profile(
            renderer.as_ref(),
            tab_id,
            route.child_frame_id,
            profile_id,
            url,
            cancel,
        )
        .await?
        else {
            return Ok(None);
        };
        nav.frame_id = frame_id;
        Ok(Some(nav))
    }

    async fn tick_frame(
        &self,
        frame_id: u64,
        advance_ms: u64,
        run_raf: bool,
    ) -> Result<crate::adapter::FrameTickResult, HostError> {
        let (_, route, renderer) = self.route_for_frame(frame_id).await?;
        let mut out =
            EngineAdapter::tick_frame(renderer.as_ref(), route.child_frame_id, advance_ms, run_raf)
                .await?;
        out.frame_id = frame_id;
        Ok(out)
    }

    async fn fetch_and_push_subresources(
        &self,
        frame_id: u64,
        hints: Vec<axp_browser_ipc::WireSubresourceHint>,
    ) -> Result<u64, HostError> {
        let (_, route, renderer) = self.route_for_frame(frame_id).await?;
        EngineAdapter::fetch_and_push_subresources(renderer.as_ref(), route.child_frame_id, hints)
            .await
    }

    async fn drain_frame_subresources(
        &self,
        frame_id: u64,
        initial_hints: Vec<axp_browser_ipc::WireSubresourceHint>,
    ) -> Result<(u64, Option<(String, bool)>), HostError> {
        let (_, route, renderer) = self.route_for_frame(frame_id).await?;
        EngineAdapter::drain_frame_subresources(
            renderer.as_ref(),
            route.child_frame_id,
            initial_hints,
        )
        .await
    }

    async fn cancel_fetches(&self, frame_id: u64, request_ids: &[u64]) {
        if let Ok((_, route, renderer)) = self.route_for_frame(frame_id).await {
            EngineAdapter::cancel_fetches(renderer.as_ref(), route.child_frame_id, request_ids)
                .await;
        }
    }

    async fn cancel_all_fetches(&self, frame_id: u64) {
        if let Ok((_, route, renderer)) = self.route_for_frame(frame_id).await {
            EngineAdapter::cancel_all_fetches(renderer.as_ref(), route.child_frame_id).await;
        }
    }

    async fn send_realtime_event(
        &self,
        frame_id: u64,
        event: axp_browser_ipc::WireRealtimeEvent,
    ) -> Result<(), HostError> {
        let (_, route, renderer) = self.route_for_frame(frame_id).await?;
        EngineAdapter::send_realtime_event(renderer.as_ref(), route.child_frame_id, event).await
    }

    async fn close(&self, tab_id: u64) -> Result<(), HostError> {
        let (targets, idle_renderers) = {
            let mut state = self.state.lock().await;
            let frame_ids: Vec<u64> = state
                .frame_routes
                .iter()
                .filter_map(|(&fid, route)| (route.tab_id == tab_id).then_some(fid))
                .collect();

            let mut touched_slots = HashSet::new();
            for fid in frame_ids {
                state.frame_routes.remove(&fid);
                if let Some(slot_id) = state.frame_slots.remove(&fid) {
                    touched_slots.insert(slot_id);
                }
                state.policy.unbind_frame(fid);
            }

            let mut targets = Vec::new();
            let mut idle_renderers = Vec::new();
            for slot_id in touched_slots {
                let still_used = state.frame_slots.values().any(|&s| s == slot_id);
                if let Some(renderer) = state.processes.get(&slot_id).cloned() {
                    targets.push(renderer);
                }
                if !still_used && let Some(idle) = state.processes.remove(&slot_id) {
                    state.pool.reclaim_slot(slot_id);
                    state.policy.unbind_process(slot_id);
                    idle_renderers.push(idle);
                }
            }
            (targets, idle_renderers)
        };

        let mut first_err: Option<HostError> = None;
        for renderer in targets {
            if let Err(err) = renderer.close(tab_id).await
                && !matches!(err, HostError::TransportClosed)
                && first_err.is_none()
            {
                first_err = Some(err);
            }
        }
        for idle in idle_renderers {
            let _ = idle.terminate_child().await;
        }
        match first_err {
            Some(err) => Err(err),
            None => Ok(()),
        }
    }
}

fn site_key_for_url(profile_id: &str, url: &str) -> Result<SiteInstanceKey, HostError> {
    SiteInstanceKey::new(profile_id, origin_from_url(url), CoopCoepGroup::Default)
}

fn rewrite_observation_frame_id(
    observation: WireObservation,
    global_frame_id: u64,
) -> WireObservation {
    match observation {
        WireObservation::Unchanged {
            cursor,
            mutation_seq,
            ..
        } => WireObservation::Unchanged {
            frame_id: global_frame_id,
            cursor,
            mutation_seq,
        },
        WireObservation::ResetRequired { document_epoch, .. } => WireObservation::ResetRequired {
            frame_id: global_frame_id,
            document_epoch,
        },
        WireObservation::Patch(mut patch) => {
            patch.frame_id = global_frame_id;
            WireObservation::Patch(patch)
        }
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::time::Duration;

    use crate::spawn::ChildRendererConfig;

    use super::{MultiProcessEngine, origin_from_url, site_key_for_url};

    #[test]
    fn origin_from_url_normalizes_case_default_ports_and_ipv6() {
        assert_eq!(
            origin_from_url("HTTP://Example.COM:80/a"),
            "http://example.com"
        );
        assert_eq!(
            origin_from_url("http://example.com/b?x=1#top"),
            "http://example.com"
        );
        assert_eq!(
            origin_from_url("HTTPS://Example.COM:443/path"),
            "https://example.com"
        );
        assert_eq!(
            origin_from_url("https://Example.COM:8443/path"),
            "https://example.com:8443"
        );
        assert_eq!(origin_from_url("HTTP://[::1]:80/a"), "http://[::1]");
        assert_eq!(
            origin_from_url("HTTPS://[2001:DB8::1]:443/a"),
            "https://[2001:db8::1]"
        );
        assert_eq!(
            origin_from_url("HTTP://[2001:DB8::1]:8080/a"),
            "http://[2001:db8::1]:8080"
        );
        assert_eq!(
            origin_from_url("http://user:pass@Example.COM:80/secret"),
            "http://example.com"
        );
        assert_eq!(
            origin_from_url("https://alice@Example.COM:8443/app"),
            "https://example.com:8443"
        );
        assert_eq!(
            origin_from_url("http://user:pass@[::1]:80/a"),
            "http://[::1]"
        );
        assert_eq!(origin_from_url("   "), "about:blank");
    }

    #[test]
    fn site_key_for_url_uses_profile_id_and_normalized_origin() {
        let key = site_key_for_url("work", "HTTP://Example.COM:80/page")
            .expect("valid profile and origin");
        assert_eq!(key.profile_id, "work");
        assert_eq!(key.site_origin, "http://example.com");
    }

    #[test]
    fn multi_process_engine_preserves_ephemeral_profile_id() {
        let cfg = ChildRendererConfig {
            binary: PathBuf::from("/nonexistent/axp-browser"),
            sandbox: false,
            allow_degraded_sandbox: false,
            allow_jit: false,
            open_timeout: Duration::from_secs(1),
            allow_loopback: true,
            proxy_url: None,
            browser_headers: false,
        };
        let default_engine = MultiProcessEngine::new(cfg.clone());
        assert_eq!(default_engine.profiles.default_profile_id(), "default");

        let custom_engine = MultiProcessEngine::with_profile_id(cfg, "ephemeral-work");
        assert_eq!(
            custom_engine.profiles.default_profile_id(),
            "ephemeral-work"
        );
    }

    #[test]
    fn open_persistent_creates_sibling_webstorage_db() {
        let dir = std::env::temp_dir().join(format!("axp-host-mp-persist-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let storage_path = dir.join("storage.redb");
        let sibling_path = dir.join("webstorage.redb");
        let cfg = ChildRendererConfig {
            binary: PathBuf::from("/nonexistent/axp-browser"),
            sandbox: false,
            allow_degraded_sandbox: false,
            allow_jit: false,
            open_timeout: Duration::from_secs(1),
            allow_loopback: true,
            proxy_url: None,
            browser_headers: false,
        };

        let engine = MultiProcessEngine::open_persistent(cfg, "work", &storage_path)
            .expect("open persistent engine");
        assert_eq!(engine.profiles.default_profile_id(), "work");
        assert!(
            engine
                .profiles
                .get_or_open("work")
                .expect("work profile")
                .web_storage
                .is_some()
        );
        assert!(storage_path.exists());
        assert!(sibling_path.exists());
        drop(engine);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
