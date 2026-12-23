//! Symlink-safe filesystem helpers for browser-managed downloads.

use std::fs::{self, File, OpenOptions};
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use axp_browser_proto::check_path_not_symlink;

use crate::error::HostError;

/// Maximum collision suffix tried when deduplicating download filenames.
const MAX_COLLISION_ATTEMPTS: u32 = 999;

/// Resolve the default download directory from an optional user setting or OS environment.
///
/// Precedence:
/// 1. `configured` if `Some` and non-empty after trimming.
/// 2. `$XDG_DOWNLOAD_DIR` if set and non-empty.
/// 3. `$HOME/Downloads` or `$USERPROFILE/Downloads` if set and non-empty.
/// 4. `std::env::temp_dir().join("browsr-downloads")`.
#[must_use]
pub fn resolve_default_download_dir(configured: Option<&str>) -> PathBuf {
    if let Some(raw) = configured {
        let trimmed = raw.trim();
        if !trimmed.is_empty() {
            return PathBuf::from(trimmed);
        }
    }
    if let Some(xdg) = non_empty_env("XDG_DOWNLOAD_DIR") {
        return PathBuf::from(xdg);
    }
    if let Some(home) = non_empty_env("HOME") {
        return PathBuf::from(home).join("Downloads");
    }
    if let Some(profile) = non_empty_env("USERPROFILE") {
        return PathBuf::from(profile).join("Downloads");
    }
    std::env::temp_dir().join("browsr-downloads")
}

fn non_empty_env(name: &str) -> Option<String> {
    let val = std::env::var(name).ok()?;
    let trimmed = val.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_owned())
    }
}

/// Verify that `path` is not a symlink, returning `Ok(exists)`.
pub(crate) fn verify_path_not_symlink(path: &Path) -> Result<bool, HostError> {
    check_path_not_symlink(path).map_err(|err| HostError::InvalidInput(err.to_string()))
}

/// Ensure `dir` exists as a regular directory and is not a symlink.
pub(crate) fn ensure_download_dir_safe(dir: &Path) -> Result<(), HostError> {
    let exists = verify_path_not_symlink(dir)?;
    if !exists {
        fs::create_dir_all(dir)
            .map_err(|err| HostError::Storage(format!("failed to create download dir: {err}")))?;
        let _ = verify_path_not_symlink(dir)?;
    }
    let meta = fs::symlink_metadata(dir)
        .map_err(|err| HostError::Storage(format!("failed to stat download dir: {err}")))?;
    if !meta.is_dir() {
        return Err(HostError::InvalidInput(format!(
            "download path is not a directory: {}",
            dir.display()
        )));
    }
    Ok(())
}

/// Atomically reserve a unique `(dest_path, part_path)` pair inside `dir`.
///
/// Deduplicates collisions using `name.ext` -> `name (1).ext` .. `name (999).ext`
/// via `OpenOptions::create_new(true)` (`O_CREAT | O_EXCL`, mode `0o644` on Unix)
/// to avoid TOCTOU races. Rejects symlink directories, destinations, and `.part` paths.
pub fn allocate_unique_part_path(
    dir: &Path,
    sanitized_name: &str,
) -> Result<(PathBuf, PathBuf), HostError> {
    ensure_download_dir_safe(dir)?;
    let (stem, ext) = split_stem_and_ext(sanitized_name);

    for attempt in 0..=MAX_COLLISION_ATTEMPTS {
        let candidate = if attempt == 0 {
            sanitized_name.to_owned()
        } else {
            format!("{stem} ({attempt}){ext}")
        };
        let dest_path = dir.join(&candidate);
        let part_path = dir.join(format!("{candidate}.part"));

        let dest_exists = verify_path_not_symlink(&dest_path)?;
        let _ = verify_path_not_symlink(&part_path)?;
        if dest_exists {
            continue;
        }

        let mut opts = OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o644);
        }

        match opts.open(&part_path) {
            Ok(_reserved) => return Ok((dest_path, part_path)),
            Err(err) if err.kind() == ErrorKind::AlreadyExists => continue,
            Err(err) => {
                return Err(HostError::Storage(format!(
                    "failed to reserve download file {}: {err}",
                    part_path.display()
                )));
            }
        }
    }

    Err(HostError::Storage(format!(
        "exhausted unique download filename attempts for `{sanitized_name}`"
    )))
}

fn split_stem_and_ext(name: &str) -> (&str, &str) {
    match name.rsplit_once('.') {
        Some((stem, _ext)) if !stem.is_empty() => {
            let dot_pos = stem.len();
            (&name[..dot_pos], &name[dot_pos..])
        }
        _ => (name, ""),
    }
}

