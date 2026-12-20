//! Encrypted profile sync CLI bridge and private file storage helpers.

use std::collections::BTreeMap;
use std::fmt;
use std::fs::{self, OpenOptions};
use std::io::{ErrorKind, Write};
use std::net::SocketAddr;
#[cfg(unix)]
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

use axp_browser_sync::{
    HttpSyncConfig, InMemorySyncBackend, LanPairBackend, LocalDirBackend, MasterSyncKey,
    PairingCode, SYNC_KEY_LEN, SelfHostedHttpBackend, SyncBackend, SyncCheckpoint, SyncEngine,
    SyncMode, WebDavBackend,
};
use serde::{Deserialize, Serialize};
use zeroize::Zeroizing;

use crate::error::HostError;
use crate::server::{HostSubsystems, validate_profile_id};

const SYNC_KEY_FILE: &str = "master.key";
const SYNC_STATE_FILE: &str = "state.json";

/// Remote or local storage backend selected for a sync push or pull run.
#[derive(Clone, PartialEq, Eq)]
pub enum SyncBackendChoice {
    /// Filesystem directory backend storing encrypted segments under `dir`.
    Local {
        /// Root directory path for encrypted segments.
        dir: PathBuf,
    },
    /// WebDAV backend targeting an HTTPS (or loopback HTTP) collection URL.
    WebDav {
        /// Base collection URL.
        url: String,
        /// Optional bearer authentication token.
        token: Option<String>,
        /// Allow plaintext `http://` only for loopback hosts.
        allow_loopback_http: bool,
    },
    /// Self-hosted HTTP(S) REST sync backend.
    Http {
        /// Base endpoint URL.
        url: String,
        /// Optional bearer authentication token.
        token: Option<String>,
        /// Allow plaintext `http://` only for loopback hosts.
        allow_loopback_http: bool,
    },
    /// Authenticated LAN peer-to-peer pairing backend.
    Lan {
        /// Peer socket address (`ip:port`).
        addr: String,
        /// 32-character hex shared pairing code.
        pairing_code: String,
    },
}

impl fmt::Debug for SyncBackendChoice {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Local { dir } => f.debug_struct("Local").field("dir", dir).finish(),
            Self::WebDav {
                url,
                token,
                allow_loopback_http,
            } => f
                .debug_struct("WebDav")
                .field("url", url)
                .field("token", &token.as_ref().map(|_| "[REDACTED]"))
                .field("allow_loopback_http", allow_loopback_http)
                .finish(),
            Self::Http {
                url,
                token,
                allow_loopback_http,
            } => f
                .debug_struct("Http")
                .field("url", url)
                .field("token", &token.as_ref().map(|_| "[REDACTED]"))
                .field("allow_loopback_http", allow_loopback_http)
                .finish(),
            Self::Lan { addr, .. } => f
                .debug_struct("Lan")
                .field("addr", addr)
                .field("pairing_code", &"[REDACTED]")
                .finish(),
        }
    }
}

/// Persisted sync initialization and cursor status for a profile.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SyncStatusReport {
    /// Whether sync key and checkpoint files exist for the profile.
    pub initialized: bool,
    /// Target profile identifier.
    pub profile_id: String,
    /// Bound device identifier, if initialized.
    pub device_id: Option<String>,
    /// Highest local segment sequence emitted by this device.
    pub local_seq: u64,
    /// Highest `OrSet` tag counter emitted by this device.
    pub tag_counter: u64,
    /// Per-device highest pulled segment sequence numbers.
    pub pulled_by_device: BTreeMap<String, u64>,
    /// Absolute or relative directory holding the profile sync state.
    pub sync_dir: String,
}

/// Summary emitted after a sync push or pull operation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SyncRunReport {
    /// Completed action (`"push"` or `"pull"`).
    pub action: String,
    /// Selected backend label (`"local"`, `"webdav"`, `"http"`, or `"lan"`).
    pub backend: String,
    /// Target profile identifier.
    pub profile_id: String,
    /// Local device identifier.
    pub device_id: String,
    /// Newly pushed segment sequence number for push actions.
    pub segment_seq: Option<u64>,
    /// Number of remote segments merged for pull actions.
    pub merged_segments: usize,
    /// Updated highest local segment sequence.
    pub local_seq: u64,
    /// Updated per-device pull cursors.
    pub pulled_by_device: BTreeMap<String, u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct PersistedSyncState {
    device_id: String,
    checkpoint: SyncCheckpoint,
}

