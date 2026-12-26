//! Shared state and `OpaqueRef` hex helpers for the AXP browser host server.

use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex as StdMutex};

use axp_browser_net::{CookieJar, TransferBroker};
use axp_browser_proto::{
    BrowserSettings, DiscardBlockers, OpaqueRef, OpaqueRefPayload, SessionKey, TabLifecycleState,
};
use axp_browser_sandbox::SandboxReport;
use axp_browser_store::{BrowserStore, UndoEntry};
use axp_core::{ArtifactStore, HostStateStore};
use tokio::sync::{Mutex, Semaphore};

use crate::activation::UserActivationState;
use crate::adapter::EngineAdapter;
use crate::cache::ObservationCache;
use crate::commands::{
    BrowserCommandService, ClosedTabEntry, CommandIdempotencyStore, DEFAULT_WINDOW_ID,
    PresentationMode, WindowRecord,
};
use crate::control::{ControlArbiter, TabInFlightTracker};
use crate::crash_store::CrashStore;
use crate::downloads::DownloadManager;
use crate::error::HostError;
use crate::frame_tree::{FrameEntry, FrameTree, RectF32};
use crate::geolocation::PermissionPromptCoordinator;
use crate::oopif::OpenerRegistry;
use crate::permissions::SitePermissionBroker;
use crate::process_pool::{
    CoopCoepGroup, ProcessSwapOutcome, SiteInstanceKey, SiteProcessPool, origin_from_url,
};
use crate::profile_registry::{ProfileRegistry, create_dir_0700, default_transfer_root};
use crate::receipts::ReceiptLedger;
use crate::security_policy::ChildProcessSecurityPolicy;
use crate::server::refs::{encode_hex, validate_profile_id};
use crate::server::subsystems::HostSubsystems;
use crate::server::tab_snapshot::TabSnapshot;

/// Maximum number of concurrent `browser.capture` operations allowed per host instance.
pub(crate) const MAX_CONCURRENT_CAPTURES: usize = 4;

/// Mutable server-side record for a single open browser tab.
#[derive(Debug, Clone)]
pub struct TabRecord {
    /// Host-assigned tab identifier.
    pub tab_id: u64,
    /// Owning window identifier (defaults to `1` for headless/single-window sessions).
    pub window_id: u64,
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
    /// Whether this tab is pinned in its window's tab strip.
    pub pinned: bool,
    /// Whether audio output from this tab is muted.
    pub muted: bool,
}

pub(crate) use crate::server::options::{
    BrowserServerOptions, CapturePermitGate, CapturePermitToken, ChromeFrameRenderer,
};
use crate::server::options::{init_download_manager, init_storage_bundle};

