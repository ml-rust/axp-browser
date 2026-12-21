//! Shared state and `OpaqueRef` hex helpers for the AXP browser host server.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex as StdMutex};

use axp_browser_net::{TransferBroker, TransferLimits};
use axp_browser_proto::{
    DiscardBlockers, OPAQUE_REF_BYTES, OpaqueRef, OpaqueRefPayload, SessionKey, TabLifecycleState,
};
use axp_browser_sandbox::SandboxReport;
use axp_core::HostStateStore;
use tokio::sync::Mutex;
use zeroize::Zeroize;

use crate::activation::UserActivationState;
use crate::adapter::EngineAdapter;
use crate::cache::ObservationCache;
use crate::control::{ControlArbiter, InFlightGuard, InFlightOp, TabInFlightTracker};
use crate::error::HostError;
use crate::frame_tree::{FrameEntry, FrameTree, RectF32};
use crate::oopif::OpenerRegistry;
use crate::process_pool::{
    CoopCoepGroup, ProcessSwapOutcome, SiteInstanceKey, SiteProcessPool, origin_from_url,
};
use crate::profile_registry::{ProfileRegistry, create_dir_0700, default_transfer_root};
use crate::receipts::ReceiptLedger;
use crate::security_policy::ChildProcessSecurityPolicy;
use crate::server::subsystems::HostSubsystems;

const HEX_DIGITS: &[u8; 16] = b"0123456789abcdef";
const SURFACE_TOKEN_BYTES: usize = 32;

/// Mutable server-side record for a single open browser tab.
#[derive(Debug, Clone)]
pub struct TabRecord {
    /// Host-assigned tab identifier.
    pub tab_id: u64,
    /// Immutable profile identifier owning this tab.
    pub profile_id: String,
    /// Root frame identifier reported by the engine adapter.
    pub root_frame_id: u64,
    /// Active origin identifier for the root frame.
    pub origin_id: u64,
    /// Active document epoch for the root frame.
    pub document_epoch: u64,
    /// Current committed URL string.
    pub url: String,
    /// Last observed or mutated renderer sequence counter.
    pub mutation_seq: u64,
    /// Last observed projection patch cursor.
    pub cursor: u64,
    /// Monotonic viewport geometry revision for capture barriers.
    pub viewport_rev: u64,
    /// Per-tab human/agent control arbiter.
    pub arbiter: ControlArbiter,
    /// Per-tab tracker for in-flight agent dispatches awaiting IPC completion.
    pub in_flight: Arc<StdMutex<TabInFlightTracker>>,
    /// Ephemeral CSPRNG token bound to the currently attached visual surface, if any.
    pub surface_token: Option<String>,
    /// Current tab lifecycle state governing sleep and hibernation.
    pub lifecycle_state: TabLifecycleState,
    /// Active discard blockers preventing automatic sleep or hibernation.
    pub discard_blockers: DiscardBlockers,
}

/// Lock-friendly read-only snapshot of a tab exported to `BrowserStateProvider`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TabSnapshot {
    /// Host-assigned tab identifier.
    pub tab_id: u64,
    /// Immutable profile identifier owning this tab.
    pub profile_id: String,
    /// Root frame identifier.
    pub root_frame_id: u64,
    /// Active origin identifier.
    pub origin_id: u64,
    /// Active document epoch.
    pub document_epoch: u64,
    /// Current committed URL string.
    pub url: String,
    /// Last known mutation sequence.
    pub mutation_seq: u64,
    /// Last known projection patch cursor.
    pub cursor: u64,
    /// Active control generation.
    pub control_generation: u64,
    /// Last published state revision for this tab.
    pub revision: u64,
    /// Current tab lifecycle state.
    pub lifecycle_state: TabLifecycleState,
    /// Active discard blockers.
    pub discard_blockers: DiscardBlockers,
}

impl TabSnapshot {
    fn from_record(record: &TabRecord, revision: u64) -> Self {
        Self {
            tab_id: record.tab_id,
            profile_id: record.profile_id.clone(),
            root_frame_id: record.root_frame_id,
            origin_id: record.origin_id,
            document_epoch: record.document_epoch,
            url: record.url.clone(),
            mutation_seq: record.mutation_seq,
            cursor: record.cursor,
            control_generation: record.arbiter.control_generation(),
            revision,
            lifecycle_state: record.lifecycle_state,
            discard_blockers: record.discard_blockers,
        }
    }
}

