//! Aggregated optional and core host subsystems wired onto [`BrowserServerState`].

use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex as StdMutex};

#[cfg(feature = "ai")]
use axp_browser_ai::AiRouter;
#[cfg(feature = "ext")]
use axp_browser_ext::ExtensionBroker;
#[cfg(feature = "ai")]
use axp_browser_proto::AiMode;
#[cfg(feature = "sync")]
use axp_browser_sync::{LocalDirBackend, MasterSyncKey, SYNC_KEY_LEN, SyncEngine, SyncMode};
use zeroize::Zeroizing;

use crate::backend_router::EngineBackendRouter;
use crate::error::HostError;
use crate::link_router::LinkRouter;
use crate::os_keyring::{FallbackVaultKeyring, KeyringManager};
use crate::permissions::AgentGrantBroker;
#[cfg(feature = "sync")]
use crate::server::sync_live::{LiveSyncEngine, SyncStatus};
use crate::vault::CredentialVault;

#[cfg(feature = "sync")]
const KEYRING_SYNC_SERVICE: &str = "axp-browser-sync-root-key";
#[cfg(feature = "sync")]
const KEYRING_SYNC_TOKEN_SERVICE: &str = "axp-browser-sync-bearer-token";
const KEYRING_PASSWORD_SERVICE: &str = "axp-browser-passwords";
const KEYRING_VAULT_SERVICE: &str = "axp-browser-vault-master-key";
const VAULT_KEY_LEN: usize = 32;
const MAX_CREDENTIAL_ACCOUNT_BYTES: usize = 512;
const MAX_CREDENTIAL_SECRET_BYTES: usize = 16 * 1024;

fn validate_credential_account(account: &str) -> Result<(), HostError> {
    if account.is_empty() || account.len() > MAX_CREDENTIAL_ACCOUNT_BYTES {
        return Err(HostError::InvalidParams(format!(
            "credential account length {} out of bounds (1..={MAX_CREDENTIAL_ACCOUNT_BYTES})",
            account.len()
        )));
    }
    Ok(())
}

fn validate_credential_secret(secret: &[u8]) -> Result<(), HostError> {
    if secret.len() > MAX_CREDENTIAL_SECRET_BYTES {
        return Err(HostError::InvalidParams(format!(
            "credential secret length {} exceeds limit {MAX_CREDENTIAL_SECRET_BYTES}",
            secret.len()
        )));
    }
    Ok(())
}

/// Shared container holding host policy, routing, extension, AI, sync, and keyring subsystems.
pub struct HostSubsystems {
    #[cfg(feature = "sync")]
    default_profile_id: String,
    agent_grants: StdMutex<AgentGrantBroker>,
    enforce_agent_grants: AtomicBool,
    backend_router: StdMutex<EngineBackendRouter>,
    link_router: StdMutex<LinkRouter>,
    #[cfg(feature = "ext")]
    extensions: StdMutex<ExtensionBroker>,
    #[cfg(feature = "ai")]
    ai_router: StdMutex<AiRouter>,
    #[cfg(feature = "sync")]
    sync: StdMutex<Option<LiveSyncEngine>>,
    #[cfg(feature = "sync")]
    sync_endpoint: StdMutex<Option<String>>,
    keyring: StdMutex<KeyringManager>,
    vault: StdMutex<Option<Arc<CredentialVault>>>,
}

