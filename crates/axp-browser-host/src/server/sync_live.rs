//! Multi-backend live sync engine wrapper for [`HostSubsystems`].

use std::net::SocketAddr;
use std::path::Path;

use axp_browser_sync::{
    EncryptedSegment, HttpSyncConfig, LanPairBackend, LocalDirBackend, MasterSyncKey, PairingCode,
    SelfHostedHttpBackend, SyncCheckpoint, SyncEngine, SyncError, SyncMode, WebDavBackend,
};
use serde::{Deserialize, Serialize};
use zeroize::Zeroizing;

/// Status snapshot returned by `HostSubsystems::configure_sync` and `sync_status`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SyncStatus {
    /// Whether sync is currently enabled.
    pub enabled: bool,
    /// Whether a live sync engine is configured.
    pub configured: bool,
    /// Canonical backend identifier (`"local_dir"`, `"webdav"`, `"http"`, `"lan_pairing"`).
    pub backend: String,
    /// Optional configured endpoint string (path, URL, or `host:port`).
    pub endpoint: Option<String>,
    /// Active profile identifier bound to the engine.
    pub profile_id: Option<String>,
    /// Active device identifier bound to the engine.
    pub device_id: Option<String>,
    /// Monotonic local delta sequence counter.
    pub local_seq: u64,
    /// Number of remote devices tracked in the checkpoint.
    pub tracked_devices: usize,
    /// Monotonic OR-set tag counter.
    pub tag_counter: u64,
}

impl SyncStatus {
    /// Build an unconfigured or disabled status snapshot.
    #[must_use]
    pub fn unconfigured(backend: &str) -> Self {
        Self {
            enabled: false,
            configured: false,
            backend: backend.to_owned(),
            endpoint: None,
            profile_id: None,
            device_id: None,
            local_seq: 0,
            tracked_devices: 0,
            tag_counter: 0,
        }
    }
}

/// Live encrypted sync engine supporting local directory, WebDAV, HTTP, and LAN pairing backends.
pub enum LiveSyncEngine {
    /// Filesystem directory backend.
    Local(SyncEngine<LocalDirBackend>),
    /// WebDAV remote collection backend.
    WebDav(SyncEngine<WebDavBackend>),
    /// Self-hosted HTTP(S) REST sync backend.
    Http(SyncEngine<SelfHostedHttpBackend>),
    /// LAN peer-to-peer pairing backend.
    Lan(SyncEngine<LanPairBackend>),
}

impl LiveSyncEngine {
    /// Build a [`LiveSyncEngine`] from the requested backend configuration.
    pub fn build(
        backend: &str,
        endpoint: &str,
        allow_loopback_http: bool,
        bearer_token: Option<Zeroizing<String>>,
        master_key: &MasterSyncKey,
        profile_id: &str,
        device_id: &str,
    ) -> Result<Self, String> {
        match backend {
            "local_dir" => {
                let store = LocalDirBackend::new(Path::new(endpoint))
                    .map_err(|err| format!("open local sync dir: {err}"))?;
                let engine =
                    SyncEngine::new(SyncMode::Enabled, master_key, profile_id, device_id, store)
                        .map_err(|err| format!("init local sync engine: {err}"))?;
                Ok(Self::Local(engine))
            }
            "webdav" => {
                let mut cfg =
                    HttpSyncConfig::new(endpoint).with_allow_loopback_http(allow_loopback_http);
                if let Some(token) = bearer_token {
                    cfg = cfg.with_bearer_token(token.as_str());
                }
                let store = WebDavBackend::new(cfg)
                    .map_err(|err| format!("init webdav sync backend: {err}"))?;
                let engine =
                    SyncEngine::new(SyncMode::Enabled, master_key, profile_id, device_id, store)
                        .map_err(|err| format!("init webdav sync engine: {err}"))?;
                Ok(Self::WebDav(engine))
            }
            "http" => {
                let mut cfg =
                    HttpSyncConfig::new(endpoint).with_allow_loopback_http(allow_loopback_http);
                if let Some(token) = bearer_token {
                    cfg = cfg.with_bearer_token(token.as_str());
                }
                let store = SelfHostedHttpBackend::new(cfg)
                    .map_err(|err| format!("init http sync backend: {err}"))?;
                let engine =
                    SyncEngine::new(SyncMode::Enabled, master_key, profile_id, device_id, store)
                        .map_err(|err| format!("init http sync engine: {err}"))?;
                Ok(Self::Http(engine))
            }
            "lan_pairing" => {
                let addr: SocketAddr = endpoint
                    .parse()
                    .map_err(|err| format!("invalid lan_pairing socket address: {err}"))?;
                let code = match bearer_token {
                    Some(hex) => PairingCode::from_hex(hex.as_str())
                        .map_err(|err| format!("invalid lan_pairing code: {err}"))?,
                    None => {
                        return Err(
                            "lan_pairing requires a 32-hex pairing code via token_ref".to_owned()
                        );
                    }
                };
                let store = LanPairBackend::new(addr, code);
                let engine =
                    SyncEngine::new(SyncMode::Enabled, master_key, profile_id, device_id, store)
                        .map_err(|err| format!("init lan_pairing sync engine: {err}"))?;
                Ok(Self::Lan(engine))
            }
            other => Err(format!("unsupported sync backend `{other}`")),
        }
    }