/// Validate a browser profile identifier (`[a-z0-9_-]{1,64}`).
pub fn validate_profile_id(profile: &str) -> Result<(), HostError> {
    if profile.is_empty() || profile.len() > 64 {
        return Err(HostError::InvalidParams(format!(
            "invalid profile id `{profile}`: must be 1..=64 bytes matching [a-z0-9_-]"
        )));
    }
    if !profile
        .bytes()
        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_' || b == b'-')
    {
        return Err(HostError::InvalidParams(format!(
            "invalid profile id `{profile}`: must contain only ASCII lowercase letters, digits, '_', or '-'"
        )));
    }
    Ok(())
}

/// Optional host wiring overrides for [`BrowserServerState::with_options`].
pub struct BrowserServerOptions {
    /// Optional durable action receipt ledger. Defaults to an in-memory ledger.
    pub receipts: Option<Arc<ReceiptLedger>>,
    /// Optional directory root for staged downloads and uploads. Defaults to a temp directory.
    pub transfer_root: Option<PathBuf>,
    /// Default profile identifier validated against `[a-z0-9_-]{1,64}`. Defaults to `"default"`.
    pub default_profile_id: String,
    /// Optional shared [`ProfileRegistry`] for multi-profile container resolution.
    pub profile_registry: Option<Arc<ProfileRegistry>>,
    /// Optional renderer [`SandboxReport`] surfaced under `browser://tabs/{tab_id}/metrics`.
    pub sandbox_report: Option<SandboxReport>,
    /// Enforce fail-closed [`crate::AgentGrantBroker`] checks on agent provider handlers.
    pub enforce_agent_grants: bool,
}

impl Default for BrowserServerOptions {
    fn default() -> Self {
        Self {
            receipts: None,
            transfer_root: None,
            default_profile_id: "default".to_owned(),
            profile_registry: None,
            sandbox_report: None,
            enforce_agent_grants: false,
        }
    }
}

impl BrowserServerOptions {
    /// Construct production server options with fail-closed agent grant enforcement enabled.
    #[must_use]
    pub fn production() -> Self {
        Self {
            enforce_agent_grants: true,
            ..Self::default()
        }
    }
}

impl std::fmt::Debug for BrowserServerOptions {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BrowserServerOptions")
            .field("has_receipts", &self.receipts.is_some())
            .field("transfer_root", &self.transfer_root)
            .field("default_profile_id", &self.default_profile_id)
            .field("has_profile_registry", &self.profile_registry.is_some())
            .field("has_sandbox_report", &self.sandbox_report.is_some())
            .field("enforce_agent_grants", &self.enforce_agent_grants)
            .finish()
    }
}

/// Shared state owned by the in-process `browser.*` AXP provider and state provider.
pub struct BrowserServerState<A: EngineAdapter + 'static> {
    adapter: Arc<A>,
    receipts: Arc<ReceiptLedger>,
    default_profile_id: String,
    profile_registry: Option<Arc<ProfileRegistry>>,
    sandbox_report: Option<SandboxReport>,
    transfer_broker: Arc<Mutex<TransferBroker>>,
    upload_root: PathBuf,
    activation: StdMutex<UserActivationState>,
    observation_cache: StdMutex<ObservationCache>,
    pub(super) frame_tree: StdMutex<FrameTree>,
    openers: StdMutex<OpenerRegistry>,
    process_pool: StdMutex<SiteProcessPool>,
    pub(super) security_policy: StdMutex<ChildProcessSecurityPolicy>,
    subsystems: Arc<HostSubsystems>,
    session_key: SessionKey,
    session_id: u64,
    tabs: Mutex<HashMap<u64, TabRecord>>,
    snapshots: StdMutex<HashMap<u64, TabSnapshot>>,
    next_tab_id: AtomicU64,
    rev: AtomicU64,
    state_store: StdMutex<Option<HostStateStore>>,
    pub(super) approved_uploads: StdMutex<crate::server::approved_uploads::ApprovedUploadStore>,
}

