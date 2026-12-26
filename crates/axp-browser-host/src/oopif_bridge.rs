//! Out-of-process iframe (OOPIF) site routing, origin enforcement, and crash recovery.
//!
//! Routes cross-site child `<iframe>` documents to per-site renderer processes tracked by
//! [`SiteProcessPool`] and [`FrameTree`], keeping cross-origin same-site children in the
//! parent's renderer process (where per-origin agents isolate them).

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::Arc;

#[cfg(unix)]
use axp_browser_net::{CookieJar, PartitionedStorage};
use tokio::sync::Mutex;

use crate::error::HostError;
use crate::frame_tree::{FrameEntry, FrameTree, RectF32};
use crate::oopif_bridge_security::FrameSandboxFlags;
use crate::process_pool::{
    ProcessSlotId, SiteInstanceKey, SiteProcessPool, normalize_site_origin, origin_from_url,
    schemeful_site,
};
use crate::security_policy::ChildProcessSecurityPolicy;
use crate::socket_adapter::SocketPairAdapter;
#[cfg(unix)]
use crate::spawn::{ChildRendererConfig, ChildRendererHandle};

/// Error document rendered into a parent iframe slot when its child site process crashes.
pub const CRASHED_SITE_ERROR_HTML: &str = "<!doctype html><body>Site process crashed</body>";

/// Starting frame ID for host-allocated OOPIF child frames so they stay disjoint from
/// renderer-local main frame IDs.
const FIRST_OOPIF_FRAME_ID: u64 = 1_000_000;

pub(super) fn filter_cross_site_referrer(referrer: &str, target_url: &str) -> String {
    let Ok(ref_url) = url::Url::parse(referrer) else {
        return String::new();
    };
    if !matches!(ref_url.scheme(), "http" | "https") {
        return String::new();
    }
    let is_downgrade = ref_url.scheme() == "https"
        && url::Url::parse(target_url)
            .ok()
            .is_some_and(|t| t.scheme() == "http");
    if is_downgrade {
        return String::new();
    }
    format!("{}/", ref_url.origin().ascii_serialization())
}

/// Routing decision for a child `<iframe>` document relative to its parent document.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OopifRouteDecision {
    /// Same-site (including cross-origin same-site) or opaque: stays in the parent process.
    SameSiteInProcess {
        /// Schemeful site of the parent document.
        top_site: String,
        /// Schemeful site of the child document.
        child_site: String,
    },
    /// Cross-site: must be hosted in a dedicated process slot for `key`.
    CrossSiteOopif {
        /// Schemeful site of the parent document.
        top_site: String,
        /// Schemeful site of the child document.
        child_site: String,
        /// Authoritative site-instance key for the child process.
        key: SiteInstanceKey,
    },
}

/// Metadata for a cross-site child iframe attached via [`OopifProcessPoolBridge`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OopifFrameBinding {
    /// Host frame ID of the parent document hosting the `<iframe>` slot.
    pub parent_frame_id: u64,
    /// Host frame ID of the top-level page owning this frame tree.
    pub top_frame_id: u64,
    /// When `Some(host_fid)`, this frame shares `host_fid`'s `FrameState` and `JsRealmActor`
    /// in the top-level process (used for same-origin `A -> B -> A` grandchildren).
    pub shared_host_frame_id: Option<u64>,
    /// DOM element slot index of the `<iframe>` inside the parent document.
    pub iframe_slot: u32,
    /// Host-allocated OOPIF frame ID registered in [`FrameTree`] and [`SiteProcessPool`].
    pub child_frame_id: u64,
    /// Renderer-local frame ID inside the child site process (`0` in unit-only mode).
    pub remote_frame_id: u64,
    /// Process slot ID in [`SiteProcessPool`] owning this child frame.
    pub slot_id: ProcessSlotId,
    /// Authoritative [`SiteInstanceKey`] for the child site process.
    pub site_key: SiteInstanceKey,
    /// Original `src` attribute URL requested by the parent `<iframe>`.
    pub raw_url: String,
    /// Final resolved URL committed in the child site process.
    pub final_url: String,
    /// Canonical origin string committed in the child site process.
    pub origin: String,
    /// OS PID of the child site renderer process (or synthetic distinct ID in unit-only mode).
    pub renderer_pid: u32,
    /// `true` once the child site process has exited or been killed.
    pub crashed: bool,
}

