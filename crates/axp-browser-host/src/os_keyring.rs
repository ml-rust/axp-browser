//! Native cross-OS keyring adapter powered by `keyring` with encrypted vault fallback.

use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use zeroize::Zeroizing;

use crate::error::HostError;
use crate::vault::CredentialVault;

const FALLBACK_ORIGIN: &str = "https://keyring.axp.local";
const FALLBACK_EPOCH: u64 = 0;

/// Backend storing, loading, and deleting small secrets keyed by `(service, account)`.
pub trait KeyringBackend: Send + Sync {
    /// Persist `secret` under `(service, account)`.
    fn store_secret(&self, service: &str, account: &str, secret: &[u8]) -> Result<(), HostError>;

    /// Load the secret stored under `(service, account)`, or `Ok(None)` if absent.
    fn load_secret(
        &self,
        service: &str,
        account: &str,
    ) -> Result<Option<Zeroizing<Vec<u8>>>, HostError>;

    /// Delete the secret stored under `(service, account)`. Returns `true` if one existed.
    fn delete_secret(&self, service: &str, account: &str) -> Result<bool, HostError>;
}

/// Native OS keyring adapter (`windows-native`, `apple-native`, `sync-secret-service`).
///
/// Invokes platform credential APIs directly via `keyring` with zero subprocess spawns.
#[derive(Default, Clone, Copy)]
pub struct OsKeyringBackend;

impl fmt::Debug for OsKeyringBackend {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("OsKeyringBackend")
            .field("backend", &"[REDACTED]")
            .finish()
    }
}

impl KeyringBackend for OsKeyringBackend {
    fn store_secret(&self, service: &str, account: &str, secret: &[u8]) -> Result<(), HostError> {
        validate_key_pair(service, account)?;
        native_store_secret(service, account, secret)
    }

    fn load_secret(
        &self,
        service: &str,
        account: &str,
    ) -> Result<Option<Zeroizing<Vec<u8>>>, HostError> {
        validate_key_pair(service, account)?;
        native_load_secret(service, account)
    }

    fn delete_secret(&self, service: &str, account: &str) -> Result<bool, HostError> {
        validate_key_pair(service, account)?;
        native_delete_secret(service, account)
    }
}

/// Encrypted [`CredentialVault`]-backed fallback keyring for headless environments
/// or hosts where the OS keyring service is unavailable.
pub struct FallbackVaultKeyring {
    vault: Mutex<CredentialVault>,
    path: Option<PathBuf>,
}

impl fmt::Debug for FallbackVaultKeyring {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("FallbackVaultKeyring")
            .field("path", &self.path)
            .field("vault", &"[REDACTED]")
            .finish()
    }
}

impl FallbackVaultKeyring {
    /// Open or create a persistent encrypted fallback keyring at `path` with `0o600` permissions.
    pub fn open(path: &Path, master_key: Zeroizing<[u8; 32]>) -> Result<Self, HostError> {
        match std::fs::symlink_metadata(path) {
            Ok(meta) => {
                if meta.file_type().is_symlink() {
                    return Err(HostError::Storage(format!(
                        "refusing to open symlink fallback keyring: {}",
                        path.display()
                    )));
                }
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                #[cfg(unix)]
                {
                    use std::os::unix::fs::OpenOptionsExt;
                    std::fs::OpenOptions::new()
                        .write(true)
                        .create_new(true)
                        .mode(0o600)
                        .open(path)
                        .map_err(|create_err| {
                            HostError::Storage(format!("create fallback keyring: {create_err}"))
                        })?;
                }
            }
            Err(err) => {
                return Err(HostError::Storage(format!("stat fallback keyring: {err}")));
            }
        }
        let vault = CredentialVault::open(path, master_key)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let perms = std::fs::Permissions::from_mode(0o600);
            std::fs::set_permissions(path, perms)
                .map_err(|err| HostError::Storage(format!("chmod fallback keyring: {err}")))?;
        }
        Ok(Self {
            vault: Mutex::new(vault),
            path: Some(path.to_path_buf()),
        })
    }

    /// Create an ephemeral in-memory encrypted fallback keyring for tests.
    pub fn in_memory(master_key: Zeroizing<[u8; 32]>) -> Result<Self, HostError> {
        let vault = CredentialVault::in_memory(master_key)?;
        Ok(Self {
            vault: Mutex::new(vault),
            path: None,
        })
    }
}

