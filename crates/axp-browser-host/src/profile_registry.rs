//! Multi-profile container registry isolating cookies, web storage, receipts, and transfers.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex as StdMutex};
use std::time::{SystemTime, UNIX_EPOCH};

use axp_browser_net::{CookieJar, PartitionedStorage, TransferBroker, TransferLimits};
use tokio::sync::Mutex;

use crate::error::HostError;
use crate::receipts::ReceiptLedger;
use crate::server::{encode_hex, validate_profile_id};

const EPHEMERAL_PREFIX: &str = "ephemeral:";
static TEMP_DIR_COUNTER: AtomicU64 = AtomicU64::new(0);

/// Storage durability class for a browser profile container.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProfileKind {
    /// Persistent profile backed by on-disk stores when a `data_dir` is configured.
    Persistent,
    /// Ephemeral container that keeps all cookies, storage, and receipts in memory
    /// and removes its temporary transfer directory when dropped.
    Disposable,
}

/// Validate either a persistent profile id (`[a-z0-9_-]{1,64}`) or an ephemeral
/// container id (`ephemeral:<id>` where `<id>` satisfies [`validate_profile_id`]).
pub fn validate_profile_id_or_ephemeral(profile_id: &str) -> Result<ProfileKind, HostError> {
    if let Some(suffix) = profile_id.strip_prefix(EPHEMERAL_PREFIX) {
        validate_profile_id(suffix)?;
        return Ok(ProfileKind::Disposable);
    }
    validate_profile_id(profile_id)?;
    Ok(ProfileKind::Persistent)
}

/// Isolated storage, cookie, receipt, and transfer state owned by one profile container.
pub struct ProfileContext {
    /// Validated profile identifier (persistent name or `ephemeral:<id>`).
    pub profile_id: String,
    /// Whether this profile is persistent or disposable.
    pub kind: ProfileKind,
    /// Per-profile cookie jar shared across renderer processes in this profile.
    pub cookie_jar: Arc<StdMutex<CookieJar>>,
    /// Per-profile partitioned web storage (`localStorage`).
    pub web_storage: Option<Arc<PartitionedStorage>>,
    /// Per-profile durable or in-memory action receipt ledger.
    pub receipts: Arc<ReceiptLedger>,
    /// Per-profile broker for staged downloads and uploads.
    pub transfer_broker: Arc<Mutex<TransferBroker>>,
    /// Host-allowlisted upload root directory for this profile.
    pub upload_root: PathBuf,
    /// On-disk profile directory under `<data_dir>/profiles/<id>`, if persistent and backed by disk.
    pub profile_dir: Option<PathBuf>,
    disposable_temp_dir: Option<PathBuf>,
}

impl ProfileContext {
    /// Construct a [`ProfileContext`] from caller-supplied resources.
    #[allow(clippy::too_many_arguments)]
    #[must_use]
    pub fn from_parts(
        profile_id: String,
        kind: ProfileKind,
        cookie_jar: Arc<StdMutex<CookieJar>>,
        web_storage: Option<Arc<PartitionedStorage>>,
        receipts: Arc<ReceiptLedger>,
        transfer_broker: Arc<Mutex<TransferBroker>>,
        upload_root: PathBuf,
        profile_dir: Option<PathBuf>,
    ) -> Self {
        Self {
            profile_id,
            kind,
            cookie_jar,
            web_storage,
            receipts,
            transfer_broker,
            upload_root,
            profile_dir,
            disposable_temp_dir: None,
        }
    }

