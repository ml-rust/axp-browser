//! Atomic, symlink-safe filesystem helpers shared by browser persistence stores.

use std::fs::{self, OpenOptions};
use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use crate::error::ProtoError;

/// Monotonic counter ensuring unique temporary filenames within a process.
static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

/// Check that `path` is not a symlink.
///
/// Returns `Ok(true)` if `path` exists and is not a symlink, `Ok(false)` if it
/// does not exist, and `Err(ProtoError::SymlinkRejected)` if it is a symlink.
pub fn check_path_not_symlink(path: &Path) -> Result<bool, ProtoError> {
    match fs::symlink_metadata(path) {
        Ok(meta) => {
            if meta.file_type().is_symlink() {
                return Err(ProtoError::SymlinkRejected(path.display().to_string()));
            }
            Ok(true)
        }
        Err(err) if err.kind() == ErrorKind::NotFound => Ok(false),
        Err(err) => Err(ProtoError::Io(err.to_string())),
    }
}

/// Construct a unique temporary file path inside `data_dir` with `prefix`.
#[must_use]
pub fn unique_temp_path(data_dir: &Path, prefix: &str) -> PathBuf {
    let pid = std::process::id();
    let seq = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    data_dir.join(format!("{prefix}{pid}.{seq}"))
}

/// Atomically create a new file at `temp_path` (mode `0o600` on Unix), write
/// `payload`, and `fsync` the file descriptor.
pub fn write_and_sync_temp(temp_path: &Path, payload: &[u8]) -> Result<(), ProtoError> {
    let mut opts = OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let mut file = opts
        .open(temp_path)
        .map_err(|err| ProtoError::Io(err.to_string()))?;
    file.write_all(payload)
        .map_err(|err| ProtoError::Io(err.to_string()))?;
    file.sync_all()
        .map_err(|err| ProtoError::Io(err.to_string()))
}