/// Notification that a crashed child site process requires an error document in its parent slot.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CrashedOopifSlot {
    /// Parent frame ID containing the `<iframe>` slot.
    pub parent_frame_id: u64,
    /// DOM element slot index of the crashed `<iframe>`.
    pub iframe_slot: u32,
    /// Original `src` URL used to address the `<iframe>` slot in the parent.
    pub raw_url: String,
    /// Final URL of the crashed child document.
    pub final_url: String,
    /// Host-allocated OOPIF frame ID that was removed from the pool.
    pub child_frame_id: u64,
    /// PID of the crashed child renderer process.
    pub crashed_pid: u32,
}

#[cfg(unix)]
pub(super) struct LiveSiteProcess {
    pub(super) adapter: SocketPairAdapter,
    pub(super) child: ChildRendererHandle,
}

#[cfg(not(unix))]
pub(super) enum LiveSiteProcess {}

impl LiveSiteProcess {
    pub(super) fn pid(&self) -> u32 {
        #[cfg(unix)]
        {
            self.child.pid()
        }
        #[cfg(not(unix))]
        {
            match *self {}
        }
    }

    pub(super) fn adapter(&self) -> &SocketPairAdapter {
        #[cfg(unix)]
        {
            &self.adapter
        }
        #[cfg(not(unix))]
        {
            match *self {}
        }
    }

    pub(super) fn is_exited(&mut self) -> bool {
        #[cfg(unix)]
        {
            !matches!(self.child.try_exited_status(), Ok(None))
        }
        #[cfg(not(unix))]
        {
            match *self {}
        }
    }
}

pub(super) struct QueuedPortMessage {
    pub(super) sender_slot: ProcessSlotId,
    pub(super) sender_fid: u64,
    pub(super) sender_port_id: u64,
    pub(super) payload_json: String,
    pub(super) transferred_port_ids: Vec<u64>,
    pub(super) transferred_port_peers: Vec<u64>,
}

pub(super) struct BridgeState {
    pub(super) profile_id: String,
    pub(super) pool: SiteProcessPool,
    pub(super) frame_tree: FrameTree,
    pub(super) policy: ChildProcessSecurityPolicy,
    pub(super) processes: HashMap<ProcessSlotId, LiveSiteProcess>,
    pub(super) slot_origins: HashMap<ProcessSlotId, HashSet<String>>,
    pub(super) bindings: HashMap<u64, OopifFrameBinding>,
    pub(super) parent_slot_to_child: HashMap<(u64, u32), u64>,
    pub(super) parent_slots: HashMap<u64, ProcessSlotId>,
    pub(super) parent_adapters: HashMap<u64, SocketPairAdapter>,
    pub(super) parent_origins: HashMap<u64, String>,
    pub(super) parent_urls: HashMap<u64, String>,
    pub(super) parent_pids: HashMap<u64, u32>,
    pub(super) frame_sandbox_flags: HashMap<u64, FrameSandboxFlags>,
    pub(super) port_owners: HashMap<u64, u64>,
    pub(super) port_peers: HashMap<u64, u64>,
    pub(super) port_in_transit: HashSet<u64>,
    pub(super) port_queues: HashMap<u64, VecDeque<QueuedPortMessage>>,
    pub(super) process_queued_counts: HashMap<ProcessSlotId, usize>,
    next_child_frame_id: u64,
    next_synthetic_pid: u32,
}

impl BridgeState {
    fn new(profile_id: String) -> Self {
        Self {
            profile_id,
            pool: SiteProcessPool::new(),
            frame_tree: FrameTree::default(),
            policy: ChildProcessSecurityPolicy::new(),
            processes: HashMap::new(),
            slot_origins: HashMap::new(),
            bindings: HashMap::new(),
            parent_slot_to_child: HashMap::new(),
            parent_slots: HashMap::new(),
            parent_adapters: HashMap::new(),
            parent_origins: HashMap::new(),
            parent_urls: HashMap::new(),
            parent_pids: HashMap::new(),
            frame_sandbox_flags: HashMap::new(),
            port_owners: HashMap::new(),
            port_peers: HashMap::new(),
            port_in_transit: HashSet::new(),
            port_queues: HashMap::new(),
            process_queued_counts: HashMap::new(),
            next_child_frame_id: FIRST_OOPIF_FRAME_ID,
            next_synthetic_pid: 50_000,
        }
    }