    fn open_in_memory(
        profile_id: String,
        kind: ProfileKind,
        cookie_jar: Option<Arc<StdMutex<CookieJar>>>,
    ) -> Result<Self, HostError> {
        let cookie_jar = cookie_jar.unwrap_or_else(|| Arc::new(StdMutex::new(CookieJar::new())));
        let web_storage = Some(Arc::new(
            PartitionedStorage::in_memory().map_err(|err| HostError::Storage(err.to_string()))?,
        ));
        let receipts = Arc::new(ReceiptLedger::in_memory()?);
        let temp_dir = default_transfer_root()?;
        let upload_root = temp_dir.join("uploads");
        if let Err(err) = create_dir_0700(&upload_root) {
            let _ = std::fs::remove_dir_all(&temp_dir);
            return Err(err);
        }
        let broker = match TransferBroker::new(temp_dir.clone(), TransferLimits::default()) {
            Ok(broker) => broker,
            Err(err) => {
                let _ = std::fs::remove_dir_all(&temp_dir);
                return Err(HostError::Storage(err.to_string()));
            }
        };
        let transfer_broker = Arc::new(Mutex::new(broker));
        Ok(Self {
            profile_id,
            kind,
            cookie_jar,
            web_storage,
            receipts,
            transfer_broker,
            upload_root,
            profile_dir: None,
            disposable_temp_dir: Some(temp_dir),
        })
    }

    fn open_persistent_at(data_dir: &Path, profile_id: String) -> Result<Self, HostError> {
        let profiles_dir = data_dir.join("profiles");
        let profile_dir = profiles_dir.join(&profile_id);
        let transfers_dir = profile_dir.join("transfers");
        let upload_root = transfers_dir.join("uploads");

        for dir in [
            data_dir,
            profiles_dir.as_path(),
            profile_dir.as_path(),
            transfers_dir.as_path(),
            upload_root.as_path(),
        ] {
            create_dir_0700(dir)?;
        }

        let cookies_path = profile_dir.join("cookies.redb");
        let webstorage_path = profile_dir.join("webstorage.redb");
        let receipts_path = profile_dir.join("receipts.redb");

        let jar = CookieJar::open_persistent(&cookies_path, &profile_id)
            .map_err(|err| HostError::Storage(err.to_string()))?;
        let web_storage = PartitionedStorage::open(&webstorage_path)
            .map_err(|err| HostError::Storage(err.to_string()))?;
        let receipts = ReceiptLedger::open(&receipts_path)?;
        let _recovered = receipts.recover_in_flight()?;
        let transfer_broker = TransferBroker::new(transfers_dir, TransferLimits::default())
            .map_err(|err| HostError::Storage(err.to_string()))?;

        Ok(Self {
            profile_id,
            kind: ProfileKind::Persistent,
            cookie_jar: Arc::new(StdMutex::new(jar)),
            web_storage: Some(Arc::new(web_storage)),
            receipts: Arc::new(receipts),
            transfer_broker: Arc::new(Mutex::new(transfer_broker)),
            upload_root,
            profile_dir: Some(profile_dir),
            disposable_temp_dir: None,
        })
    }
}

impl Drop for ProfileContext {
    fn drop(&mut self) {
        if self.profile_dir.is_none()
            && let Some(dir) = self.disposable_temp_dir.take()
        {
            let _ = std::fs::remove_dir_all(dir);
        }
    }
}

/// Thread-safe registry mapping profile identifiers to isolated [`ProfileContext`] containers.
pub struct ProfileRegistry {
    data_dir: Option<PathBuf>,
    default_profile_id: String,
    seeded_default_jar: Option<Arc<StdMutex<CookieJar>>>,
    profiles: StdMutex<HashMap<String, Arc<ProfileContext>>>,
    init_locks: StdMutex<HashMap<String, Arc<StdMutex<()>>>>,
}

impl ProfileRegistry {
    /// Construct an in-memory [`ProfileRegistry`] seeded with `default_profile_id`.
    pub fn in_memory(default_profile_id: impl Into<String>) -> Result<Self, HostError> {
        let default_profile_id = default_profile_id.into();
        let kind = validate_profile_id_or_ephemeral(&default_profile_id)?;
        let ctx = Arc::new(ProfileContext::open_in_memory(
            default_profile_id.clone(),
            kind,
            None,
        )?);
        Ok(Self::with_default_context(None, ctx))
    }

