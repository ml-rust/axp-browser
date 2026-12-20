//! Aggregated optional and core host subsystems wired onto [`BrowserServerState`].

use std::sync::Mutex as StdMutex;
use std::sync::atomic::{AtomicBool, Ordering};

use axp_browser_ai::AiRouter;
use axp_browser_ext::ExtensionBroker;
use axp_browser_proto::AiMode;
use axp_browser_sync::{LocalDirBackend, SyncEngine};
use zeroize::Zeroizing;

use crate::backend_router::EngineBackendRouter;
use crate::error::HostError;
use crate::link_router::LinkRouter;
use crate::os_keyring::{FallbackVaultKeyring, KeyringManager};
use crate::permissions::AgentGrantBroker;

const KEYRING_SYNC_SERVICE: &str = "axp-browser-sync-root-key";
const KEYRING_PASSWORD_SERVICE: &str = "axp-browser-passwords";

/// Shared container holding host policy, routing, extension, AI, sync, and keyring subsystems.
pub struct HostSubsystems {
    agent_grants: StdMutex<AgentGrantBroker>,
    enforce_agent_grants: AtomicBool,
    backend_router: StdMutex<EngineBackendRouter>,
    link_router: StdMutex<LinkRouter>,
    extensions: StdMutex<ExtensionBroker>,
    ai_router: StdMutex<AiRouter>,
    sync: StdMutex<Option<SyncEngine<LocalDirBackend>>>,
    keyring: StdMutex<KeyringManager>,
}

impl HostSubsystems {
    /// Construct default host subsystems bound to `default_profile_id`.
    pub fn new(default_profile_id: &str) -> Result<Self, HostError> {
        let extensions =
            ExtensionBroker::new().map_err(|err| HostError::Server(err.to_string()))?;
        let mut raw_key = Zeroizing::new([0u8; 32]);
        getrandom::fill(&mut *raw_key)
            .map_err(|err| HostError::Storage(format!("generate keyring fallback key: {err}")))?;
        let fallback = FallbackVaultKeyring::in_memory(raw_key)?;
        Ok(Self {
            agent_grants: StdMutex::new(AgentGrantBroker::new()),
            enforce_agent_grants: AtomicBool::new(false),
            backend_router: StdMutex::new(EngineBackendRouter::new(None)),
            link_router: StdMutex::new(LinkRouter::new(default_profile_id.to_owned(), Vec::new())),
            extensions: StdMutex::new(extensions),
            ai_router: StdMutex::new(AiRouter::new(AiMode::Disabled, None, None)),
            sync: StdMutex::new(None),
            keyring: StdMutex::new(KeyringManager::new(fallback)),
        })
    }

    /// Construct production host subsystems with fail-closed agent grant enforcement enabled.
    pub fn new_production(default_profile_id: &str) -> Result<Self, HostError> {
        let subsystems = Self::new(default_profile_id)?;
        subsystems.set_enforce_agent_grants(true);
        Ok(subsystems)
    }

    /// Enable or disable live [`AgentGrantBroker`] enforcement on provider handlers.
    pub fn set_enforce_agent_grants(&self, enabled: bool) {
        self.enforce_agent_grants.store(enabled, Ordering::Release);
    }

    /// Return `true` when live [`AgentGrantBroker`] enforcement is enabled.
    #[must_use]
    pub fn enforce_agent_grants(&self) -> bool {
        self.enforce_agent_grants.load(Ordering::Acquire)
    }

    /// Replace the active [`LinkRouter`].
    pub fn set_link_router(&self, router: LinkRouter) -> Result<(), HostError> {
        let mut guard = self
            .link_router
            .lock()
            .map_err(|_| HostError::Server("link_router lock poisoned".to_owned()))?;
        *guard = router;
        Ok(())
    }

    /// Replace the active [`AiRouter`].
    pub fn set_ai_router(&self, router: AiRouter) -> Result<(), HostError> {
        let mut guard = self
            .ai_router
            .lock()
            .map_err(|_| HostError::Server("ai_router lock poisoned".to_owned()))?;
        *guard = router;
        Ok(())
    }

