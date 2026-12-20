//! Per-profile persistent storage layout and atomic legacy `storage.redb` migration.

use std::fs::{self, DirBuilder, File, OpenOptions};
use std::io::{self, ErrorKind};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use axp_browser_host::validate_profile_id;

static TMP_COUNTER: AtomicU64 = AtomicU64::new(0);

/// Resolved filesystem paths under `<data_dir>/profiles/<profile>/`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProfileStorageLayout {
    /// Root directory for this profile (`<data_dir>/profiles/<profile>`).
    pub profile_dir: PathBuf,
    /// Persistent cookie store path (`cookies.redb`).
    pub cookies_path: PathBuf,
    /// Persistent `localStorage` path (`webstorage.redb`).
    pub webstorage_path: PathBuf,
    /// Durable action receipt ledger path (`receipts.redb`).
    pub receipts_path: PathBuf,
    /// Host-owned staging root for downloads and uploads (`transfers/`).
    pub transfers_dir: PathBuf,
}

/// Prepare the `0o700` non-symlink per-profile directory layout and migrate legacy databases.
///
/// Legacy `<data_dir>/storage.redb` migrates to `<profile_dir>/cookies.redb` and legacy
/// `<data_dir>/webstorage.redb` migrates to `<profile_dir>/webstorage.redb` when the destination
/// does not already exist. Each migrated legacy file is renamed to `<name>.bak` when that backup
/// path does not already exist.
pub fn prepare_profile_storage(
    data_dir: &Path,
    profile: &str,
) -> Result<ProfileStorageLayout, String> {
    validate_profile_id(profile).map_err(|err| err.to_string())?;

    let profiles_dir = data_dir.join("profiles");
    let profile_dir = profiles_dir.join(profile);
    let transfers_dir = profile_dir.join("transfers");
    let uploads_dir = transfers_dir.join("uploads");

    for dir in [
        data_dir,
        profiles_dir.as_path(),
        profile_dir.as_path(),
        transfers_dir.as_path(),
        uploads_dir.as_path(),
    ] {
        ensure_dir_0700(dir)?;
    }

    let layout = ProfileStorageLayout {
        cookies_path: profile_dir.join("cookies.redb"),
        webstorage_path: profile_dir.join("webstorage.redb"),
        receipts_path: profile_dir.join("receipts.redb"),
        profile_dir,
        transfers_dir,
    };

    migrate_legacy_file(&data_dir.join("storage.redb"), &layout.cookies_path)?;
    migrate_legacy_file(&data_dir.join("webstorage.redb"), &layout.webstorage_path)?;

    Ok(layout)
}

fn ensure_dir_0700(path: &Path) -> Result<(), String> {
    match fs::symlink_metadata(path) {
        Ok(meta) => {
            if meta.file_type().is_symlink() {
                return Err(format!(
                    "refusing to use symlink directory at {}",
                    path.display()
                ));
            }
            if !meta.is_dir() {
                return Err(format!("expected directory at {}", path.display()));
            }
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt as _;
                let mode = meta.permissions().mode() & 0o777;
                if mode != 0o700 {
                    fs::set_permissions(path, fs::Permissions::from_mode(0o700)).map_err(
                        |err| {
                            format!(
                                "failed to set 0700 permissions on {}: {err}",
                                path.display()
                            )
                        },
                    )?;
                }
            }
            return Ok(());
        }
        Err(err) if err.kind() != ErrorKind::NotFound => {
            return Err(format!(
                "failed to inspect directory {}: {err}",
                path.display()
            ));
        }
        Err(_) => {}
    }
    let mut builder = DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt as _;
        builder.mode(0o700);
    }
    builder
        .create(path)
        .map_err(|err| format!("failed to create directory {}: {err}", path.display()))
}