    pub(super) fn alloc_child_frame_id(&mut self) -> u64 {
        let id = self.next_child_frame_id;
        self.next_child_frame_id = self.next_child_frame_id.saturating_add(1);
        id
    }

    pub(super) fn alloc_synthetic_pid(&mut self) -> u32 {
        let pid = self.next_synthetic_pid;
        self.next_synthetic_pid = self.next_synthetic_pid.saturating_add(1);
        pid
    }

    fn check_origin_owned(
        &self,
        resource: &str,
        slot_id: ProcessSlotId,
        profile_id: &str,
        origin: &str,
    ) -> Result<(), HostError> {
        let key = self.policy.site_instance(slot_id).ok_or_else(|| {
            HostError::SiteIsolationViolation(format!(
                "unbound renderer process {slot_id} denied {resource} request"
            ))
        })?;
        if key.profile_id != profile_id {
            return Err(HostError::SiteIsolationViolation(format!(
                "process {slot_id} (profile `{}`) denied {resource} request for profile `{profile_id}`",
                key.profile_id
            )));
        }
        let normalized = normalize_site_origin(origin);
        let owned = self
            .slot_origins
            .get(&slot_id)
            .is_some_and(|origins| origins.contains(&normalized));
        if !owned {
            return Err(HostError::SiteIsolationViolation(format!(
                "process {slot_id} (site `{}`) does not own origin `{origin}` for {resource} request",
                key.site_origin
            )));
        }
        Ok(())
    }

    pub(super) fn reclaim_crashed_slot(&mut self, slot_id: ProcessSlotId) -> Vec<CrashedOopifSlot> {
        let dead_proc = self.processes.remove(&slot_id);
        let crashed_pid = dead_proc.as_ref().map_or(0, LiveSiteProcess::pid);
        drop(dead_proc);
        self.slot_origins.remove(&slot_id);
        self.policy.unbind_process(slot_id);
        self.pool.reclaim_slot(slot_id);

        let mut affected = Vec::new();
        for binding in self.bindings.values_mut() {
            if binding.slot_id == slot_id && !binding.crashed {
                binding.crashed = true;
                self.frame_tree.remove(binding.child_frame_id);
                affected.push(CrashedOopifSlot {
                    parent_frame_id: binding.parent_frame_id,
                    iframe_slot: binding.iframe_slot,
                    raw_url: binding.raw_url.clone(),
                    final_url: binding.final_url.clone(),
                    child_frame_id: binding.child_frame_id,
                    crashed_pid: if crashed_pid != 0 {
                        crashed_pid
                    } else {
                        binding.renderer_pid
                    },
                });
            }
        }
        affected
    }
}

/// Host-owned OOPIF bridge coordinating [`SiteProcessPool`], [`FrameTree`],
/// [`ChildProcessSecurityPolicy`], and per-site child renderer processes.
pub struct OopifProcessPoolBridge {
    #[cfg(unix)]
    config: Option<ChildRendererConfig>,
    #[cfg(unix)]
    cookie_jar: Arc<std::sync::Mutex<CookieJar>>,
    #[cfg(unix)]
    web_storage: Option<Arc<PartitionedStorage>>,
    #[cfg(all(unix, feature = "site-replay"))]
    har_replay: Option<Arc<axp_browser_net::HarReplayStore>>,
    #[cfg(all(unix, feature = "site-replay"))]
    user_agent: Option<String>,
    pub(super) state: Mutex<BridgeState>,
}