    /// Replace the optional [`SyncEngine`] backed by [`LocalDirBackend`].
    pub fn set_sync_engine(
        &self,
        engine: Option<SyncEngine<LocalDirBackend>>,
    ) -> Result<(), HostError> {
        let mut guard = self
            .sync
            .lock()
            .map_err(|_| HostError::Server("sync lock poisoned".to_owned()))?;
        *guard = engine;
        Ok(())
    }

    /// Replace the active [`EngineBackendRouter`].
    pub fn set_backend_router(&self, router: EngineBackendRouter) -> Result<(), HostError> {
        let mut guard = self
            .backend_router
            .lock()
            .map_err(|_| HostError::Server("backend_router lock poisoned".to_owned()))?;
        *guard = router;
        Ok(())
    }

    /// Borrow the host [`AgentGrantBroker`].
    #[must_use]
    pub fn agent_grants(&self) -> &StdMutex<AgentGrantBroker> {
        &self.agent_grants
    }

    /// Borrow the host [`EngineBackendRouter`].
    #[must_use]
    pub fn backend_router(&self) -> &StdMutex<EngineBackendRouter> {
        &self.backend_router
    }

    /// Borrow the host [`LinkRouter`].
    #[must_use]
    pub fn link_router(&self) -> &StdMutex<LinkRouter> {
        &self.link_router
    }

    /// Borrow the host [`ExtensionBroker`].
    #[must_use]
    pub fn extensions(&self) -> &StdMutex<ExtensionBroker> {
        &self.extensions
    }

    /// Borrow the host [`AiRouter`].
    #[must_use]
    pub fn ai_router(&self) -> &StdMutex<AiRouter> {
        &self.ai_router
    }

    /// Replace the active [`KeyringManager`].
    pub fn set_keyring(&self, keyring: KeyringManager) -> Result<(), HostError> {
        let mut guard = self
            .keyring
            .lock()
            .map_err(|_| HostError::Server("keyring lock poisoned".to_owned()))?;
        *guard = keyring;
        Ok(())
    }

    /// Store a 32-byte `SyncScheduler` root key for `profile_id` via [`KeyringManager`].
    pub fn store_sync_root_key(&self, profile_id: &str, root_key: &[u8]) -> Result<(), HostError> {
        let guard = self
            .keyring
            .lock()
            .map_err(|_| HostError::Server("keyring lock poisoned".to_owned()))?;
        guard.store_secret(KEYRING_SYNC_SERVICE, profile_id, root_key)
    }

    /// Load a stored `SyncScheduler` root key for `profile_id` via [`KeyringManager`].
    pub fn load_sync_root_key(
        &self,
        profile_id: &str,
    ) -> Result<Option<Zeroizing<Vec<u8>>>, HostError> {
        let guard = self
            .keyring
            .lock()
            .map_err(|_| HostError::Server("keyring lock poisoned".to_owned()))?;
        guard.load_secret(KEYRING_SYNC_SERVICE, profile_id)
    }

    /// Store a `browsr://passwords` secret for `account` via [`KeyringManager`].
    pub fn store_saved_password(&self, account: &str, secret: &[u8]) -> Result<(), HostError> {
        let guard = self
            .keyring
            .lock()
            .map_err(|_| HostError::Server("keyring lock poisoned".to_owned()))?;
        guard.store_secret(KEYRING_PASSWORD_SERVICE, account, secret)
    }

    /// Load a `browsr://passwords` secret for `account` via [`KeyringManager`].
    pub fn load_saved_password(
        &self,
        account: &str,
    ) -> Result<Option<Zeroizing<Vec<u8>>>, HostError> {
        let guard = self
            .keyring
            .lock()
            .map_err(|_| HostError::Server("keyring lock poisoned".to_owned()))?;
        guard.load_secret(KEYRING_PASSWORD_SERVICE, account)
    }

    /// Borrow the host [`KeyringManager`].
    #[must_use]
    pub fn keyring(&self) -> &StdMutex<KeyringManager> {
        &self.keyring
    }

    /// Borrow the optional host [`SyncEngine`] backed by [`LocalDirBackend`].
    #[must_use]
    pub fn sync(&self) -> &StdMutex<Option<SyncEngine<LocalDirBackend>>> {
        &self.sync
    }
}
