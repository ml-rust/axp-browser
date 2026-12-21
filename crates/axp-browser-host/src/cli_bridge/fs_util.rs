//! Private directory and atomic file helpers shared across CLI bridge modules.

use std::fs::{self, OpenOptions};
use std::io::{ErrorKind, Write};
#[cfg(unix)]
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::Path;

use crate::error::HostError;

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