impl HostSubsystems {
    /// Construct default host subsystems bound to `default_profile_id`.
    pub fn new(default_profile_id: &str) -> Result<Self, HostError> {
        #[cfg(feature = "ext")]
        let extensions =
            ExtensionBroker::new().map_err(|err| HostError::Server(err.to_string()))?;
        let mut raw_key = Zeroizing::new([0u8; 32]);
        getrandom::fill(&mut *raw_key)
            .map_err(|err| HostError::Storage(format!("generate keyring fallback key: {err}")))?;
        let fallback = FallbackVaultKeyring::in_memory(raw_key)?;
        Ok(Self {
            #[cfg(feature = "sync")]
            default_profile_id: default_profile_id.to_owned(),
            agent_grants: StdMutex::new(AgentGrantBroker::new()),
            enforce_agent_grants: AtomicBool::new(false),
            backend_router: StdMutex::new(EngineBackendRouter::new(None)),
            link_router: StdMutex::new(LinkRouter::new(default_profile_id.to_owned(), Vec::new())),
            #[cfg(feature = "ext")]
            extensions: StdMutex::new(extensions),
            #[cfg(feature = "ai")]
            ai_router: StdMutex::new(AiRouter::new(AiMode::Disabled, None, None)),
            #[cfg(feature = "sync")]
            sync: StdMutex::new(None),
            #[cfg(feature = "sync")]
            sync_endpoint: StdMutex::new(None),
            keyring: StdMutex::new(KeyringManager::new(fallback)),
            vault: StdMutex::new(None),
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

    /// Attach or detach the optional unlocked [`CredentialVault`].
    pub fn set_vault(&self, vault: Option<Arc<CredentialVault>>) -> Result<(), HostError> {
        let mut guard = self
            .vault
            .lock()
            .map_err(|_| HostError::Server("vault lock poisoned".to_owned()))?;
        *guard = vault;
        Ok(())
    }

    /// Return the active unlocked [`CredentialVault`], if attached.
    pub fn vault(&self) -> Result<Option<Arc<CredentialVault>>, HostError> {
        let guard = self
            .vault
            .lock()
            .map_err(|_| HostError::Server("vault lock poisoned".to_owned()))?;
        Ok(guard.clone())
    }

    /// Open a persistent [`CredentialVault`] at `vault_path` (using a keyring-backed 32-byte
    /// master key for `profile_id`), or create an ephemeral in-memory vault when `vault_path` is
    /// `None`.
    pub fn open_or_create_vault(
        &self,
        vault_path: Option<&Path>,
        profile_id: &str,
    ) -> Result<Arc<CredentialVault>, HostError> {
        let Some(path) = vault_path else {
            let mut raw = Zeroizing::new([0u8; VAULT_KEY_LEN]);
            getrandom::fill(&mut *raw)
                .map_err(|err| HostError::Entropy(format!("generate vault master key: {err}")))?;
            return Ok(Arc::new(CredentialVault::in_memory(raw)?));
        };
        match std::fs::symlink_metadata(path) {
            Ok(meta) => {
                if meta.file_type().is_symlink() {
                    return Err(HostError::Storage(format!(
                        "refusing to open symlink credential vault: {}",
                        path.display()
                    )));
                }
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                #[cfg(unix)]
                {
                    use std::os::unix::fs::OpenOptionsExt as _;
                    std::fs::OpenOptions::new()
                        .write(true)
                        .create_new(true)
                        .mode(0o600)
                        .open(path)
                        .map_err(|create_err| {
                            HostError::Storage(format!("create credential vault: {create_err}"))
                        })?;
                }
            }
            Err(err) => {
                return Err(HostError::Storage(format!("stat credential vault: {err}")));
            }
        }
        let master_key = self.load_or_create_vault_master_key(profile_id)?;
        let vault = CredentialVault::open(path, master_key)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))
                .map_err(|err| HostError::Storage(format!("chmod credential vault: {err}")))?;
        }
        Ok(Arc::new(vault))
    }