/// Build the IPC response headers used to render [`CRASHED_SITE_ERROR_HTML`] into `slot`.
pub(crate) fn crashed_doc_headers(slot: &CrashedOopifSlot) -> Vec<(String, String)> {
    vec![
        ("x-axp-kind".to_owned(), "document".to_owned()),
        ("x-axp-url".to_owned(), slot.raw_url.clone()),
        ("x-axp-final-url".to_owned(), slot.final_url.clone()),
        (
            "x-axp-frame-id".to_owned(),
            slot.parent_frame_id.to_string(),
        ),
        ("x-axp-oopif-slot".to_owned(), slot.iframe_slot.to_string()),
        ("x-axp-replace-crashed".to_owned(), "1".to_owned()),
        ("content-type".to_owned(), "text/html".to_owned()),
    ]
}

impl SocketPairAdapter {
    /// Attach a host-owned [`OopifProcessPoolBridge`] to route cross-site child
    /// `<iframe>` documents to dedicated per-site renderer processes.
    #[must_use]
    pub fn with_oopif_bridge(mut self, bridge: Arc<OopifProcessPoolBridge>) -> Self {
        self.oopif_bridge = Some(bridge);
        self
    }

    /// Return the attached [`OopifProcessPoolBridge`], if any.
    #[must_use]
    pub fn oopif_bridge(&self) -> Option<&Arc<OopifProcessPoolBridge>> {
        self.oopif_bridge.as_ref()
    }
}

/// Classify whether a child `<iframe>` document belongs in the parent renderer process
/// or in a dedicated cross-site renderer process.
pub fn classify_child_frame_site(
    profile_id: &str,
    parent_url: &str,
    child_url: &str,
) -> Result<OopifRouteDecision, HostError> {
    let top_site = schemeful_site(parent_url);
    let child_site = schemeful_site(child_url);
    if top_site == "null" || child_site == "null" || top_site == child_site {
        return Ok(OopifRouteDecision::SameSiteInProcess {
            top_site,
            child_site,
        });
    }
    let key = SiteInstanceKey::from_url(profile_id, child_url)?;
    Ok(OopifRouteDecision::CrossSiteOopif {
        top_site,
        child_site,
        key,
    })
}

fn default_rect() -> RectF32 {
    RectF32 {
        x: 0.0,
        y: 0.0,
        width: 300.0,
        height: 150.0,
    }
}

pub(super) fn build_frame_entry(
    tab_id: u64,
    parent_frame_id: Option<u64>,
    renderer_pid: u32,
    origin_id: u64,
) -> FrameEntry {
    FrameEntry {
        tab_id,
        parent_frame_id,
        renderer_pid,
        origin_id,
        document_epoch: 1,
        surface_id: None,
        parent_clip_rect: default_rect(),
        transform_2d: [1.0, 0.0, 0.0, 1.0, 0.0, 0.0],
        z_order: 0,
        visible: true,
    }
}

impl OopifProcessPoolBridge {
    pub(super) fn has_spawn_config(&self) -> bool {
        #[cfg(unix)]
        {
            self.config.is_some()
        }
        #[cfg(not(unix))]
        {
            false
        }
    }

    #[cfg(unix)]
    pub(super) fn config_clone(&self) -> Option<ChildRendererConfig> {
        self.config.clone()
    }

    #[cfg(unix)]
    pub(super) fn cookie_jar_clone(&self) -> Arc<std::sync::Mutex<CookieJar>> {
        Arc::clone(&self.cookie_jar)
    }

    #[cfg(unix)]
    pub(super) fn web_storage_clone(&self) -> Option<Arc<PartitionedStorage>> {
        self.web_storage.clone()
    }

    #[cfg(all(unix, feature = "site-replay"))]
    pub(super) fn har_replay_clone(&self) -> Option<Arc<axp_browser_net::HarReplayStore>> {
        self.har_replay.clone()
    }

    #[cfg(all(unix, feature = "site-replay"))]
    pub(super) fn user_agent_clone(&self) -> Option<String> {
        self.user_agent.clone()
    }

    /// Attach an offline [`axp_browser_net::HarReplayStore`] to every spawned OOPIF site process.
    #[cfg(all(unix, feature = "site-replay"))]
    #[must_use]
    pub fn with_har_replay(mut self, store: Arc<axp_browser_net::HarReplayStore>) -> Self {
        self.har_replay = Some(store);
        self
    }