    /// Canonical backend identifier for this engine.
    #[must_use]
    pub const fn backend_kind(&self) -> &'static str {
        match self {
            Self::Local(_) => "local_dir",
            Self::WebDav(_) => "webdav",
            Self::Http(_) => "http",
            Self::Lan(_) => "lan_pairing",
        }
    }

    /// Current [`SyncMode`] of the underlying engine.
    #[must_use]
    pub fn mode(&self) -> SyncMode {
        match self {
            Self::Local(e) => e.mode(),
            Self::WebDav(e) => e.mode(),
            Self::Http(e) => e.mode(),
            Self::Lan(e) => e.mode(),
        }
    }

    /// Profile identifier bound to this engine.
    #[must_use]
    pub fn profile_id(&self) -> &str {
        match self {
            Self::Local(e) => e.profile_id(),
            Self::WebDav(e) => e.profile_id(),
            Self::Http(e) => e.profile_id(),
            Self::Lan(e) => e.profile_id(),
        }
    }

    /// Device identifier bound to this engine.
    #[must_use]
    pub fn device_id(&self) -> &str {
        match self {
            Self::Local(e) => e.device_id(),
            Self::WebDav(e) => e.device_id(),
            Self::Http(e) => e.device_id(),
            Self::Lan(e) => e.device_id(),
        }
    }

    /// Export the current [`SyncCheckpoint`].
    #[must_use]
    pub fn checkpoint(&self) -> SyncCheckpoint {
        match self {
            Self::Local(e) => e.checkpoint(),
            Self::WebDav(e) => e.checkpoint(),
            Self::Http(e) => e.checkpoint(),
            Self::Lan(e) => e.checkpoint(),
        }
    }

    /// Encrypt and push a delta segment to the configured backend.
    pub fn push_delta(&mut self, now_ms: u64) -> Result<EncryptedSegment, SyncError> {
        match self {
            Self::Local(e) => e.push_delta(now_ms),
            Self::WebDav(e) => e.push_delta(now_ms),
            Self::Http(e) => e.push_delta(now_ms),
            Self::Lan(e) => e.push_delta(now_ms),
        }
    }

    /// Pull unseen segments from the backend, decrypt, and merge CRDT state.
    pub fn pull_and_merge(&mut self, now_ms: u64) -> Result<usize, SyncError> {
        match self {
            Self::Local(e) => e.pull_and_merge(now_ms),
            Self::WebDav(e) => e.pull_and_merge(now_ms),
            Self::Http(e) => e.pull_and_merge(now_ms),
            Self::Lan(e) => e.pull_and_merge(now_ms),
        }
    }

    /// List persisted segment filenames for local directory backends.
    pub fn persisted_segments(&self) -> Result<Vec<String>, SyncError> {
        match self {
            Self::Local(e) => e.backend().list_persisted_segments(e.profile_id()),
            Self::WebDav(_) | Self::Http(_) | Self::Lan(_) => Ok(Vec::new()),
        }
    }

    /// Return the manifest SHA-256 hex digest for local directory backends.
    pub fn manifest_sha256(&self) -> Result<Option<String>, SyncError> {
        match self {
            Self::Local(e) => e.backend().manifest_sha256(e.profile_id()),
            Self::WebDav(_) | Self::Http(_) | Self::Lan(_) => Ok(None),
        }
    }

    /// Build a [`SyncStatus`] summary from this engine and optional endpoint string.
    #[must_use]
    pub fn status(&self, endpoint: Option<String>) -> SyncStatus {
        let cp = self.checkpoint();
        SyncStatus {
            enabled: matches!(self.mode(), SyncMode::Enabled),
            configured: true,
            backend: self.backend_kind().to_owned(),
            endpoint,
            profile_id: Some(self.profile_id().to_owned()),
            device_id: Some(self.device_id().to_owned()),
            local_seq: cp.local_seq,
            tracked_devices: cp.pulled_by_device.len(),
            tag_counter: cp.tag_counter,
        }
    }
}