    fn load_or_create_vault_master_key(
        &self,
        profile_id: &str,
    ) -> Result<Zeroizing<[u8; VAULT_KEY_LEN]>, HostError> {
        let guard = self
            .keyring
            .lock()
            .map_err(|_| HostError::Server("keyring lock poisoned".to_owned()))?;
        if let Some(existing) = guard.load_secret(KEYRING_VAULT_SERVICE, profile_id)? {
            if existing.len() != VAULT_KEY_LEN {
                return Err(HostError::Storage(format!(
                    "invalid stored vault master key length for profile `{profile_id}` (expected {VAULT_KEY_LEN} bytes)"
                )));
            }
            let mut raw = Zeroizing::new([0u8; VAULT_KEY_LEN]);
            raw.copy_from_slice(existing.as_slice());
            return Ok(raw);
        }
        let mut raw = Zeroizing::new([0u8; VAULT_KEY_LEN]);
        getrandom::fill(&mut *raw)
            .map_err(|err| HostError::Entropy(format!("generate vault master key: {err}")))?;
        guard.store_secret(KEYRING_VAULT_SERVICE, profile_id, &*raw)?;
        Ok(raw)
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
    #[cfg(feature = "ai")]
    pub fn set_ai_router(&self, router: AiRouter) -> Result<(), HostError> {
        let mut guard = self
            .ai_router
            .lock()
            .map_err(|_| HostError::Server("ai_router lock poisoned".to_owned()))?;
        *guard = router;
        Ok(())
    }

    /// Replace the optional [`SyncEngine`] backed by [`LocalDirBackend`].
    #[cfg(feature = "sync")]
    pub fn set_sync_engine(
        &self,
        engine: Option<SyncEngine<LocalDirBackend>>,
    ) -> Result<(), HostError> {
        self.set_live_sync_engine(engine.map(LiveSyncEngine::Local))
    }

    /// Replace the optional multi-backend [`LiveSyncEngine`].
    #[cfg(feature = "sync")]
    pub fn set_live_sync_engine(&self, engine: Option<LiveSyncEngine>) -> Result<(), HostError> {
        let mut guard = self
            .sync
            .lock()
            .map_err(|_| HostError::Server("sync lock poisoned".to_owned()))?;
        *guard = engine;
        Ok(())
    }

    /// Initialize and attach a local-directory [`SyncEngine`] using the keyring sync root key.
    #[cfg(feature = "sync")]
    pub fn attach_local_dir_sync(
        &self,
        sync_dir: &Path,
        profile_id: &str,
        device_id: &str,
    ) -> Result<(), HostError> {
        let master_key = self.load_or_create_sync_root_key(profile_id)?;
        let backend = LocalDirBackend::new(sync_dir)
            .map_err(|err| HostError::Storage(format!("open local sync dir: {err}")))?;
        let engine = SyncEngine::new(
            SyncMode::Enabled,
            &master_key,
            profile_id,
            device_id,
            backend,
        )
        .map_err(|err| HostError::Server(format!("init sync engine: {err}")))?;
        if let Ok(mut ep) = self.sync_endpoint.lock() {
            *ep = Some(sync_dir.display().to_string());
        }
        self.set_sync_engine(Some(engine))
    }

    /// Store a bearer token or LAN pairing hex code for `token_ref` via [`KeyringManager`].
    #[cfg(feature = "sync")]
    pub fn store_sync_token(&self, token_ref: &str, token: &[u8]) -> Result<(), HostError> {
        validate_credential_account(token_ref)?;
        validate_credential_secret(token)?;
        let guard = self
            .keyring
            .lock()
            .map_err(|_| HostError::Server("keyring lock poisoned".to_owned()))?;
        guard.store_secret(KEYRING_SYNC_TOKEN_SERVICE, token_ref, token)
    }

    /// Configure or disable the live multi-backend sync engine.
    #[cfg(feature = "sync")]
    pub fn configure_sync(
        &self,
        enabled: bool,
        backend: &str,
        endpoint: Option<&str>,
        token_ref: Option<&str>,
        allow_loopback_http: bool,
    ) -> Result<SyncStatus, String> {
        if !enabled {
            let mut guard = self
                .sync
                .lock()
                .map_err(|_| "sync lock poisoned".to_owned())?;
            *guard = None;
            if let Ok(mut ep) = self.sync_endpoint.lock() {
                *ep = None;
            }
            return Ok(SyncStatus::unconfigured(backend));
        }

        let ep = endpoint
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| format!("sync backend `{backend}` requires a non-empty endpoint"))?;

        let bearer_token = match token_ref.map(str::trim).filter(|s| !s.is_empty()) {
            Some(ref_key) => {
                validate_credential_account(ref_key).map_err(|err| err.to_string())?;
                let raw = {
                    let guard = self
                        .keyring
                        .lock()
                        .map_err(|_| "keyring lock poisoned".to_owned())?;
                    guard
                        .load_secret(KEYRING_SYNC_TOKEN_SERVICE, ref_key)
                        .map_err(|err| err.to_string())?
                }
                .ok_or_else(|| format!("sync token reference `{ref_key}` not found in keyring"))?;
                let text = String::from_utf8(raw.to_vec())
                    .map_err(|_| format!("sync token `{ref_key}` is not valid UTF-8"))?;
                Some(Zeroizing::new(text))
            }
            None => None,
        };

        let master_key = self
            .load_or_create_sync_root_key(&self.default_profile_id)
            .map_err(|err| err.to_string())?;
        let engine = LiveSyncEngine::build(
            backend,
            ep,
            allow_loopback_http,
            bearer_token,
            &master_key,
            &self.default_profile_id,
            "host",
        )?;
        let status = engine.status(Some(ep.to_owned()));
        let mut guard = self
            .sync
            .lock()
            .map_err(|_| "sync lock poisoned".to_owned())?;
        *guard = Some(engine);
        if let Ok(mut ep_guard) = self.sync_endpoint.lock() {
            *ep_guard = Some(ep.to_owned());
        }
        Ok(status)
    }