    /// Override the default `User-Agent` header on every spawned OOPIF site process.
    #[cfg(all(unix, feature = "site-replay"))]
    #[must_use]
    pub fn with_user_agent(mut self, user_agent: impl Into<String>) -> Self {
        self.user_agent = Some(user_agent.into());
        self
    }

    /// Create a bridge that spawns real sandboxed/unsandboxed renderer child processes
    /// for cross-site iframes using `config`.
    #[cfg(unix)]
    #[must_use]
    pub fn new(
        profile_id: impl Into<String>,
        config: ChildRendererConfig,
        cookie_jar: Arc<std::sync::Mutex<CookieJar>>,
        web_storage: Option<Arc<PartitionedStorage>>,
    ) -> Self {
        Self {
            config: Some(config),
            cookie_jar,
            web_storage,
            #[cfg(feature = "site-replay")]
            har_replay: None,
            #[cfg(feature = "site-replay")]
            user_agent: None,
            state: Mutex::new(BridgeState::new(profile_id.into())),
        }
    }

    /// Create an in-memory bridge (no subprocess spawning) for unit-testing pool,
    /// `FrameTree`, and origin-ownership invariants.
    #[must_use]
    pub fn in_memory(profile_id: impl Into<String>) -> Self {
        Self {
            #[cfg(unix)]
            config: None,
            #[cfg(unix)]
            cookie_jar: Arc::new(std::sync::Mutex::new(CookieJar::new())),
            #[cfg(unix)]
            web_storage: None,
            #[cfg(all(unix, feature = "site-replay"))]
            har_replay: None,
            #[cfg(all(unix, feature = "site-replay"))]
            user_agent: None,
            state: Mutex::new(BridgeState::new(profile_id.into())),
        }
    }

    /// Record host-authoritative iframe sandbox navigation permissions for `frame_id`.
    pub async fn set_frame_sandbox(
        &self,
        frame_id: u64,
        sandboxed: bool,
        allow_top_navigation: bool,
    ) {
        self.state.lock().await.frame_sandbox_flags.insert(
            frame_id,
            FrameSandboxFlags {
                sandboxed,
                allow_top_navigation,
            },
        );
    }

    /// Ensure the parent main frame is registered in the host [`FrameTree`] and [`SiteProcessPool`].
    pub async fn register_parent_frame(
        &self,
        tab_id: u64,
        parent_frame_id: u64,
        parent_url: &str,
        parent_pid: u32,
    ) -> Result<ProcessSlotId, HostError> {
        let mut state = self.state.lock().await;
        let key = SiteInstanceKey::from_url(&state.profile_id, parent_url)?;
        let slot_id = state.pool.allocate_or_reuse(key.clone())?;
        if state.policy.site_instance(slot_id) != Some(&key) {
            state.policy.bind_process(slot_id, key);
        }
        let origin = origin_from_url(parent_url);
        state
            .slot_origins
            .entry(slot_id)
            .or_default()
            .insert(origin.clone());
        let _ = state.policy.bind_frame(slot_id, parent_frame_id);
        state.parent_slots.insert(parent_frame_id, slot_id);
        state.parent_origins.insert(parent_frame_id, origin);
        state
            .parent_urls
            .insert(parent_frame_id, parent_url.to_owned());
        state.parent_pids.insert(parent_frame_id, parent_pid);
        if state.frame_tree.get(parent_frame_id).is_none() {
            state.frame_tree.upsert(
                parent_frame_id,
                build_frame_entry(tab_id, None, parent_pid, slot_id.as_u64()),
            );
        }
        Ok(slot_id)
    }

    /// Route a child `<iframe>` document strictly by `(parent_frame_id, iframe_slot)`.
    ///
    /// Returns `Ok(None)` for same-site (including cross-origin same-site) or opaque
    /// documents so they stay inside the parent renderer process. Returns `Ok(Some(binding))`
    /// when the child is cross-site and has been attached to a per-site process slot.
    #[allow(clippy::too_many_arguments)]
    pub async fn route_and_commit_child(
        &self,
        tab_id: u64,
        parent_frame_id: u64,
        iframe_slot: u32,
        iframe_size: Option<(u32, u32)>,
        parent_url: &str,
        raw_url: &str,
        final_url: &str,
        html: &str,
    ) -> Result<Option<OopifFrameBinding>, HostError> {
        self.route_and_commit_child_inner(
            tab_id,
            parent_frame_id,
            iframe_slot,
            iframe_size,
            parent_url,
            raw_url,
            final_url,
            html,
            None,
        )
        .await
    }

