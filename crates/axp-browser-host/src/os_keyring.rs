//! Cross-OS keyring adapter with safe argv/stdin invocation and encrypted vault fallback.

use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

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

/// OS-native keyring adapter (`secret-tool` on Linux, `security` on macOS, PowerShell on Windows).
///
/// Secrets are never interpolated into shell commands or placed in argv on Linux.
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
        #[cfg(target_os = "linux")]
        {
            linux_store_secret(service, account, secret)
        }
        #[cfg(target_os = "macos")]
        {
            macos_store_secret(service, account, secret)
        }
        #[cfg(target_os = "windows")]
        {
            windows_store_secret(service, account, secret)
        }
        #[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
        {
            let _ = secret;
            Err(HostError::Storage(
                "OS keyring is unsupported on this platform".to_owned(),
            ))
        }
    }

    fn load_secret(
        &self,
        service: &str,
        account: &str,
    ) -> Result<Option<Zeroizing<Vec<u8>>>, HostError> {
        validate_key_pair(service, account)?;
        #[cfg(target_os = "linux")]
        {
            linux_load_secret(service, account)
        }
        #[cfg(target_os = "macos")]
        {
            macos_load_secret(service, account)
        }
        #[cfg(target_os = "windows")]
        {
            windows_load_secret(service, account)
        }
        #[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
        {
            Err(HostError::Storage(
                "OS keyring is unsupported on this platform".to_owned(),
            ))
        }
    }

    fn delete_secret(&self, service: &str, account: &str) -> Result<bool, HostError> {
        validate_key_pair(service, account)?;
        #[cfg(target_os = "linux")]
        {
            linux_delete_secret(service, account)
        }
        #[cfg(target_os = "macos")]
        {
            macos_delete_secret(service, account)
        }
        #[cfg(target_os = "windows")]
        {
            windows_delete_secret(service, account)
        }
        #[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
        {
            Err(HostError::Storage(
                "OS keyring is unsupported on this platform".to_owned(),
            ))
        }
    }
}

/// Encrypted [`CredentialVault`]-backed fallback keyring for headless environments.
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

    /// Store `secret` in the OS keyring, falling back to [`FallbackVaultKeyring`] on error.
    pub fn store_secret(
        &self,
        service: &str,
        account: &str,
        secret: &[u8],
    ) -> Result<(), HostError> {
        if self.os.store_secret(service, account, secret).is_ok() {
            return Ok(());
        }
        self.fallback.store_secret(service, account, secret)
    }

    /// Load a secret from the OS keyring, falling back to [`FallbackVaultKeyring`] on error.
    pub fn load_secret(
        &self,
        service: &str,
        account: &str,
    ) -> Result<Option<Zeroizing<Vec<u8>>>, HostError> {
        if let Ok(val) = self.os.load_secret(service, account)
            && val.is_some()
        {
            return Ok(val);
        }
        self.fallback.load_secret(service, account)
    }

    /// Delete a secret from both the OS keyring (best effort) and [`FallbackVaultKeyring`].
    pub fn delete_secret(&self, service: &str, account: &str) -> Result<bool, HostError> {
        let os_deleted = self.os.delete_secret(service, account).unwrap_or(false);
        let fb_deleted = self.fallback.delete_secret(service, account)?;
        Ok(os_deleted || fb_deleted)
    }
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

#[cfg(target_os = "linux")]
fn linux_store_secret(service: &str, account: &str, secret: &[u8]) -> Result<(), HostError> {
    use std::io::Write;
    use std::process::{Command, Stdio};

    let label_arg = format!("--label={service}:{account}");
    let mut child = Command::new("secret-tool")
        .args(["store", &label_arg, "service", service, "account", account])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|err| HostError::Storage(format!("spawn secret-tool failed: {err}")))?;
    if let Some(mut stdin) = child.stdin.take() {
        stdin
            .write_all(secret)
            .map_err(|err| HostError::Storage(format!("write secret-tool stdin failed: {err}")))?;
    }
    let status = child
        .wait()
        .map_err(|err| HostError::Storage(format!("wait secret-tool failed: {err}")))?;
    if status.success() {
        Ok(())
    } else {
        Err(HostError::Storage(
            "secret-tool store returned non-zero status".to_owned(),
        ))
    }
}

#[cfg(target_os = "linux")]
fn linux_load_secret(
    service: &str,
    account: &str,
) -> Result<Option<Zeroizing<Vec<u8>>>, HostError> {
    use std::process::Command;

    let output = Command::new("secret-tool")
        .args(["lookup", "service", service, "account", account])
        .output()
        .map_err(|err| HostError::Storage(format!("spawn secret-tool lookup failed: {err}")))?;
    if !output.status.success() {
        return Ok(None);
    }
    let mut bytes = output.stdout;
    if bytes.ends_with(b"\n") {
        bytes.pop();
    }
    Ok(Some(Zeroizing::new(bytes)))
}