/// Initialize per-profile encrypted sync state under `<data_dir>/profiles/<profile_id>/sync/`.
///
/// Creates the directory with mode `0o700` and writes key/checkpoint files with mode `0o600` on Unix.
pub fn sync_init(
    data_dir: &Path,
    profile_id: &str,
    device_id: &str,
) -> Result<SyncStatusReport, HostError> {
    validate_profile_id(profile_id)?;
    let sync_dir = profile_sync_dir(data_dir, profile_id);
    ensure_private_dir(&sync_dir)?;

    let key_path = sync_dir.join(SYNC_KEY_FILE);
    let master_key = if path_exists_no_symlink(&key_path)? {
        load_master_key(&key_path)?
    } else {
        let generated =
            MasterSyncKey::generate().map_err(|err| HostError::Entropy(err.to_string()))?;
        write_private_file(&key_path, generated.as_bytes())?;
        generated
    };

    // Validate profile_id and device_id through SyncEngine before persisting.
    let _engine = SyncEngine::new(
        SyncMode::Disabled,
        &master_key,
        profile_id,
        device_id,
        InMemorySyncBackend::new(),
    )
    .map_err(|err| HostError::InvalidParams(err.to_string()))?;

    let state_path = sync_dir.join(SYNC_STATE_FILE);
    let state = if path_exists_no_symlink(&state_path)? {
        let mut existing = load_sync_state(&state_path)?;
        existing.device_id = device_id.to_owned();
        existing
    } else {
        PersistedSyncState {
            device_id: device_id.to_owned(),
            checkpoint: SyncCheckpoint::default(),
        }
    };
    save_sync_state(&state_path, &state)?;

    Ok(status_from_state(profile_id, &sync_dir, Some(&state)))
}

/// Inspect per-profile encrypted sync initialization and checkpoint state.
pub fn sync_status(data_dir: &Path, profile_id: &str) -> Result<SyncStatusReport, HostError> {
    validate_profile_id(profile_id)?;
    let sync_dir = profile_sync_dir(data_dir, profile_id);
    let key_path = sync_dir.join(SYNC_KEY_FILE);
    let state_path = sync_dir.join(SYNC_STATE_FILE);
    if !path_exists_no_symlink(&key_path)? || !path_exists_no_symlink(&state_path)? {
        return Ok(status_from_state(profile_id, &sync_dir, None));
    }
    let state = load_sync_state(&state_path)?;
    Ok(status_from_state(profile_id, &sync_dir, Some(&state)))
}

/// Encrypt and push a profile sync segment to `backend`, persisting the updated checkpoint.
pub fn sync_push(
    data_dir: &Path,
    profile_id: &str,
    backend: SyncBackendChoice,
    now_ms: u64,
) -> Result<SyncRunReport, HostError> {
    execute_sync(data_dir, profile_id, backend, SyncOp::Push, now_ms)
}

/// Pull, decrypt, and merge unseen profile sync segments from `backend`.
pub fn sync_pull(
    data_dir: &Path,
    profile_id: &str,
    backend: SyncBackendChoice,
    now_ms: u64,
) -> Result<SyncRunReport, HostError> {
    execute_sync(data_dir, profile_id, backend, SyncOp::Pull, now_ms)
}

#[derive(Copy, Clone)]
enum SyncOp {
    Push,
    Pull,
}