    /// Route and commit a cross-site child, pushing its lightweight placeholder into the
    /// parent renderer before delivering any initial cross-process messages from the child.
    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn route_and_commit_child_with_placeholder(
        &self,
        tab_id: u64,
        parent_frame_id: u64,
        iframe_slot: u32,
        iframe_size: Option<(u32, u32)>,
        parent_url: &str,
        raw_url: &str,
        final_url: &str,
        html: &str,
        placeholder_item: &crate::socket_adapter::FetchedSubresource,
    ) -> Result<Option<OopifFrameBinding>, HostError> {
        self.route_and_commit_child_inner(
            tab_id,
            parent_frame_id,
            iframe_slot,
            iframe_size,
            parent_url,
            raw_url,
            final_url,
            html,
            Some(placeholder_item),
        )
        .await
    }

    /// Enforce that `slot_id` owns `origin` in `profile_id` before allowing a storage request.
    pub async fn check_storage_origin(
        &self,
        slot_id: ProcessSlotId,
        profile_id: &str,
        origin: &str,
    ) -> Result<(), HostError> {
        self.state
            .lock()
            .await
            .check_origin_owned("storage", slot_id, profile_id, origin)
    }

    /// Enforce that `slot_id` owns `origin` in `profile_id` before allowing a cookie request.
    pub async fn check_cookie_origin(
        &self,
        slot_id: ProcessSlotId,
        profile_id: &str,
        origin: &str,
    ) -> Result<(), HostError> {
        self.state
            .lock()
            .await
            .check_origin_owned("cookie", slot_id, profile_id, origin)
    }

    /// Enforce that `slot_id` owns `origin` in `profile_id` before allowing a fetch request.
    pub async fn check_fetch_origin(
        &self,
        slot_id: ProcessSlotId,
        profile_id: &str,
        origin: &str,
    ) -> Result<(), HostError> {
        self.state
            .lock()
            .await
            .check_origin_owned("fetch", slot_id, profile_id, origin)
    }

    /// Poll all live child site processes for `parent_frame_id`, reclaiming any exited or
    /// crashed slots from [`SiteProcessPool`] and returning the slots that need an error doc.
    pub async fn reap_crashed_children(&self, parent_frame_id: u64) -> Vec<CrashedOopifSlot> {
        let mut state = self.state.lock().await;
        let candidate_slots: HashSet<ProcessSlotId> = state
            .bindings
            .values()
            .filter(|b| b.parent_frame_id == parent_frame_id && !b.crashed)
            .map(|b| b.slot_id)
            .collect();
        let mut dead_slots = Vec::new();
        for slot_id in candidate_slots {
            let is_dead = state
                .processes
                .get_mut(&slot_id)
                .is_some_and(LiveSiteProcess::is_exited);
            if is_dead {
                dead_slots.push(slot_id);
            }
        }
        let mut crashed = Vec::new();
        for slot_id in dead_slots {
            crashed.extend(state.reclaim_crashed_slot(slot_id));
        }
        crashed
    }

    /// Return all OOPIF frame bindings attached under `parent_frame_id`.
    pub async fn child_bindings_for_parent(&self, parent_frame_id: u64) -> Vec<OopifFrameBinding> {
        self.state
            .lock()
            .await
            .bindings
            .values()
            .filter(|b| b.parent_frame_id == parent_frame_id)
            .cloned()
            .collect()
    }

    /// Look up the [`ProcessSlotId`] currently hosting OOPIF `child_frame_id`.
    pub async fn slot_for_oopif_frame(&self, child_frame_id: u64) -> Option<ProcessSlotId> {
        self.state
            .lock()
            .await
            .pool
            .slot_for_oopif_frame(child_frame_id)
    }

    /// Return the number of active slots tracked by [`SiteProcessPool`].
    pub async fn active_slot_count(&self) -> usize {
        self.state.lock().await.pool.slot_count()
    }