fn migrate_legacy_file(legacy_path: &Path, target_path: &Path) -> Result<(), String> {
    let legacy_meta = match fs::symlink_metadata(legacy_path) {
        Ok(meta) => meta,
        Err(err) if err.kind() == ErrorKind::NotFound => return Ok(()),
        Err(err) => {
            return Err(format!(
                "failed to inspect legacy file {}: {err}",
                legacy_path.display()
            ));
        }
    };
    if legacy_meta.file_type().is_symlink() || !legacy_meta.is_file() {
        return Err(format!(
            "refusing to migrate non-regular legacy file {}",
            legacy_path.display()
        ));
    }

    match fs::symlink_metadata(target_path) {
        Ok(meta) => {
            if meta.file_type().is_symlink() || !meta.is_file() {
                return Err(format!(
                    "refusing to use non-regular target file {}",
                    target_path.display()
                ));
            }
            return Ok(());
        }
        Err(err) if err.kind() == ErrorKind::NotFound => {}
        Err(err) => {
            return Err(format!(
                "failed to inspect target file {}: {err}",
                target_path.display()
            ));
        }
    }

    let tmp_path = copy_legacy_to_temp(legacy_path, &legacy_meta, target_path)?;
    if let Err(err) = fs::rename(&tmp_path, target_path) {
        let _ = fs::remove_file(&tmp_path);
        return Err(format!(
            "failed to commit migrated file {} to {}: {err}",
            tmp_path.display(),
            target_path.display()
        ));
    }
    sync_parent_dir(target_path)?;

    let backup_name = legacy_path
        .file_name()
        .map(|name| format!("{}.bak", name.to_string_lossy()))
        .ok_or_else(|| format!("missing file name on {}", legacy_path.display()))?;
    let backup_path = legacy_path.with_file_name(backup_name);
    match fs::symlink_metadata(&backup_path) {
        Ok(meta) => {
            if meta.file_type().is_symlink() {
                return Err(format!(
                    "refusing to use symlink backup path {}",
                    backup_path.display()
                ));
            }
        }
        Err(err) if err.kind() == ErrorKind::NotFound => {
            fs::rename(legacy_path, &backup_path).map_err(|err| {
                format!(
                    "failed to rename legacy {} to backup {}: {err}",
                    legacy_path.display(),
                    backup_path.display()
                )
            })?;
            sync_parent_dir(&backup_path)?;
        }
        Err(err) => {
            return Err(format!(
                "failed to inspect backup file {}: {err}",
                backup_path.display()
            ));
        }
    }

    Ok(())
}

fn open_legacy_source(legacy_path: &Path, legacy_meta: &fs::Metadata) -> Result<File, String> {
    #[cfg(not(unix))]
    let _ = legacy_meta;
    let file = OpenOptions::new()
        .read(true)
        .open(legacy_path)
        .map_err(|err| {
            format!(
                "failed to open legacy file {}: {err}",
                legacy_path.display()
            )
        })?;
    let opened_meta = file.metadata().map_err(|err| {
        format!(
            "failed to inspect opened legacy file {}: {err}",
            legacy_path.display()
        )
    })?;
    if !opened_meta.is_file() {
        return Err(format!(
            "refusing to migrate non-regular legacy file {}",
            legacy_path.display()
        ));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt as _;
        if opened_meta.dev() != legacy_meta.dev() || opened_meta.ino() != legacy_meta.ino() {
            return Err(format!(
                "legacy file {} changed during migration",
                legacy_path.display()
            ));
        }
    }
    Ok(file)
}

fn open_unique_temp_file(target_path: &Path) -> Result<(PathBuf, File), String> {
    let base_name = target_path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .ok_or_else(|| format!("missing file name on {}", target_path.display()))?;
    for _ in 0..64 {
        let seq = TMP_COUNTER.fetch_add(1, Ordering::Relaxed);
        let tmp_path =
            target_path.with_file_name(format!("{base_name}.{}.{seq}.tmp", std::process::id()));
        let mut options = OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt as _;
            options.mode(0o600);
        }
        match options.open(&tmp_path) {
            Ok(file) => return Ok((tmp_path, file)),
            Err(err) if err.kind() == ErrorKind::AlreadyExists => continue,
            Err(err) => {
                return Err(format!(
                    "failed to create temp file {}: {err}",
                    tmp_path.display()
                ));
            }
        }
    }
    Err(format!(
        "failed to allocate unique temp file for {}",
        target_path.display()
    ))
}

fn copy_legacy_to_temp(
    legacy_path: &Path,
    legacy_meta: &fs::Metadata,
    target_path: &Path,
) -> Result<PathBuf, String> {
    let mut src = open_legacy_source(legacy_path, legacy_meta)?;
    let (tmp_path, mut tmp_file) = open_unique_temp_file(target_path)?;
    if let Err(err) = io::copy(&mut src, &mut tmp_file).and_then(|_| tmp_file.sync_all()) {
        drop(tmp_file);
        let _ = fs::remove_file(&tmp_path);
        return Err(format!(
            "failed to copy legacy {} to {}: {err}",
            legacy_path.display(),
            tmp_path.display()
        ));
    }
    drop(tmp_file);
    Ok(tmp_path)
}

fn sync_parent_dir(path: &Path) -> Result<(), String> {
    let Some(parent) = path.parent() else {
        return Ok(());
    };
    let parent = if parent.as_os_str().is_empty() {
        Path::new(".")
    } else {
        parent
    };
    let dir = File::open(parent).map_err(|err| {
        format!(
            "failed to open parent directory {}: {err}",
            parent.display()
        )
    })?;
    dir.sync_all().map_err(|err| {
        format!(
            "failed to sync parent directory {}: {err}",
            parent.display()
        )
    })
}