fn execute_sync(
    data_dir: &Path,
    profile_id: &str,
    backend: SyncBackendChoice,
    op: SyncOp,
    now_ms: u64,
) -> Result<SyncRunReport, HostError> {
    validate_profile_id(profile_id)?;
    let sync_dir = profile_sync_dir(data_dir, profile_id);
    let key_path = sync_dir.join(SYNC_KEY_FILE);
    let state_path = sync_dir.join(SYNC_STATE_FILE);
    if !path_exists_no_symlink(&state_path)? {
        return Err(HostError::InvalidParams(format!(
            "sync not initialized for profile `{profile_id}`; run `axp-browser sync init` first"
        )));
    }

    let master_key = if path_exists_no_symlink(&key_path)? {
        load_master_key(&key_path)?
    } else if matches!(op, SyncOp::Pull) {
        return Err(HostError::InvalidParams(format!(
            "missing sync key `{}` for profile `{profile_id}`; cannot pull without existing key",
            key_path.display()
        )));
    } else {
        HostSubsystems::new(profile_id)?.load_or_create_sync_root_key(profile_id)?
    };
    let mut state = load_sync_state(&state_path)?;

    let report = match backend {
        SyncBackendChoice::Local { dir } => {
            let store =
                LocalDirBackend::new(dir).map_err(|err| HostError::Storage(err.to_string()))?;
            run_sync_with_backend(
                "local",
                profile_id,
                &master_key,
                &mut state,
                store,
                op,
                now_ms,
            )?
        }
        SyncBackendChoice::WebDav {
            url,
            token,
            allow_loopback_http,
        } => {
            let cfg = build_http_config(url, token, allow_loopback_http);
            let store =
                WebDavBackend::new(cfg).map_err(|err| HostError::InvalidParams(err.to_string()))?;
            run_sync_with_backend(
                "webdav",
                profile_id,
                &master_key,
                &mut state,
                store,
                op,
                now_ms,
            )?
        }
        SyncBackendChoice::Http {
            url,
            token,
            allow_loopback_http,
        } => {
            let cfg = build_http_config(url, token, allow_loopback_http);
            let store = SelfHostedHttpBackend::new(cfg)
                .map_err(|err| HostError::InvalidParams(err.to_string()))?;
            run_sync_with_backend(
                "http",
                profile_id,
                &master_key,
                &mut state,
                store,
                op,
                now_ms,
            )?
        }
        SyncBackendChoice::Lan { addr, pairing_code } => {
            let parsed_addr: SocketAddr = addr
                .parse()
                .map_err(|err| HostError::InvalidParams(format!("invalid LAN address: {err}")))?;
            let code = PairingCode::from_hex(&pairing_code)
                .map_err(|err| HostError::InvalidParams(err.to_string()))?;
            let store = LanPairBackend::new(parsed_addr, code);
            run_sync_with_backend(
                "lan",
                profile_id,
                &master_key,
                &mut state,
                store,
                op,
                now_ms,
            )?
        }
    };

    save_sync_state(&state_path, &state)?;
    Ok(report)
}

fn run_sync_with_backend<B: SyncBackend>(
    backend_label: &str,
    profile_id: &str,
    master_key: &MasterSyncKey,
    state: &mut PersistedSyncState,
    backend: B,
    op: SyncOp,
    now_ms: u64,
) -> Result<SyncRunReport, HostError> {
    let mut engine = SyncEngine::new(
        SyncMode::Enabled,
        master_key,
        profile_id,
        &state.device_id,
        backend,
    )
    .map_err(|err| HostError::InvalidParams(err.to_string()))?;
    engine.restore_checkpoint(state.checkpoint.clone());

    let (action, segment_seq, merged_segments) = match op {
        SyncOp::Push => {
            let seg = engine
                .push_delta(now_ms)
                .map_err(|err| HostError::Storage(err.to_string()))?;
            ("push", Some(seg.segment_seq), 0)
        }
        SyncOp::Pull => {
            let merged = engine
                .pull_and_merge(now_ms)
                .map_err(|err| HostError::Storage(err.to_string()))?;
            ("pull", None, merged)
        }
    };

    state.checkpoint = engine.checkpoint();
    Ok(SyncRunReport {
        action: action.to_owned(),
        backend: backend_label.to_owned(),
        profile_id: profile_id.to_owned(),
        device_id: state.device_id.clone(),
        segment_seq,
        merged_segments,
        local_seq: state.checkpoint.local_seq,
        pulled_by_device: state.checkpoint.pulled_by_device.clone(),
    })
}

fn build_http_config(
    url: String,
    token: Option<String>,
    allow_loopback_http: bool,
) -> HttpSyncConfig {
    let mut cfg = HttpSyncConfig::new(url).with_allow_loopback_http(allow_loopback_http);
    if let Some(bearer) = token {
        cfg = cfg.with_bearer_token(bearer);
    }
    cfg
}

fn profile_sync_dir(data_dir: &Path, profile_id: &str) -> PathBuf {
    data_dir.join("profiles").join(profile_id).join("sync")
}

fn status_from_state(
    profile_id: &str,
    sync_dir: &Path,
    state: Option<&PersistedSyncState>,
) -> SyncStatusReport {
    match state {
        Some(saved) => SyncStatusReport {
            initialized: true,
            profile_id: profile_id.to_owned(),
            device_id: Some(saved.device_id.clone()),
            local_seq: saved.checkpoint.local_seq,
            tag_counter: saved.checkpoint.tag_counter,
            pulled_by_device: saved.checkpoint.pulled_by_device.clone(),
            sync_dir: sync_dir.display().to_string(),
        },
        None => SyncStatusReport {
            initialized: false,
            profile_id: profile_id.to_owned(),
            device_id: None,
            local_seq: 0,
            tag_counter: 0,
            pulled_by_device: BTreeMap::new(),
            sync_dir: sync_dir.display().to_string(),
        },
    }
}