    /// Construct a lazy in-memory [`ProfileRegistry`] that reuses `cookie_jar` when
    /// `default_profile_id` is first opened via [`Self::get_or_open`].
    #[must_use]
    pub fn lazy_in_memory(
        default_profile_id: impl Into<String>,
        cookie_jar: Arc<StdMutex<CookieJar>>,
    ) -> Self {
        Self {
            data_dir: None,
            default_profile_id: default_profile_id.into(),
            seeded_default_jar: Some(cookie_jar),
            profiles: StdMutex::new(HashMap::new()),
            init_locks: StdMutex::new(HashMap::new()),
        }
    }

    /// Construct a disk-backed [`ProfileRegistry`] rooted at `data_dir` and seeded with
    /// `default_profile_id`.
    pub fn with_data_dir(
        data_dir: PathBuf,
        default_profile_id: impl Into<String>,
    ) -> Result<Self, HostError> {
        let default_profile_id = default_profile_id.into();
        let kind = validate_profile_id_or_ephemeral(&default_profile_id)?;
        let ctx = match kind {
            ProfileKind::Persistent => Arc::new(ProfileContext::open_persistent_at(
                &data_dir,
                default_profile_id.clone(),
            )?),
            ProfileKind::Disposable => Arc::new(ProfileContext::open_in_memory(
                default_profile_id.clone(),
                ProfileKind::Disposable,
                None,
            )?),
        };
        Ok(Self::with_default_context(Some(data_dir), ctx))
    }

    /// Construct a [`ProfileRegistry`] seeded with an already-opened default [`ProfileContext`].
    #[must_use]
    pub fn with_default_context(data_dir: Option<PathBuf>, context: Arc<ProfileContext>) -> Self {
        let default_profile_id = context.profile_id.clone();
        let mut map = HashMap::new();
        map.insert(default_profile_id.clone(), context);
        Self {
            data_dir,
            default_profile_id,
            seeded_default_jar: None,
            profiles: StdMutex::new(map),
            init_locks: StdMutex::new(HashMap::new()),
        }
    }

    /// Return the default profile identifier for this registry.
    #[must_use]
    pub fn default_profile_id(&self) -> &str {
        &self.default_profile_id
    }

    /// Return the cached [`ProfileContext`] for `profile_id`, or open a new isolated container.
    ///
    /// Initialization is serialized per `profile_id` so concurrent callers for the same
    /// persistent profile share one opened handle while unrelated profiles open concurrently.
    /// Disposable ids (`ephemeral:<id>`) never write under `data_dir` and remove their temporary
    /// transfer directory when the last [`Arc<ProfileContext>`] is dropped.
    pub fn get_or_open(&self, profile_id: &str) -> Result<Arc<ProfileContext>, HostError> {
        let kind = validate_profile_id_or_ephemeral(profile_id)?;
        if let Some(existing) = self.lookup_profile(profile_id)? {
            return Ok(existing);
        }

        let init_lock = self.profile_init_lock(profile_id)?;
        let _init_guard = init_lock
            .lock()
            .map_err(|_| HostError::Server("profile init lock poisoned".to_owned()))?;
        if let Some(existing) = self.lookup_profile(profile_id)? {
            return Ok(existing);
        }

        let created = match (kind, self.data_dir.as_deref()) {
            (ProfileKind::Persistent, Some(dir)) => Arc::new(ProfileContext::open_persistent_at(
                dir,
                profile_id.to_owned(),
            )?),
            (ProfileKind::Persistent, None) | (ProfileKind::Disposable, _) => {
                let seeded = (profile_id == self.default_profile_id)
                    .then(|| self.seeded_default_jar.as_ref().map(Arc::clone))
                    .flatten();
                Arc::new(ProfileContext::open_in_memory(
                    profile_id.to_owned(),
                    kind,
                    seeded,
                )?)
            }
        };

        let mut map = self
            .profiles
            .lock()
            .map_err(|_| HostError::Server("profile registry lock poisoned".to_owned()))?;
        if let Some(existing) = map.get(profile_id) {
            return Ok(Arc::clone(existing));
        }
        map.insert(profile_id.to_owned(), Arc::clone(&created));
        Ok(created)
    }