impl KeyringBackend for FallbackVaultKeyring {
    fn store_secret(&self, service: &str, account: &str, secret: &[u8]) -> Result<(), HostError> {
        validate_key_pair(service, account)?;
        let encoded = encode_hex(secret);
        let vault = self
            .vault
            .lock()
            .map_err(|_| HostError::Storage("fallback keyring mutex poisoned".to_owned()))?;
        vault.put(service, FALLBACK_ORIGIN, account, account, &encoded)
    }

    fn load_secret(
        &self,
        service: &str,
        account: &str,
    ) -> Result<Option<Zeroizing<Vec<u8>>>, HostError> {
        validate_key_pair(service, account)?;
        let vault = self
            .vault
            .lock()
            .map_err(|_| HostError::Storage("fallback keyring mutex poisoned".to_owned()))?;
        let Some(entry) = vault.get_for_fill(
            service,
            FALLBACK_ORIGIN,
            account,
            true,
            FALLBACK_EPOCH,
            FALLBACK_EPOCH,
        )?
        else {
            return Ok(None);
        };
        let bytes = decode_hex(&entry.password)?;
        Ok(Some(Zeroizing::new(bytes)))
    }

    fn delete_secret(&self, service: &str, account: &str) -> Result<bool, HostError> {
        validate_key_pair(service, account)?;
        let vault = self
            .vault
            .lock()
            .map_err(|_| HostError::Storage("fallback keyring mutex poisoned".to_owned()))?;
        vault.delete(service, FALLBACK_ORIGIN, account)
    }
}

/// Keyring coordinator that prefers the OS keyring and falls back to [`FallbackVaultKeyring`].
pub struct KeyringManager {
    os: Box<dyn KeyringBackend>,
    fallback: FallbackVaultKeyring,
}

impl fmt::Debug for KeyringManager {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("KeyringManager")
            .field("os", &"[REDACTED]")
            .field("fallback", &self.fallback)
            .finish()
    }
}

impl KeyringManager {
    /// Construct a manager using [`OsKeyringBackend`] with the provided encrypted `fallback`.
    #[must_use]
    pub fn new(fallback: FallbackVaultKeyring) -> Self {
        Self {
            os: Box::new(OsKeyringBackend),
            fallback,
        }
    }

    /// Construct a manager with an explicit OS backend override (used by unit tests).
    #[must_use]
    pub fn with_backends(os: Box<dyn KeyringBackend>, fallback: FallbackVaultKeyring) -> Self {
        Self { os, fallback }
    }

    /// Store `secret` in the OS keyring, falling back to [`FallbackVaultKeyring`] when
    /// the OS keyring is unavailable.
    pub fn store_secret(
        &self,
        service: &str,
        account: &str,
        secret: &[u8],
    ) -> Result<(), HostError> {
        match self.os.store_secret(service, account, secret) {
            Ok(()) => Ok(()),
            Err(err) => {
                eprintln!("keyring_fallback event=store reason={err}");
                self.fallback.store_secret(service, account, secret)
            }
        }
    }

    /// Load a secret from the OS keyring, falling back to [`FallbackVaultKeyring`] when
    /// absent or when the OS keyring is unavailable.
    pub fn load_secret(
        &self,
        service: &str,
        account: &str,
    ) -> Result<Option<Zeroizing<Vec<u8>>>, HostError> {
        match self.os.load_secret(service, account) {
            Ok(Some(val)) => Ok(Some(val)),
            Ok(None) => self.fallback.load_secret(service, account),
            Err(err) => {
                eprintln!("keyring_fallback event=load reason={err}");
                self.fallback.load_secret(service, account)
            }
        }
    }

    /// Delete a secret from both the OS keyring (best effort) and [`FallbackVaultKeyring`].
    pub fn delete_secret(&self, service: &str, account: &str) -> Result<bool, HostError> {
        let os_deleted = self.os.delete_secret(service, account).unwrap_or(false);
        let fb_deleted = self.fallback.delete_secret(service, account)?;
        Ok(os_deleted || fb_deleted)
    }

    /// Run [`Self::store_secret`] on Tokio's blocking pool so async callers never block the reactor.
    pub async fn store_secret_async(
        self: &Arc<Self>,
        service: String,
        account: String,
        secret: Zeroizing<Vec<u8>>,
    ) -> Result<(), HostError> {
        let mgr = Arc::clone(self);
        tokio::task::spawn_blocking(move || mgr.store_secret(&service, &account, &secret))
            .await
            .map_err(|err| HostError::Storage(format!("keyring blocking task failed: {err}")))?
    }