impl<A: EngineAdapter + 'static> BrowserServerState<A> {
    /// Create server state backed by `adapter` with a freshly generated CSPRNG `SessionKey`
    /// and an in-memory `redb` receipt ledger.
    ///
    /// Uses fixed `session_id = 1` (single-session host scope) until per-AXP-session key
    /// isolation lands.
    pub fn new(adapter: Arc<A>) -> Result<Self, HostError> {
        Self::with_options(adapter, BrowserServerOptions::default())
    }

    /// Create server state backed by `adapter` and a caller-supplied durable [`ReceiptLedger`].
    pub fn with_receipt_ledger(
        adapter: Arc<A>,
        receipts: Arc<ReceiptLedger>,
    ) -> Result<Self, HostError> {
        Self::with_options(
            adapter,
            BrowserServerOptions {
                receipts: Some(receipts),
                ..BrowserServerOptions::default()
            },
        )
    }

    /// Create server state backed by `adapter` and explicit [`BrowserServerOptions`].
    pub fn with_options(adapter: Arc<A>, options: BrowserServerOptions) -> Result<Self, HostError> {
        validate_profile_id(&options.default_profile_id)?;
        let receipts = match options.receipts {
            Some(ledger) => ledger,
            None => Arc::new(ReceiptLedger::in_memory()?),
        };
        let mut key_bytes = [0u8; 32];
        if let Err(err) = getrandom::fill(&mut key_bytes) {
            key_bytes.zeroize();
            return Err(HostError::Entropy(err.to_string()));
        }
        let session_key = SessionKey::from_bytes(key_bytes);
        key_bytes.zeroize();
        let transfer_dir = match options.transfer_root {
            Some(root) => {
                create_dir_0700(&root)?;
                root
            }
            None => default_transfer_root()?,
        };
        let upload_root = transfer_dir.join("uploads");
        create_dir_0700(&upload_root)?;
        let transfer_broker = TransferBroker::new(transfer_dir, TransferLimits::default())
            .map_err(|err| HostError::Storage(err.to_string()))?;
        let subsystems = Arc::new(HostSubsystems::new(&options.default_profile_id)?);
        subsystems.set_enforce_agent_grants(options.enforce_agent_grants);
        Ok(Self {
            adapter,
            receipts,
            default_profile_id: options.default_profile_id,
            profile_registry: options.profile_registry,
            sandbox_report: options.sandbox_report,
            transfer_broker: Arc::new(Mutex::new(transfer_broker)),
            upload_root,
            activation: StdMutex::new(UserActivationState::new()),
            observation_cache: StdMutex::new(ObservationCache::new()),
            frame_tree: StdMutex::new(FrameTree::default()),
            openers: StdMutex::new(OpenerRegistry::new()),
            process_pool: StdMutex::new(SiteProcessPool::new()),
            security_policy: StdMutex::new(ChildProcessSecurityPolicy::new()),
            subsystems,
            session_key,
            session_id: 1,
            tabs: Mutex::new(HashMap::new()),
            snapshots: StdMutex::new(HashMap::new()),
            next_tab_id: AtomicU64::new(1),
            rev: AtomicU64::new(1),
            state_store: StdMutex::new(None),
            approved_uploads: StdMutex::new(
                crate::server::approved_uploads::ApprovedUploadStore::default(),
            ),
        })
    }

    /// Return the validated default profile identifier bound to this server state.
    #[must_use]
    pub fn default_profile_id(&self) -> &str {
        &self.default_profile_id
    }

    /// Borrow the optional shared [`ProfileRegistry`], if configured.
    #[must_use]
    pub fn profile_registry(&self) -> Option<&Arc<ProfileRegistry>> {
        self.profile_registry.as_ref()
    }

    /// Borrow the optional renderer [`SandboxReport`], if configured.
    #[must_use]
    pub fn sandbox_report(&self) -> Option<&SandboxReport> {
        self.sandbox_report.as_ref()
    }

    /// Borrow the aggregated [`HostSubsystems`] container attached to this server state.
    #[must_use]
    pub fn subsystems(&self) -> &Arc<HostSubsystems> {
        &self.subsystems
    }

    /// Borrow the durable action receipt ledger.
    #[must_use]
    pub fn receipts(&self) -> &ReceiptLedger {
        &self.receipts
    }

    /// Resolve the isolated [`ReceiptLedger`] for `profile_id`.
    ///
    /// When a [`ProfileRegistry`] is configured, delegates to `get_or_open(profile_id)` so
    /// disposable and non-default profiles never write into the default profile's ledger.
    pub fn receipts_for_profile(&self, profile_id: &str) -> Result<Arc<ReceiptLedger>, HostError> {
        match &self.profile_registry {
            Some(registry) => Ok(Arc::clone(&registry.get_or_open(profile_id)?.receipts)),
            None => Ok(Arc::clone(&self.receipts)),
        }
    }

    /// Resolve the isolated [`TransferBroker`] and upload root directory for `profile_id`.
    ///
    /// When a [`ProfileRegistry`] is configured, delegates to `get_or_open(profile_id)` so
    /// disposable and non-default profiles never write into the default profile's transfer root.
    pub fn transfer_for_profile(
        &self,
        profile_id: &str,
    ) -> Result<(Arc<Mutex<TransferBroker>>, PathBuf), HostError> {
        match &self.profile_registry {
            Some(registry) => {
                let ctx = registry.get_or_open(profile_id)?;
                Ok((Arc::clone(&ctx.transfer_broker), ctx.upload_root.clone()))
            }
            None => Ok((Arc::clone(&self.transfer_broker), self.upload_root.clone())),
        }
    }

    /// Override the host-allowlisted upload root directory (created with mode `0o700` on Unix).
    pub fn with_upload_root(mut self, upload_root: PathBuf) -> Result<Self, HostError> {
        create_dir_0700(&upload_root)?;
        self.upload_root = upload_root;
        Ok(self)
    }

    /// Return the host-allowlisted upload root directory for `browser.transfer` `check_upload`.
    #[must_use]
    pub fn upload_root(&self) -> &Path {
        &self.upload_root
    }

    /// Borrow the async-guarded [`TransferBroker`] for `browser.transfer`.
    #[must_use]
    pub fn transfer_broker(&self) -> &Mutex<TransferBroker> {
        &self.transfer_broker
    }

    /// Borrow the host-owned [`UserActivationState`] table.
    #[must_use]
    pub fn activation(&self) -> &StdMutex<UserActivationState> {
        &self.activation
    }

    /// Borrow the host-owned [`ObservationCache`].
    #[must_use]
    pub fn observation_cache(&self) -> &StdMutex<ObservationCache> {
        &self.observation_cache
    }

    /// Borrow the host-owned [`SiteProcessPool`].
    #[must_use]
    pub fn process_pool(&self) -> &StdMutex<SiteProcessPool> {
        &self.process_pool
    }

    /// Borrow the host-owned [`ChildProcessSecurityPolicy`].
    #[must_use]
    pub fn security_policy(&self) -> &StdMutex<ChildProcessSecurityPolicy> {
        &self.security_policy
    }

    /// Bind or swap `tab_id` and `root_frame_id` into [`SiteProcessPool`] and
    /// [`ChildProcessSecurityPolicy`] for `(profile_id, origin(url))`.
    pub fn bind_tab_site_isolation(
        &self,
        tab_id: u64,
        profile_id: &str,
        root_frame_id: u64,
        origin_id: u64,
        document_epoch: u64,
        url: &str,
    ) -> Result<ProcessSwapOutcome, HostError> {
        let key = SiteInstanceKey::new(profile_id, origin_from_url(url), CoopCoepGroup::Default)?;
        let mut frame_tree = self
            .frame_tree
            .lock()
            .map_err(|_| HostError::Server("frame_tree lock poisoned".to_owned()))?;
        let mut openers = self
            .openers
            .lock()
            .map_err(|_| HostError::Server("openers lock poisoned".to_owned()))?;
        let mut pool = self
            .process_pool
            .lock()
            .map_err(|_| HostError::Server("process_pool lock poisoned".to_owned()))?;
        let mut policy = self
            .security_policy
            .lock()
            .map_err(|_| HostError::Server("security_policy lock poisoned".to_owned()))?;

        frame_tree.upsert(
            root_frame_id,
            FrameEntry {
                tab_id,
                parent_frame_id: None,
                renderer_pid: std::process::id(),
                origin_id,
                document_epoch,
                surface_id: None,
                parent_clip_rect: RectF32 {
                    x: 0.0,
                    y: 0.0,
                    width: 1280.0,
                    height: 720.0,
                },
                transform_2d: [1.0, 0.0, 0.0, 1.0, 0.0, 0.0],
                z_order: 0,
                visible: true,
            },
        );

        let outcome = pool.navigate_tab(
            tab_id,
            root_frame_id,
            key.clone(),
            &mut frame_tree,
            &mut openers,
        )?;

        if policy.site_instance(outcome.active_slot) != Some(&key) {
            policy.bind_process(outcome.active_slot, key);
        }
        if outcome.swapped
            && let Some(prev_slot) = outcome.previous_slot
        {
            if policy.frame_owner(root_frame_id) == Some(prev_slot) {
                policy.rebind_frame(prev_slot, outcome.active_slot, root_frame_id)?;
            } else {
                policy.bind_frame(outcome.active_slot, root_frame_id)?;
            }
            if pool.key_for_slot(prev_slot).is_none() {
                policy.unbind_process(prev_slot);
            }
        } else {
            policy.bind_frame(outcome.active_slot, root_frame_id)?;
        }

        Ok(outcome)
    }

    /// Check that `tab_id` has an active process slot in [`SiteProcessPool`] that owns `frame_id`
    /// in [`ChildProcessSecurityPolicy`].
    pub fn check_tab_frame_isolation(&self, tab_id: u64, frame_id: u64) -> Result<(), HostError> {
        let pool = self
            .process_pool
            .lock()
            .map_err(|_| HostError::Server("process_pool lock poisoned".to_owned()))?;
        let policy = self
            .security_policy
            .lock()
            .map_err(|_| HostError::Server("security_policy lock poisoned".to_owned()))?;
        let slot = pool.slot_for_tab(tab_id).ok_or_else(|| {
            HostError::SiteIsolationViolation(format!(
                "tab {tab_id} has no bound process slot for frame {frame_id}"
            ))
        })?;
        policy.check_frame_access(slot, frame_id)
    }

    /// Detach `tab_id` and `root_frame_id` from [`SiteProcessPool`] and
    /// [`ChildProcessSecurityPolicy`], reclaiming unused process slots.
    pub fn detach_tab_site_isolation(&self, tab_id: u64, root_frame_id: u64) {
        let Ok(mut frame_tree) = self.frame_tree.lock() else {
            return;
        };
        let Ok(mut openers) = self.openers.lock() else {
            return;
        };
        let Ok(mut pool) = self.process_pool.lock() else {
            return;
        };
        let Ok(mut policy) = self.security_policy.lock() else {
            return;
        };
        frame_tree.remove(root_frame_id);
        openers.remove(tab_id);
        let released = pool.release_tab(tab_id);
        policy.unbind_frame(root_frame_id);
        if let Some(prev_slot) = released
            && pool.key_for_slot(prev_slot).is_none()
        {
            policy.unbind_process(prev_slot);
        }
    }

    /// Attach a [`HostStateStore`] so tab updates emit `state.subscribe` notifications.
    pub fn set_state_store(&self, store: HostStateStore) {
        if let Ok(mut guard) = self.state_store.lock() {
            *guard = Some(store);
        }
    }

    /// Return a reference to the backing `EngineAdapter`.
    #[must_use]
    pub fn adapter(&self) -> &A {
        &self.adapter
    }

    /// Return the server session identifier sealed into `OpaqueRef` handles.
    #[must_use]
    pub const fn session_id(&self) -> u64 {
        self.session_id
    }

    /// Borrow the ephemeral per-server HMAC signing key.
    #[must_use]
    pub const fn session_key(&self) -> &SessionKey {
        &self.session_key
    }

    /// Allocate the next unique tab identifier.
    #[must_use]
    pub fn alloc_tab_id(&self) -> u64 {
        self.next_tab_id.fetch_add(1, Ordering::Relaxed)
    }

    /// Allocate the next monotonic state revision number.
    #[must_use]
    pub fn next_rev(&self) -> u64 {
        self.rev.fetch_add(1, Ordering::Relaxed)
    }

    /// Seal a node identity into a lowercase hex-encoded `OpaqueRef` string.
    pub fn seal_ref(
        &self,
        tab_id: u64,
        frame_id: u64,
        origin_id: u64,
        document_epoch: u64,
        slot_index: u32,
        slot_generation: u32,
    ) -> Result<String, HostError> {
        let payload = OpaqueRefPayload {
            session_id: self.session_id,
            tab_id,
            frame_id,
            origin_id,
            document_epoch,
            slot_index,
            slot_generation,
        };
        let sealed = OpaqueRef::seal(payload, &self.session_key)
            .map_err(|err| HostError::Protocol(err.to_string()))?;
        Ok(encode_hex(sealed.as_bytes()))
    }

    /// Insert or update a tab record and emit `summary` and `rev` notifications.
    pub async fn upsert_tab(&self, record: TabRecord) {
        let tab_id = record.tab_id;
        let revision = self.next_rev();
        let snapshot = TabSnapshot::from_record(&record, revision);
        {
            let mut tabs = self.tabs.lock().await;
            tabs.insert(tab_id, record);
        }
        if let Ok(mut snaps) = self.snapshots.lock() {
            snaps.insert(tab_id, snapshot);
        }
        self.notify_tab_changed(tab_id, revision);
    }

    /// Mutate an existing tab record under the tab lock, refresh its snapshot, and emit events.
    pub async fn mutate_tab<F, R>(&self, tab_id: u64, f: F) -> Result<R, HostError>
    where
        F: FnOnce(&mut TabRecord) -> R,
    {
        let revision = self.next_rev();
        let (result, snapshot) = {
            let mut tabs = self.tabs.lock().await;
            let tab = tabs.get_mut(&tab_id).ok_or(HostError::UnknownTab(tab_id))?;
            let result = f(tab);
            let snapshot = TabSnapshot::from_record(tab, revision);
            (result, snapshot)
        };
        if let Ok(mut snaps) = self.snapshots.lock() {
            snaps.insert(tab_id, snapshot);
        }
        self.notify_tab_changed(tab_id, revision);
        Ok(result)
    }

    /// Return a cloned `TabRecord` for `tab_id`.
    pub async fn get_tab(&self, tab_id: u64) -> Result<TabRecord, HostError> {
        self.tabs
            .lock()
            .await
            .get(&tab_id)
            .cloned()
            .ok_or(HostError::UnknownTab(tab_id))
    }

    /// Check agent dispatch under the `tabs` lock and register `op` in `in_flight` before any IPC
    /// `.await`.
    pub async fn try_begin_agent_dispatch(
        &self,
        tab_id: u64,
        expected_gen: Option<u64>,
        mut op: InFlightOp,
    ) -> Result<(TabRecord, u64, InFlightGuard), HostError> {
        let tabs = self.tabs.lock().await;
        let tab = tabs.get(&tab_id).ok_or(HostError::UnknownTab(tab_id))?;
        tab.arbiter.check_agent_dispatch(expected_gen)?;
        let control_gen = tab.arbiter.control_generation();
        op.control_generation = control_gen;
        op.document_epoch = tab.document_epoch;
        let dispatch_id = tab
            .in_flight
            .lock()
            .map_err(|_| HostError::Server("in_flight lock poisoned".to_owned()))?
            .register(op);
        let guard = InFlightGuard::new(Arc::clone(&tab.in_flight), dispatch_id);
        Ok((tab.clone(), control_gen, guard))
    }

    /// Update the watermark fields (`mutation_seq`, `cursor`) of an existing tab.
    pub async fn update_tab_watermark(
        &self,
        tab_id: u64,
        document_epoch: u64,
        mutation_seq: u64,
        cursor: Option<u64>,
    ) {
        let revision = self.next_rev();
        let snapshot = {
            let mut tabs = self.tabs.lock().await;
            let Some(tab) = tabs.get_mut(&tab_id) else {
                return;
            };
            tab.document_epoch = document_epoch;
            tab.mutation_seq = tab.mutation_seq.max(mutation_seq);
            if let Some(new_cursor) = cursor {
                tab.cursor = new_cursor;
            }
            TabSnapshot::from_record(tab, revision)
        };
        if let Ok(mut snaps) = self.snapshots.lock() {
            snaps.insert(tab_id, snapshot);
        }
        self.notify_tab_changed(tab_id, revision);
    }

    /// Remove a tab record and emit removal events on the attached `HostStateStore`.
    pub async fn remove_tab(&self, tab_id: u64) -> bool {
        let removed_root_frame = self
            .tabs
            .lock()
            .await
            .remove(&tab_id)
            .map(|tab| tab.root_frame_id);
        if let Ok(mut snaps) = self.snapshots.lock() {
            snaps.remove(&tab_id);
        }
        if let Some(root_frame_id) = removed_root_frame {
            if let Ok(mut activation) = self.activation.lock() {
                activation.remove_frame(root_frame_id);
            }
            if let Ok(mut cache) = self.observation_cache.lock() {
                cache.invalidate_frame(root_frame_id);
            }
            self.detach_tab_site_isolation(tab_id, root_frame_id);
            let revision = self.next_rev();
            if let Some(store) = self.clone_state_store() {
                store.notify_removed(format!("browser://tabs/{tab_id}/summary"), revision);
                store.notify_removed(format!("browser://tabs/{tab_id}/rev"), revision);
                store.notify_removed(format!("browser://tabs/{tab_id}/metrics"), revision);
            }
            true
        } else {
            false
        }
    }

    /// Return a sorted list of snapshots for all currently open tabs.
    #[must_use]
    pub fn list_snapshots(&self) -> Vec<TabSnapshot> {
        let Ok(snaps) = self.snapshots.lock() else {
            return Vec::new();
        };
        let mut items: Vec<TabSnapshot> = snaps.values().cloned().collect();
        items.sort_by_key(|snap| snap.tab_id);
        items
    }

    /// Return a snapshot for a single tab, if present.
    #[must_use]
    pub fn get_snapshot(&self, tab_id: u64) -> Option<TabSnapshot> {
        self.snapshots.lock().ok()?.get(&tab_id).cloned()
    }

    fn clone_state_store(&self) -> Option<HostStateStore> {
        self.state_store.lock().ok()?.clone()
    }

    fn notify_tab_changed(&self, tab_id: u64, revision: u64) {
        if let Some(store) = self.clone_state_store() {
            store.notify_changed(
                format!("browser://tabs/{tab_id}/summary"),
                "application/json",
                revision,
            );
            store.notify_changed(
                format!("browser://tabs/{tab_id}/rev"),
                "application/json",
                revision,
            );
            store.notify_changed(
                format!("browser://tabs/{tab_id}/metrics"),
                "application/json",
                revision,
            );
        }
    }
}