/// Shared state owned by the in-process `browser.*` AXP provider and state provider.
pub struct BrowserServerState<A: EngineAdapter + 'static> {
    adapter: Arc<A>,
    receipts: Arc<ReceiptLedger>,
    cookie_jar: Arc<StdMutex<CookieJar>>,
    default_profile_id: String,
    profile_registry: Option<Arc<ProfileRegistry>>,
    sandbox_report: Option<SandboxReport>,
    transfer_broker: Arc<Mutex<TransferBroker>>,
    upload_root: PathBuf,
    pub(super) activation: StdMutex<UserActivationState>,
    pub(super) observation_cache: StdMutex<ObservationCache>,
    pub(super) frame_tree: StdMutex<FrameTree>,
    openers: StdMutex<OpenerRegistry>,
    process_pool: StdMutex<SiteProcessPool>,
    pub(super) security_policy: StdMutex<ChildProcessSecurityPolicy>,
    subsystems: Arc<HostSubsystems>,
    session_key: SessionKey,
    session_id: u64,
    pub(crate) transport_sessions: StdMutex<crate::server::provider::TransportSessionTable>,
    pub(crate) tabs: Mutex<HashMap<u64, TabRecord>>,
    pub(super) snapshots: StdMutex<HashMap<u64, TabSnapshot>>,
    pub(crate) active_tab_by_window: StdMutex<HashMap<u64, u64>>,
    windows: StdMutex<HashMap<u64, WindowRecord>>,
    next_window_id: AtomicU64,
    pub(super) closed_tabs: StdMutex<VecDeque<ClosedTabEntry>>,
    settings: StdMutex<BrowserSettings>,
    pub(super) downloads: Arc<Mutex<DownloadManager>>,
    pub(super) permissions: StdMutex<SitePermissionBroker>,
    pub(super) permission_prompts: Arc<PermissionPromptCoordinator>,
    pub(super) crash_store: Arc<CrashStore>,
    pub(crate) command_idempotency: StdMutex<CommandIdempotencyStore>,
    next_tab_id: AtomicU64,
    rev: AtomicU64,
    pub(crate) domain_revs: crate::server::domain_revs::DomainRevTracker,
    pub(super) host_event_tx: Option<tokio::sync::mpsc::Sender<axp_browser_proto::HostEvent>>,
    pub(super) state_store: StdMutex<Option<HostStateStore>>,
    pub(super) durable_store: Option<Arc<BrowserStore>>,
    persistent_store: crate::server::persistent_store::PersistentStoreHandle,
    pub(super) devtools_snapshots: crate::server::devtools_cache::DevToolsSnapshotCache,
    ephemeral_undo: StdMutex<HashMap<String, UndoEntry>>,
    artifact_store: ArtifactStore,
    pub(super) approved_uploads: StdMutex<crate::server::approved_uploads::ApprovedUploadStore>,
    pub(crate) tab_history: StdMutex<crate::server::tab_history::TabHistoryStore>,
    ui_state: StdMutex<crate::server::ui_state::HostUiState>,
    pub(super) presentation_mode: StdMutex<PresentationMode>,
    presentation_token: StdMutex<Option<String>>,
    capture_semaphore: Arc<Semaphore>,
    capture_permit_gate: Option<Arc<dyn CapturePermitGate>>,
    chrome_frame_renderer: Option<Arc<dyn ChromeFrameRenderer>>,
    redact_chrome_sensitive_rects: bool,
    show_agent_takeover_banner: bool,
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
        let session_key = crate::server::state_tabs::generate_session_key()?;
        let storage = init_storage_bundle(
            options.transfer_root,
            options.state_dir.as_deref(),
            options.artifact_dir,
            create_dir_0700,
            default_transfer_root,
        )?;
        let subsystems = Arc::new(HostSubsystems::new(&options.default_profile_id)?);
        subsystems.set_enforce_agent_grants(options.enforce_agent_grants);
        let persistent_store = crate::server::persistent_store::PersistentStoreHandle::new(
            options.durable_store.clone(),
        )?;
        let initial_rev = persistent_store.revision();
        let hydrated = crate::server::state_tabs::hydrate_durable_tabs(
            options.durable_store.as_deref(),
            initial_rev,
        );
        let downloads = init_download_manager(
            storage.download_dir,
            options.state_dir.as_deref(),
            options.allow_loopback_downloads,
            options.download_event_tx.clone(),
        )?;
        let permissions = SitePermissionBroker::in_memory()?;
        let mut windows = HashMap::new();
        windows.insert(DEFAULT_WINDOW_ID, WindowRecord::default_primary());
        Ok(Self {
            adapter,
            receipts,
            cookie_jar: Arc::new(StdMutex::new(CookieJar::new())),
            default_profile_id: options.default_profile_id,
            profile_registry: options.profile_registry,
            sandbox_report: options.sandbox_report,
            transfer_broker: Arc::new(Mutex::new(storage.transfer_broker)),
            upload_root: storage.upload_root,
            activation: StdMutex::new(UserActivationState::new()),
            observation_cache: StdMutex::new(ObservationCache::new()),
            frame_tree: StdMutex::new(FrameTree::default()),
            openers: StdMutex::new(OpenerRegistry::new()),
            process_pool: StdMutex::new(SiteProcessPool::new()),
            security_policy: StdMutex::new(ChildProcessSecurityPolicy::new()),
            subsystems,
            session_key,
            session_id: 1,
            transport_sessions: StdMutex::default(),
            tabs: Mutex::new(hydrated.tabs),
            snapshots: StdMutex::new(hydrated.snapshots),
            active_tab_by_window: StdMutex::new(hydrated.active_tab_by_window),
            windows: StdMutex::new(windows),
            next_window_id: AtomicU64::new(DEFAULT_WINDOW_ID + 1),
            closed_tabs: StdMutex::new(VecDeque::new()),
            settings: StdMutex::new(crate::server::domain_revs::hydrate_settings(
                persistent_store.store(),
            )),
            downloads: Arc::new(Mutex::new(downloads)),
            permissions: StdMutex::new(permissions),
            permission_prompts: Arc::new(PermissionPromptCoordinator::new()),
            crash_store: Arc::new(CrashStore::new(storage.crashes_dir)),
            command_idempotency: StdMutex::new(CommandIdempotencyStore::default()),
            next_tab_id: AtomicU64::new(hydrated.next_tab_id),
            rev: AtomicU64::new(initial_rev.max(1)),
            domain_revs: crate::server::domain_revs::DomainRevTracker::with_baseline(initial_rev),
            host_event_tx: options.download_event_tx,
            state_store: StdMutex::new(None),
            durable_store: options.durable_store,
            persistent_store,
            devtools_snapshots: crate::server::devtools_cache::DevToolsSnapshotCache::default(),
            ephemeral_undo: StdMutex::new(HashMap::new()),
            artifact_store: storage.artifact_store,
            approved_uploads: StdMutex::new(
                crate::server::approved_uploads::ApprovedUploadStore::default(),
            ),
            tab_history: StdMutex::new(crate::server::tab_history::TabHistoryStore::default()),
            ui_state: StdMutex::new(crate::server::ui_state::HostUiState::default()),
            presentation_mode: StdMutex::new(PresentationMode::HeadlessVirtual),
            presentation_token: StdMutex::new(None),
            capture_semaphore: Arc::new(Semaphore::new(MAX_CONCURRENT_CAPTURES)),
            capture_permit_gate: options.capture_permit_gate,
            chrome_frame_renderer: options.chrome_frame_renderer,
            redact_chrome_sensitive_rects: options.redact_chrome_sensitive_rects,
            show_agent_takeover_banner: options.show_agent_takeover_banner,
        })
    }

    /// Borrow the authoritative command service facade over this server state.
    #[must_use]
    pub fn commands(&self) -> BrowserCommandService<'_, A> {
        BrowserCommandService::new(self)
    }

    /// Return the authoritative active tab identifier for `window_id`, if any.
    #[must_use]
    pub fn active_tab_id(&self, window_id: u64) -> Option<u64> {
        self.active_tab_by_window
            .lock()
            .ok()?
            .get(&window_id)
            .copied()
    }

    /// Update the active [`PresentationMode`] and optional surface attach token.
    pub(crate) fn set_presentation_state(
        &self,
        mode: PresentationMode,
        token: Option<String>,
    ) -> Result<(), HostError> {
        let mut mode_guard = self
            .presentation_mode
            .lock()
            .map_err(|_| HostError::Server("presentation_mode lock poisoned".to_owned()))?;
        let mut token_guard = self
            .presentation_token
            .lock()
            .map_err(|_| HostError::Server("presentation_token lock poisoned".to_owned()))?;
        *mode_guard = mode;
        *token_guard = token;
        Ok(())
    }

    /// Borrow the concurrency limiter governing `browser.capture` executions.
    #[must_use]
    pub(crate) fn capture_semaphore(&self) -> &Arc<Semaphore> {
        &self.capture_semaphore
    }

    /// Borrow the optional real chrome frame renderer registered on server startup.
    #[must_use]
    pub(crate) fn chrome_frame_renderer(&self) -> Option<&Arc<dyn ChromeFrameRenderer>> {
        self.chrome_frame_renderer.as_ref()
    }

    /// Return whether `browser.capture` must redact chrome sensitive rectangles.
    #[must_use]
    pub(crate) const fn redact_chrome_sensitive_rects(&self) -> bool {
        self.redact_chrome_sensitive_rects
    }

    /// Return whether `browser.capture` renders the agent takeover banner.
    #[must_use]
    pub(crate) const fn show_agent_takeover_banner(&self) -> bool {
        self.show_agent_takeover_banner
    }

    /// Acquire an optional offscreen capture permit from the configured gate.
    pub(crate) fn acquire_capture_gate_permit(
        &self,
    ) -> Result<Option<CapturePermitToken>, HostError> {
        self.capture_permit_gate
            .as_deref()
            .map(CapturePermitGate::try_acquire_permit)
            .transpose()
    }

    /// Update the measured logical viewport dimensions and window attachment state.
    pub fn set_measured_viewport(&self, width: u32, height: u32, attached: bool) {
        if let Ok(mut guard) = self.ui_state.lock() {
            guard.set_measured_viewport(width, height, attached);
        }
    }

    /// Configure authoritative window-independent UI presentation state (`theme_dark`,
    /// `sidebar_mode`, and `devtools_open`) for direct host/CLI sessions.
    pub fn configure_ui_presentation(
        &self,
        theme_dark: bool,
        sidebar_mode: axp_browser_ui::SidebarMode,
        devtools_open: bool,
    ) {
        if let Ok(mut guard) = self.ui_state.lock() {
            guard.set_theme_dark(theme_dark);
            guard.set_sidebar_mode(sidebar_mode);
            guard.set_devtools_open(devtools_open);
        }
    }

    /// Execute `f` with exclusive access to the host's window-independent UI state.
    pub(crate) fn with_ui_state<T>(
        &self,
        f: impl FnOnce(&mut crate::server::ui_state::HostUiState) -> T,
    ) -> Result<T, HostError> {
        let mut guard = self
            .ui_state
            .lock()
            .map_err(|_| HostError::Server("ui state mutex poisoned".to_owned()))?;
        Ok(f(&mut guard))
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

    /// Borrow the optional shared [`ProfileRegistry`] for internal command services.
    #[must_use]
    pub(crate) fn profile_registry_ref(&self) -> Option<&Arc<ProfileRegistry>> {
        self.profile_registry.as_ref()
    }

    /// Borrow the async-guarded [`DownloadManager`] for internal command services.
    #[must_use]
    pub(crate) fn downloads_mutex(&self) -> &Mutex<DownloadManager> {
        &self.downloads
    }

    /// Borrow the synchronous [`SitePermissionBroker`] for internal command services.
    #[must_use]
    pub(crate) fn permissions_mutex(&self) -> &StdMutex<SitePermissionBroker> {
        &self.permissions
    }

    /// Borrow the window registry mutex.
    #[must_use]
    pub(crate) fn windows_mutex(&self) -> &StdMutex<HashMap<u64, WindowRecord>> {
        &self.windows
    }

    /// Allocate the next unique window identifier.
    #[must_use]
    pub(crate) fn alloc_window_id(&self) -> u64 {
        self.next_window_id.fetch_add(1, Ordering::Relaxed)
    }

    /// Borrow the closed-tab reopen ring mutex.
    #[must_use]
    pub(crate) fn closed_tabs_mutex(&self) -> &StdMutex<VecDeque<ClosedTabEntry>> {
        &self.closed_tabs
    }

    /// Borrow the live [`BrowserSettings`] mutex.
    #[must_use]
    pub(crate) fn settings_mutex(&self) -> &StdMutex<BrowserSettings> {
        &self.settings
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

    /// Borrow the artifact store backing `browser.capture` and `GET /artifacts/{id}`.
    #[must_use]
    pub fn artifact_store(&self) -> &ArtifactStore {
        &self.artifact_store
    }
    /// Return `true` when this server state is backed by a durable [`BrowserStore`].
    #[must_use]
    pub fn is_durable(&self) -> bool {
        self.durable_store.is_some() && self.artifact_store.is_persistent()
    }

    /// Borrow the optional durable [`BrowserStore`], if configured.
    #[must_use]
    pub fn durable_store(&self) -> Option<&Arc<BrowserStore>> {
        self.durable_store.as_ref()
    }
    /// Borrow the persistent store handle.
    #[must_use]
    pub(crate) const fn persistent_store(
        &self,
    ) -> &crate::server::persistent_store::PersistentStoreHandle {
        &self.persistent_store
    }

    /// Record a single-use undo entry and return its generated `undo_token`.
    pub fn record_undo(
        &self,
        tab_id: u64,
        kind: &str,
        previous_url: Option<String>,
    ) -> Result<String, HostError> {
        let created_at_millis = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX));
        let token = format!("undo-{}", crate::server::refs::mint_surface_token()?);
        let entry = UndoEntry {
            undo_token: token.clone(),
            tab_id,
            kind: kind.to_owned(),
            previous_url,
            created_at_millis,
        };
        if let Some(store) = &self.durable_store {
            store
                .push_undo(&entry)
                .map_err(|err| HostError::Storage(err.to_string()))?;
        } else if let Ok(mut map) = self.ephemeral_undo.lock() {
            map.insert(token.clone(), entry);
        }
        Ok(token)
    }

    /// Read the undo entry for `undo_token` without consuming it.
    pub fn peek_undo(&self, undo_token: &str) -> Result<Option<UndoEntry>, HostError> {
        if let Some(store) = &self.durable_store {
            return store
                .peek_undo(undo_token)
                .map_err(|err| HostError::Storage(err.to_string()));
        }
        Ok(self
            .ephemeral_undo
            .lock()
            .ok()
            .and_then(|map| map.get(undo_token).cloned()))
    }

    /// Atomically take and remove the undo entry for `undo_token`.
    pub fn take_undo(&self, undo_token: &str) -> Result<Option<UndoEntry>, HostError> {
        if let Some(store) = &self.durable_store {
            return store
                .take_undo(undo_token)
                .map_err(|err| HostError::Storage(err.to_string()));
        }
        Ok(self
            .ephemeral_undo
            .lock()
            .ok()
            .and_then(|mut map| map.remove(undo_token)))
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

    /// Resolve the isolated [`CookieJar`] for `profile_id`.
    ///
    /// When a [`ProfileRegistry`] is configured, delegates to `get_or_open(profile_id)` so
    /// profiles remain strictly isolated.
    pub fn cookie_jar_for_profile(
        &self,
        profile_id: &str,
    ) -> Result<Arc<StdMutex<CookieJar>>, HostError> {
        match &self.profile_registry {
            Some(registry) => Ok(Arc::clone(&registry.get_or_open(profile_id)?.cookie_jar)),
            None => Ok(Arc::clone(&self.cookie_jar)),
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

        let entry = FrameEntry {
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
        };
        frame_tree.upsert(root_frame_id, entry);

        let mut outcome = pool.navigate_tab(
            tab_id,
            root_frame_id,
            key.clone(),
            &mut frame_tree,
            &mut openers,
        )?;
        // `pool.navigate_tab` bumps `frame_tree`'s epoch on process swap, but the caller
        // already supplies the authoritative epoch from `EngineAdapter::navigate`/`open_url`.
        if outcome.document_epoch != document_epoch {
            frame_tree.upsert(root_frame_id, entry);
            outcome.document_epoch = document_epoch;
        }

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

    /// Active invoking agent session ID, falling back to [`Self::session_id`].
    #[must_use]
    pub fn active_session_id(&self) -> u64 {
        crate::server::provider::current_agent_session_id(self.session_id)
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

    /// Return the current monotonic host state revision number.
    #[must_use]
    pub fn revision(&self) -> u64 {
        self.rev.load(Ordering::Acquire)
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
}