    fn lookup_profile(&self, profile_id: &str) -> Result<Option<Arc<ProfileContext>>, HostError> {
        let map = self
            .profiles
            .lock()
            .map_err(|_| HostError::Server("profile registry lock poisoned".to_owned()))?;
        Ok(map.get(profile_id).cloned())
    }

    fn profile_init_lock(&self, profile_id: &str) -> Result<Arc<StdMutex<()>>, HostError> {
        let mut locks = self
            .init_locks
            .lock()
            .map_err(|_| HostError::Server("profile init map lock poisoned".to_owned()))?;
        Ok(Arc::clone(
            locks
                .entry(profile_id.to_owned())
                .or_insert_with(|| Arc::new(StdMutex::new(()))),
        ))
    }

    /// Open a fresh disposable container named `ephemeral:<16-hex-chars>`.
    pub fn open_disposable(&self) -> Result<Arc<ProfileContext>, HostError> {
        let mut raw = [0u8; 8];
        getrandom::fill(&mut raw).map_err(|err| HostError::Entropy(err.to_string()))?;
        let profile_id = format!("{EPHEMERAL_PREFIX}{}", encode_hex(&raw));
        self.get_or_open(&profile_id)
    }

    /// Remove `profile_id` from the registry and return its context if it was open.
    pub fn close_profile(&self, profile_id: &str) -> Option<Arc<ProfileContext>> {
        self.profiles.lock().ok()?.remove(profile_id)
    }

    /// Return `true` when `profile_id` is currently registered.
    #[must_use]
    pub fn contains(&self, profile_id: &str) -> bool {
        self.profiles
            .lock()
            .ok()
            .is_some_and(|map| map.contains_key(profile_id))
    }

    /// Return all currently registered profile identifiers in sorted order.
    #[must_use]
    pub fn list_ids(&self) -> Vec<String> {
        let Ok(map) = self.profiles.lock() else {
            return Vec::new();
        };
        let mut ids: Vec<String> = map.keys().cloned().collect();
        ids.sort();
        ids
    }
}

pub(crate) fn create_dir_0700(path: &Path) -> Result<(), HostError> {
    match std::fs::symlink_metadata(path) {
        Ok(meta) => {
            if meta.file_type().is_symlink() {
                return Err(HostError::Storage(format!(
                    "refusing to use symlink directory at {}",
                    path.display()
                )));
            }
            if !meta.is_dir() {
                return Err(HostError::Storage(format!(
                    "expected directory at {}",
                    path.display()
                )));
            }
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt as _;
                let mode = meta.permissions().mode() & 0o777;
                if mode != 0o700 {
                    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700))
                        .map_err(|err| HostError::Storage(err.to_string()))?;
                }
            }
            return Ok(());
        }
        Err(err) if err.kind() != std::io::ErrorKind::NotFound => {
            return Err(HostError::Storage(err.to_string()));
        }
        Err(_) => {}
    }
    let mut builder = std::fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt as _;
        builder.mode(0o700);
    }
    builder
        .create(path)
        .map_err(|err| HostError::Storage(err.to_string()))
}

/// Directory that is removed, with its contents, when this value is dropped.
pub(crate) struct TempDirGuard(pub(crate) PathBuf);

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Open the configured transfer directory, or make a temporary one owned by the returned guard.
pub(crate) fn open_transfer_root(
    configured: Option<PathBuf>,
) -> Result<(PathBuf, Option<TempDirGuard>), HostError> {
    if let Some(root) = configured {
        create_dir_0700(&root)?;
        return Ok((root, None));
    }
    let root = default_transfer_root()?;
    Ok((root.clone(), Some(TempDirGuard(root))))
}

pub(crate) fn default_transfer_root() -> Result<PathBuf, HostError> {
    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |dur| dur.as_nanos());
    let seq = TEMP_DIR_COUNTER.fetch_add(1, Ordering::Relaxed);
    let path = std::env::temp_dir().join(format!(
        "axp-browser-transfers-{}-{nonce}-{seq}",
        std::process::id()
    ));
    create_dir_0700(&path)?;
    Ok(path)
}