/// Mint a fresh 32-byte CSPRNG visual surface token encoded as lowercase hex.
pub fn mint_surface_token() -> Result<String, HostError> {
    let mut raw = [0u8; SURFACE_TOKEN_BYTES];
    if let Err(err) = getrandom::fill(&mut raw) {
        raw.zeroize();
        return Err(HostError::Entropy(err.to_string()));
    }
    let hex = encode_hex(&raw);
    raw.zeroize();
    Ok(hex)
}

/// Encode raw bytes as a lowercase hexadecimal string.
#[must_use]
pub fn encode_hex(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for &byte in bytes {
        out.push(char::from(HEX_DIGITS[usize::from(byte >> 4)]));
        out.push(char::from(HEX_DIGITS[usize::from(byte & 0x0f)]));
    }
    out
}

/// Decode a 128-character hexadecimal string into an unverified [`OpaqueRef`].
pub fn decode_hex_opaque_ref(hex: &str) -> Result<OpaqueRef, HostError> {
    let expected_len = OPAQUE_REF_BYTES * 2;
    let bytes = hex.as_bytes();
    if bytes.len() != expected_len {
        return Err(HostError::InvalidParams(format!(
            "opaque_ref must be {expected_len} hex characters, got {}",
            bytes.len()
        )));
    }
    let mut decoded = [0u8; OPAQUE_REF_BYTES];
    for (idx, chunk) in bytes.as_chunks::<2>().0.iter().enumerate() {
        let hi = decode_nibble(chunk[0])?;
        let lo = decode_nibble(chunk[1])?;
        decoded[idx] = (hi << 4) | lo;
    }
    OpaqueRef::from_slice(&decoded).map_err(|err| HostError::Protocol(err.to_string()))
}

fn decode_nibble(byte: u8) -> Result<u8, HostError> {
    match byte {
        b'0'..=b'9' => Ok(byte - b'0'),
        b'a'..=b'f' => Ok(byte - b'a' + 10),
        b'A'..=b'F' => Ok(byte - b'A' + 10),
        _ => Err(HostError::InvalidParams(
            "opaque_ref contains non-hex character".to_owned(),
        )),
    }
}