/// Open an existing or new `.part` file for writing (append or truncate) after symlink checks.
pub(crate) fn open_part_file(part_path: &Path, truncate: bool) -> Result<File, HostError> {
    let _ = verify_path_not_symlink(part_path)?;
    let mut opts = OpenOptions::new();
    opts.write(true).create(true);
    if truncate {
        opts.truncate(true);
    } else {
        opts.append(true);
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o644);
    }
    opts.open(part_path).map_err(|err| {
        HostError::Storage(format!(
            "failed to open part file {}: {err}",
            part_path.display()
        ))
    })
}

/// Remove a `.part` file if it exists and is not a symlink.
pub(crate) fn remove_part_file_if_present(part_path: &Path) {
    if matches!(verify_path_not_symlink(part_path), Ok(true)) {
        let _ = fs::remove_file(part_path);
    }
}

/// Return the current byte length of `part_path`, or `0` if absent.
pub(crate) fn part_file_len(part_path: &Path) -> Result<u64, HostError> {
    let exists = verify_path_not_symlink(part_path)?;
    if !exists {
        return Ok(0);
    }
    let meta = fs::symlink_metadata(part_path)
        .map_err(|err| HostError::Storage(format!("failed to stat part file: {err}")))?;
    Ok(meta.len())
}

/// Apply best-effort OS quarantine metadata to a completed download.
///
/// On Windows, writes the `Zone.Identifier` NTFS alternate data stream with
/// `ZoneId=3` (Internet zone). On Unix, this is a safe no-op because the crate
/// enforces `unsafe_code = "deny"` and does not pull an `xattr` dependency;
/// downloaded files are strictly created with mode `0o644` (non-executable).
#[cfg(windows)]
pub fn apply_best_effort_quarantine(path: &Path, source_url: &str) {
    use std::io::Write;

    let mut ads_path = path.as_os_str().to_owned();
    ads_path.push(":Zone.Identifier");
    let clean_url: String = source_url
        .chars()
        .filter(|ch| *ch != '\r' && *ch != '\n' && *ch != '\0')
        .collect();
    let payload = format!("[ZoneTransfer]\r\nZoneId=3\r\nHostUrl={clean_url}\r\n");
    if let Ok(mut file) = File::create(PathBuf::from(ads_path)) {
        let _ = file.write_all(payload.as_bytes());
    }
}

/// Apply best-effort OS quarantine metadata to a completed download.
///
/// On Unix, this is a safe no-op because the crate enforces `unsafe_code = "deny"`
/// and does not pull an `xattr` dependency; downloaded files are strictly created
/// with mode `0o644` (non-executable).
#[cfg(not(windows))]
pub fn apply_best_effort_quarantine(_path: &Path, _source_url: &str) {}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_test_dir(label: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "axp-browser-dl-fs-{label}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("create test dir");
        dir
    }

    #[test]
    fn resolve_download_dir_prefers_configured() {
        let dir = resolve_default_download_dir(Some("/custom/downloads"));
        assert_eq!(dir, PathBuf::from("/custom/downloads"));
    }

    #[test]
    fn resolve_download_dir_ignores_blank_configured() {
        let dir = resolve_default_download_dir(Some("   "));
        assert!(!dir.as_os_str().is_empty());
    }

    #[test]
    fn collision_deduplication_is_atomic_and_sequential() {
        let dir = temp_test_dir("dedup");
        let (d0, p0) = allocate_unique_part_path(&dir, "report.pdf").expect("alloc 0");
        assert_eq!(d0, dir.join("report.pdf"));
        assert_eq!(p0, dir.join("report.pdf.part"));

        let (d1, p1) = allocate_unique_part_path(&dir, "report.pdf").expect("alloc 1");
        assert_eq!(d1, dir.join("report (1).pdf"));
        assert_eq!(p1, dir.join("report (1).pdf.part"));

        // Completing d0 should still skip d0 and allocate (2).
        fs::write(&d0, b"done").expect("write d0");
        let (d2, p2) = allocate_unique_part_path(&dir, "report.pdf").expect("alloc 2");
        assert_eq!(d2, dir.join("report (2).pdf"));
        assert_eq!(p2, dir.join("report (2).pdf.part"));

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(&p0).expect("meta").permissions().mode() & 0o777;
            assert_eq!(mode, 0o644);
        }

        let _ = fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn rejects_symlink_dir_dest_and_part() {
        use std::os::unix::fs::symlink;

        let dir = temp_test_dir("symlink");
        let target = dir.join("real");
        fs::write(&target, b"secret").expect("write target");

        let link_dir = dir.join("link-dir");
        symlink(&target, &link_dir).expect("symlink dir");
        assert!(allocate_unique_part_path(&link_dir, "file.bin").is_err());

        let link_dest = dir.join("file.bin");
        symlink(&target, &link_dest).expect("symlink dest");
        assert!(allocate_unique_part_path(&dir, "file.bin").is_err());

        let link_part = dir.join("other.bin.part");
        symlink(&target, &link_part).expect("symlink part");
        assert!(allocate_unique_part_path(&dir, "other.bin").is_err());

        let _ = fs::remove_dir_all(&dir);
    }
}