    /// Run [`Self::load_secret`] on Tokio's blocking pool so async callers never block the reactor.
    pub async fn load_secret_async(
        self: &Arc<Self>,
        service: String,
        account: String,
    ) -> Result<Option<Zeroizing<Vec<u8>>>, HostError> {
        let mgr = Arc::clone(self);
        tokio::task::spawn_blocking(move || mgr.load_secret(&service, &account))
            .await
            .map_err(|err| HostError::Storage(format!("keyring blocking task failed: {err}")))?
    }

    /// Run [`Self::delete_secret`] on Tokio's blocking pool so async callers never block the reactor.
    pub async fn delete_secret_async(
        self: &Arc<Self>,
        service: String,
        account: String,
    ) -> Result<bool, HostError> {
        let mgr = Arc::clone(self);
        tokio::task::spawn_blocking(move || mgr.delete_secret(&service, &account))
            .await
            .map_err(|err| HostError::Storage(format!("keyring blocking task failed: {err}")))?
    }
}

#[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
fn native_store_secret(service: &str, account: &str, secret: &[u8]) -> Result<(), HostError> {
    let entry = keyring::Entry::new(service, account)
        .map_err(|err| HostError::Storage(format!("os keyring entry error: {err}")))?;
    entry
        .set_secret(secret)
        .map_err(|err| HostError::Storage(format!("os keyring store failed: {err}")))
}

#[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
fn native_store_secret(_service: &str, _account: &str, _secret: &[u8]) -> Result<(), HostError> {
    Err(HostError::Storage(
        "OS keyring is unsupported on this platform".to_owned(),
    ))
}

#[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
fn native_load_secret(
    service: &str,
    account: &str,
) -> Result<Option<Zeroizing<Vec<u8>>>, HostError> {
    let entry = keyring::Entry::new(service, account)
        .map_err(|err| HostError::Storage(format!("os keyring entry error: {err}")))?;
    match entry.get_secret() {
        Ok(bytes) => Ok(Some(Zeroizing::new(bytes))),
        Err(keyring::Error::NoEntry) => Ok(None),
        Err(err) => Err(HostError::Storage(format!("os keyring load failed: {err}"))),
    }
}

#[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
fn native_load_secret(
    _service: &str,
    _account: &str,
) -> Result<Option<Zeroizing<Vec<u8>>>, HostError> {
    Err(HostError::Storage(
        "OS keyring is unsupported on this platform".to_owned(),
    ))
}

#[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
fn native_delete_secret(service: &str, account: &str) -> Result<bool, HostError> {
    let entry = keyring::Entry::new(service, account)
        .map_err(|err| HostError::Storage(format!("os keyring entry error: {err}")))?;
    match entry.delete_credential() {
        Ok(()) => Ok(true),
        Err(keyring::Error::NoEntry) => Ok(false),
        Err(err) => Err(HostError::Storage(format!(
            "os keyring delete failed: {err}"
        ))),
    }
}

#[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
fn native_delete_secret(_service: &str, _account: &str) -> Result<bool, HostError> {
    Err(HostError::Storage(
        "OS keyring is unsupported on this platform".to_owned(),
    ))
}

fn validate_key_pair(service: &str, account: &str) -> Result<(), HostError> {
    if service.trim().is_empty()
        || service.trim_start().starts_with('-')
        || service.contains('\0')
        || service.chars().any(char::is_control)
    {
        return Err(HostError::InvalidParams(
            "keyring service must be non-empty, not start with '-', and contain no control characters"
                .to_owned(),
        ));
    }
    if account.trim().is_empty()
        || account.trim_start().starts_with('-')
        || account.contains('\0')
        || account.chars().any(char::is_control)
    {
        return Err(HostError::InvalidParams(
            "keyring account must be non-empty, not start with '-', and contain no control characters"
                .to_owned(),
        ));
    }
    Ok(())
}

fn encode_hex(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}

fn decode_hex(s: &str) -> Result<Vec<u8>, HostError> {
    if !s.len().is_multiple_of(2) {
        return Err(HostError::Storage(
            "corrupt fallback keyring hex".to_owned(),
        ));
    }
    let mut out = Vec::with_capacity(s.len() / 2);
    for chunk in s.as_bytes().as_chunks::<2>().0 {
        let hi = hex_nibble(chunk[0])?;
        let lo = hex_nibble(chunk[1])?;
        out.push((hi << 4) | lo);
    }
    Ok(out)
}

fn hex_nibble(b: u8) -> Result<u8, HostError> {
    match b {
        b'0'..=b'9' => Ok(b - b'0'),
        b'a'..=b'f' => Ok(b - b'a' + 10),
        b'A'..=b'F' => Ok(b - b'A' + 10),
        _ => Err(HostError::Storage(
            "invalid hex byte in fallback keyring".to_owned(),
        )),
    }
}