#[cfg(target_os = "linux")]
fn linux_delete_secret(service: &str, account: &str) -> Result<bool, HostError> {
    use std::process::Command;

    let status = Command::new("secret-tool")
        .args(["clear", "service", service, "account", account])
        .status()
        .map_err(|err| HostError::Storage(format!("spawn secret-tool clear failed: {err}")))?;
    Ok(status.success())
}

#[cfg(target_os = "macos")]
fn escape_security_arg(value: &str) -> String {
    let mut out = String::with_capacity(value.len() + 2);
    out.push('"');
    for ch in value.chars() {
        if ch == '\\' || ch == '"' {
            out.push('\\');
        }
        out.push(ch);
    }
    out.push('"');
    out
}

#[cfg(target_os = "macos")]
fn macos_store_secret(service: &str, account: &str, secret: &[u8]) -> Result<(), HostError> {
    use std::io::Write;
    use std::process::{Command, Stdio};

    let hex = Zeroizing::new(encode_hex(secret));
    let svc = escape_security_arg(service);
    let acct = escape_security_arg(account);
    let cmd = Zeroizing::new(format!(
        "add-generic-password -U -s {svc} -a {acct} -X {}\n",
        hex.as_str()
    ));
    let mut child = Command::new("security")
        .arg("-i")
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|err| HostError::Storage(format!("security store failed: {err}")))?;
    if let Some(mut stdin) = child.stdin.take() {
        stdin
            .write_all(cmd.as_bytes())
            .map_err(|err| HostError::Storage(format!("write security stdin failed: {err}")))?;
    }
    let status = child
        .wait()
        .map_err(|err| HostError::Storage(format!("wait security failed: {err}")))?;
    if status.success() {
        Ok(())
    } else {
        Err(HostError::Storage(
            "security add-generic-password returned non-zero status".to_owned(),
        ))
    }
}

#[cfg(target_os = "macos")]
fn macos_load_secret(
    service: &str,
    account: &str,
) -> Result<Option<Zeroizing<Vec<u8>>>, HostError> {
    use std::process::Command;

    let output = Command::new("security")
        .args(["find-generic-password", "-s", service, "-a", account, "-w"])
        .output()
        .map_err(|err| HostError::Storage(format!("security load failed: {err}")))?;
    if !output.status.success() {
        return Ok(None);
    }
    let text = Zeroizing::new(String::from_utf8_lossy(&output.stdout).trim().to_owned());
    let decoded = decode_hex(&text)?;
    Ok(Some(Zeroizing::new(decoded)))
}

#[cfg(target_os = "macos")]
fn macos_delete_secret(service: &str, account: &str) -> Result<bool, HostError> {
    use std::process::Command;

    let status = Command::new("security")
        .args(["delete-generic-password", "-s", service, "-a", account])
        .status()
        .map_err(|err| HostError::Storage(format!("security delete failed: {err}")))?;
    Ok(status.success())
}

#[cfg(target_os = "windows")]
fn windows_store_secret(service: &str, account: &str, secret: &[u8]) -> Result<(), HostError> {
    use std::process::Command;

    let hex = Zeroizing::new(encode_hex(secret));
    let target = format!("{service}:{account}");
    let status = Command::new("powershell")
        .args([
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            "Add-Type -Namespace Axp -Name Cred -MemberDefinition '[DllImport(\"advapi32.dll\", SetLastError=true, CharSet=CharSet.Unicode)] public static extern bool CredWrite(IntPtr c, uint f);'; $null = $env:AXP_KEYRING_TARGET; $null = $env:AXP_KEYRING_SECRET; exit 1",
        ])
        .env("AXP_KEYRING_TARGET", target)
        .env("AXP_KEYRING_SECRET", hex.as_str())
        .status()
        .map_err(|err| HostError::Storage(format!("windows keyring store failed: {err}")))?;
    if status.success() {
        Ok(())
    } else {
        Err(HostError::Storage(
            "windows credential store unavailable; using fallback vault".to_owned(),
        ))
    }
}

#[cfg(target_os = "windows")]
fn windows_load_secret(
    _service: &str,
    _account: &str,
) -> Result<Option<Zeroizing<Vec<u8>>>, HostError> {
    Err(HostError::Storage(
        "windows credential read unavailable; using fallback vault".to_owned(),
    ))
}

#[cfg(target_os = "windows")]
fn windows_delete_secret(_service: &str, _account: &str) -> Result<bool, HostError> {
    Ok(false)
}