    /// Push local encrypted CRDT deltas on the active [`LiveSyncEngine`].
    #[cfg(feature = "sync")]
    pub fn sync_push(&self) -> Result<SyncStatus, String> {
        let now_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX));
        let mut guard = self
            .sync
            .lock()
            .map_err(|_| "sync lock poisoned".to_owned())?;
        let engine = guard
            .as_mut()
            .ok_or_else(|| "sync engine is not configured".to_owned())?;
        let _ = engine.push_delta(now_ms).map_err(|err| err.to_string())?;
        let ep = self.sync_endpoint.lock().ok().and_then(|g| g.clone());
        Ok(engine.status(ep))
    }

    /// Pull and merge unseen encrypted segments on the active [`LiveSyncEngine`].
    #[cfg(feature = "sync")]
    pub fn sync_pull(&self) -> Result<SyncStatus, String> {
        let now_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX));
        let mut guard = self
            .sync
            .lock()
            .map_err(|_| "sync lock poisoned".to_owned())?;
        let engine = guard
            .as_mut()
            .ok_or_else(|| "sync engine is not configured".to_owned())?;
        let _ = engine
            .pull_and_merge(now_ms)
            .map_err(|err| err.to_string())?;
        let ep = self.sync_endpoint.lock().ok().and_then(|g| g.clone());
        Ok(engine.status(ep))
    }

    /// Return the current [`SyncStatus`] snapshot for the active [`LiveSyncEngine`].
    #[cfg(feature = "sync")]
    pub fn sync_status(&self) -> Result<SyncStatus, String> {
        let guard = self
            .sync
            .lock()
            .map_err(|_| "sync lock poisoned".to_owned())?;
        let ep = self.sync_endpoint.lock().ok().and_then(|g| g.clone());
        Ok(match guard.as_ref() {
            Some(engine) => engine.status(ep),
            None => SyncStatus::unconfigured("none"),
        })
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
    #[cfg(feature = "ext")]
    #[must_use]
    pub fn extensions(&self) -> &StdMutex<ExtensionBroker> {
        &self.extensions
    }

    /// Borrow the host [`AiRouter`].
    #[cfg(feature = "ai")]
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
    #[cfg(feature = "sync")]
    pub fn store_sync_root_key(&self, profile_id: &str, root_key: &[u8]) -> Result<(), HostError> {
        if root_key.len() != SYNC_KEY_LEN {
            return Err(HostError::InvalidParams(format!(
                "invalid sync root key length for profile `{profile_id}` (expected {SYNC_KEY_LEN} bytes, got {})",
                root_key.len()
            )));
        }
        let guard = self
            .keyring
            .lock()
            .map_err(|_| HostError::Server("keyring lock poisoned".to_owned()))?;
        guard.store_secret(KEYRING_SYNC_SERVICE, profile_id, root_key)
    }

    /// Load a stored `SyncScheduler` root key for `profile_id` via [`KeyringManager`].
    #[cfg(feature = "sync")]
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

    /// Load the 32-byte `SyncScheduler` root key for `profile_id` from [`KeyringManager`],
    /// generating and persisting a random key if none is stored yet.
    #[cfg(feature = "sync")]
    pub fn load_or_create_sync_root_key(
        &self,
        profile_id: &str,
    ) -> Result<MasterSyncKey, HostError> {
        if let Some(existing) = self.load_sync_root_key(profile_id)? {
            if existing.len() != SYNC_KEY_LEN {
                return Err(HostError::Storage(format!(
                    "invalid stored sync root key length for profile `{profile_id}` (expected {SYNC_KEY_LEN} bytes)"
                )));
            }
            let mut raw = Zeroizing::new([0u8; SYNC_KEY_LEN]);
            raw.copy_from_slice(existing.as_slice());
            return Ok(MasterSyncKey::from_bytes(*raw));
        }
        let mut raw = Zeroizing::new([0u8; SYNC_KEY_LEN]);
        getrandom::fill(&mut *raw)
            .map_err(|err| HostError::Entropy(format!("generate sync root key: {err}")))?;
        self.store_sync_root_key(profile_id, &*raw)?;
        Ok(MasterSyncKey::from_bytes(*raw))
    }

    /// Store a `browsr://passwords` login credential for `account` via [`KeyringManager`].
    pub fn save_login_credential(&self, account: &str, secret: &[u8]) -> Result<(), HostError> {
        self.store_saved_password(account, secret)
    }

    /// Load a `browsr://passwords` login credential for `account` via [`KeyringManager`].
    pub fn load_login_credential(
        &self,
        account: &str,
    ) -> Result<Option<Zeroizing<Vec<u8>>>, HostError> {
        self.load_saved_password(account)
    }

    /// Delete a `browsr://passwords` login credential for `account` via [`KeyringManager`].
    pub fn delete_login_credential(&self, account: &str) -> Result<bool, HostError> {
        validate_credential_account(account)?;
        let guard = self
            .keyring
            .lock()
            .map_err(|_| HostError::Server("keyring lock poisoned".to_owned()))?;
        guard.delete_secret(KEYRING_PASSWORD_SERVICE, account)
    }

    /// Store a `browsr://passwords` secret for `account` via [`KeyringManager`].
    pub fn store_saved_password(&self, account: &str, secret: &[u8]) -> Result<(), HostError> {
        validate_credential_account(account)?;
        validate_credential_secret(secret)?;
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
        validate_credential_account(account)?;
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

    /// Borrow the optional host [`LiveSyncEngine`].
    #[cfg(feature = "sync")]
    #[must_use]
    pub fn sync(&self) -> &StdMutex<Option<LiveSyncEngine>> {
        &self.sync
    }
}