    /// Terminate all spawned child site renderer processes and clear pool state.
    pub async fn terminate_all(&self) {
        let procs: Vec<LiveSiteProcess> = {
            let mut state = self.state.lock().await;
            state.slot_origins.clear();
            state.bindings.clear();
            state.parent_slot_to_child.clear();
            state.parent_slots.clear();
            state.parent_adapters.clear();
            state.parent_origins.clear();
            state.parent_urls.clear();
            state.parent_pids.clear();
            state.frame_sandbox_flags.clear();
            state.port_owners.clear();
            state.port_peers.clear();
            state.port_in_transit.clear();
            state.port_queues.clear();
            state.process_queued_counts.clear();
            state.pool = SiteProcessPool::new();
            state.frame_tree = FrameTree::default();
            state.policy = ChildProcessSecurityPolicy::new();
            state.processes.drain().map(|(_, p)| p).collect()
        };
        drop(procs);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classify_distinguishes_same_site_and_cross_site() {
        let same_site = classify_child_frame_site(
            "default",
            "https://a.example.com/top",
            "https://b.example.com/child",
        )
        .expect("classify");
        assert!(matches!(
            same_site,
            OopifRouteDecision::SameSiteInProcess { .. }
        ));

        let cross_site = classify_child_frame_site(
            "default",
            "http://127.0.0.1:4000/top",
            "http://localhost:4001/child",
        )
        .expect("classify");
        assert!(matches!(
            cross_site,
            OopifRouteDecision::CrossSiteOopif { .. }
        ));
    }

    #[tokio::test]
    async fn same_site_stays_in_parent_cross_site_attaches_oopif_and_refuses_forged_origin() {
        let bridge = OopifProcessPoolBridge::in_memory("p1");
        let parent_slot = bridge
            .register_parent_frame(1, 10, "https://app.example.com/top", 1001)
            .await
            .expect("register parent");

        // Cross-origin but same-site stays in parent process (returns None).
        let same_site = bridge
            .route_and_commit_child(
                1,
                10,
                1,
                Some((300, 150)),
                "https://app.example.com/top",
                "https://cdn.example.com/frame",
                "https://cdn.example.com/frame",
                "<!doctype html><body>same-site</body>",
            )
            .await
            .expect("same-site route");
        assert!(same_site.is_none());
        assert_eq!(bridge.active_slot_count().await, 1);

        // Cross-site attaches a distinct OOPIF slot in SiteProcessPool and FrameTree.
        let binding = bridge
            .route_and_commit_child(
                1,
                10,
                2,
                Some((320, 240)),
                "https://app.example.com/top",
                "https://other.test/frame",
                "https://other.test/frame",
                "<!doctype html><body>cross-site</body>",
            )
            .await
            .expect("cross-site route")
            .expect("expected OOPIF binding");
        assert_ne!(binding.slot_id, parent_slot);
        assert_ne!(binding.renderer_pid, 1001);
        assert_eq!(
            bridge.slot_for_oopif_frame(binding.child_frame_id).await,
            Some(binding.slot_id)
        );
        assert_eq!(bridge.active_slot_count().await, 2);

        // Host enforces origin ownership for storage, cookies, and fetches.
        assert!(
            bridge
                .check_storage_origin(binding.slot_id, "p1", "https://other.test")
                .await
                .is_ok()
        );
        assert!(matches!(
            bridge
                .check_storage_origin(binding.slot_id, "p1", "https://app.example.com")
                .await,
            Err(HostError::SiteIsolationViolation(_))
        ));
        assert!(matches!(
            bridge
                .check_cookie_origin(binding.slot_id, "p1", "https://evil.test")
                .await,
            Err(HostError::SiteIsolationViolation(_))
        ));
        assert!(matches!(
            bridge
                .check_fetch_origin(parent_slot, "p1", "https://other.test")
                .await,
            Err(HostError::SiteIsolationViolation(_))
        ));
        assert!(matches!(
            bridge
                .check_storage_origin(binding.slot_id, "other-profile", "https://other.test")
                .await,
            Err(HostError::SiteIsolationViolation(_))
        ));
    }
}