fn load_master_key(path: &Path) -> Result<MasterSyncKey, HostError> {
    reject_symlink(path)?;
    let bytes = Zeroizing::new(
        fs::read(path)
            .map_err(|err| HostError::Storage(format!("failed to read sync key: {err}")))?,
    );
    if bytes.len() != SYNC_KEY_LEN {
        return Err(HostError::Storage(format!(
            "invalid sync key length in `{}` (expected {SYNC_KEY_LEN} bytes)",
            path.display()
        )));
    }
    let mut raw = Zeroizing::new([0u8; SYNC_KEY_LEN]);
    raw.copy_from_slice(&bytes);
    Ok(MasterSyncKey::from_bytes(*raw))
}

fn load_sync_state(path: &Path) -> Result<PersistedSyncState, HostError> {
    reject_symlink(path)?;
    let raw = fs::read_to_string(path)
        .map_err(|err| HostError::Storage(format!("failed to read sync state: {err}")))?;
    serde_json::from_str(&raw)
        .map_err(|err| HostError::Storage(format!("invalid sync state JSON: {err}")))
}

fn save_sync_state(path: &Path, state: &PersistedSyncState) -> Result<(), HostError> {
    let encoded = serde_json::to_vec_pretty(state)
        .map_err(|err| HostError::Storage(format!("failed to serialize sync state: {err}")))?;
    write_private_file(path, &encoded)
}

pub(super) fn path_exists_no_symlink(path: &Path) -> Result<bool, HostError> {
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.file_type().is_symlink() => Err(HostError::Storage(format!(
            "refusing symlink path `{}`",
            path.display()
        ))),
        Ok(_) => Ok(true),
        Err(err) if err.kind() == ErrorKind::NotFound => Ok(false),
        Err(err) => Err(HostError::Storage(format!(
            "failed to inspect `{}`: {err}",
            path.display()
        ))),
    }
}

pub(super) fn reject_symlink(path: &Path) -> Result<(), HostError> {
    let _ = path_exists_no_symlink(path)?;
    Ok(())
}

pub(super) fn ensure_private_dir(path: &Path) -> Result<(), HostError> {
    reject_symlink(path)?;
    fs::create_dir_all(path).map_err(|err| {
        HostError::Storage(format!(
            "failed to create directory `{}`: {err}",
            path.display()
        ))
    })?;
    reject_symlink(path)?;
    #[cfg(unix)]
    fs::set_permissions(path, fs::Permissions::from_mode(0o700)).map_err(|err| {
        HostError::Storage(format!(
            "failed to set permissions on `{}`: {err}",
            path.display()
        ))
    })?;
    Ok(())
}

pub(super) fn write_private_file(path: &Path, bytes: &[u8]) -> Result<(), HostError> {
    reject_symlink(path)?;
    let parent = path.parent().ok_or_else(|| {
        HostError::Storage(format!(
            "file path `{}` has no parent directory",
            path.display()
        ))
    })?;
    ensure_private_dir(parent)?;

    let mut nonce = [0u8; 8];
    getrandom::fill(&mut nonce).map_err(|err| HostError::Entropy(err.to_string()))?;
    let suffix = u64::from_le_bytes(nonce);
    let tmp_name = format!(".tmp-{suffix:016x}");
    let tmp_path = parent.join(tmp_name);

    let write_res = (|| -> Result<(), HostError> {
        let mut options = OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        options.mode(0o600);

        let mut file = options.open(&tmp_path).map_err(|err| {
            HostError::Storage(format!(
                "failed to open temp file `{}`: {err}",
                tmp_path.display()
            ))
        })?;
        file.write_all(bytes).map_err(|err| {
            HostError::Storage(format!("failed to write `{}`: {err}", tmp_path.display()))
        })?;
        file.sync_all().map_err(|err| {
            HostError::Storage(format!("failed to sync `{}`: {err}", tmp_path.display()))
        })?;
        drop(file);

        fs::rename(&tmp_path, path).map_err(|err| {
            HostError::Storage(format!("failed to rename `{}`: {err}", path.display()))
        })?;
        Ok(())
    })();

    if write_res.is_err() {
        let _ = fs::remove_file(&tmp_path);
    }
    write_res
}
