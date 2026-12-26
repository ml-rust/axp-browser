//! Safe archive extraction (tar.gz and zip) and atomic staged binary replacement.

use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::path::{Component, Path, PathBuf};

use axp_browser_proto::check_path_not_symlink;
#[cfg(unix)]
use axp_browser_proto::unique_temp_path;
use flate2::read::GzDecoder;
use tar::{Archive, EntryType};
use zip::ZipArchive;

use crate::error::HostError;

/// Default maximum total uncompressed bytes permitted when extracting an update archive (512 MiB).
pub const MAX_UNPACKED_BYTES: u64 = 512 * 1024 * 1024;

/// Default maximum number of files permitted when extracting an update archive.
pub const MAX_UNPACKED_FILES: usize = 1024;

const COPY_BUF_SIZE: usize = 64 * 1024;

/// Safely extract a `.tar.gz` archive into `dest_dir`.
///
/// Rejects symlinks, hardlinks, special device/FIFO entries, traversal or absolute paths,
/// and enforces `max_bytes` and `max_files` before writing.
pub fn extract_tar_gz_safe(
    archive_path: &Path,
    dest_dir: &Path,
    max_bytes: u64,
    max_files: usize,
) -> Result<Vec<PathBuf>, HostError> {
    ensure_not_symlink(dest_dir, "dest_dir")?;
    fs::create_dir_all(dest_dir)
        .map_err(|err| HostError::Storage(format!("failed to create destination dir: {err}")))?;
    ensure_not_symlink(dest_dir, "dest_dir")?;
    let file = File::open(archive_path)
        .map_err(|err| HostError::Storage(format!("failed to open tar.gz archive: {err}")))?;
    let decoder = GzDecoder::new(file);
    let mut archive = Archive::new(decoder);
    let entries = archive
        .entries()
        .map_err(|err| HostError::InvalidInput(format!("invalid tar.gz archive: {err}")))?;

    let mut extracted = Vec::new();
    let mut total_bytes: u64 = 0;

    for entry_res in entries {
        let mut entry = entry_res
            .map_err(|err| HostError::InvalidInput(format!("invalid tar entry: {err}")))?;
        let entry_type = entry.header().entry_type();
        if matches!(entry_type, EntryType::Symlink | EntryType::Link) {
            return Err(HostError::InvalidInput(
                "update archive must not contain symlinks or hardlinks".to_owned(),
            ));
        }
        let raw_path = entry
            .path()
            .map_err(|err| HostError::InvalidInput(format!("invalid tar entry path: {err}")))?;
        let rel = validate_archive_entry_path(&raw_path.to_string_lossy())?;
        let out_path = dest_dir.join(&rel);

        if entry_type == EntryType::Directory {
            fs::create_dir_all(&out_path)
                .map_err(|err| HostError::Storage(format!("failed to create dir: {err}")))?;
            continue;
        }
        if entry_type != EntryType::Regular {
            return Err(HostError::InvalidInput(
                "update archive contains unsupported special entry type".to_owned(),
            ));
        }
        ensure_file_limit(extracted.len(), max_files)?;
        let declared_size = entry
            .header()
            .size()
            .map_err(|err| HostError::InvalidInput(format!("invalid tar entry size: {err}")))?;
        check_byte_budget(total_bytes, declared_size, max_bytes)?;

        let written = copy_entry_bounded(&mut entry, &out_path, max_bytes - total_bytes)?;
        total_bytes = total_bytes.checked_add(written).ok_or_else(|| {
            HostError::InvalidInput("archive uncompressed size overflow".to_owned())
        })?;
        extracted.push(out_path);
    }
    Ok(extracted)
}

/// Safely extract a `.zip` archive into `dest_dir`.
///
/// Rejects symlinks, traversal or absolute paths, and enforces `max_bytes` and `max_files`
/// before writing.
pub fn extract_zip_safe(
    archive_path: &Path,
    dest_dir: &Path,
    max_bytes: u64,
    max_files: usize,
) -> Result<Vec<PathBuf>, HostError> {
    ensure_not_symlink(dest_dir, "dest_dir")?;
    fs::create_dir_all(dest_dir)
        .map_err(|err| HostError::Storage(format!("failed to create destination dir: {err}")))?;
    ensure_not_symlink(dest_dir, "dest_dir")?;
    let file = File::open(archive_path)
        .map_err(|err| HostError::Storage(format!("failed to open zip archive: {err}")))?;
    let mut archive = ZipArchive::new(file)
        .map_err(|err| HostError::InvalidInput(format!("invalid zip archive: {err}")))?;

    let mut extracted = Vec::new();
    let mut total_bytes: u64 = 0;

    for idx in 0..archive.len() {
        let mut entry = archive
            .by_index(idx)
            .map_err(|err| HostError::InvalidInput(format!("invalid zip entry: {err}")))?;
        if is_zip_symlink(&entry) {
            return Err(HostError::InvalidInput(
                "update archive must not contain symlinks".to_owned(),
            ));
        }
        let entry_name = entry
            .name()
            .map_err(|err| HostError::InvalidInput(format!("invalid zip entry name: {err}")))?;
        let rel = validate_archive_entry_path(&entry_name)?;
        let out_path = dest_dir.join(&rel);

        if entry.is_dir() {
            fs::create_dir_all(&out_path)
                .map_err(|err| HostError::Storage(format!("failed to create dir: {err}")))?;
            continue;
        }
        ensure_file_limit(extracted.len(), max_files)?;
        check_byte_budget(total_bytes, entry.size(), max_bytes)?;

        let written = copy_entry_bounded(&mut entry, &out_path, max_bytes - total_bytes)?;
        total_bytes = total_bytes.checked_add(written).ok_or_else(|| {
            HostError::InvalidInput("archive uncompressed size overflow".to_owned())
        })?;
        extracted.push(out_path);
    }
    Ok(extracted)
}

/// Replace `target_path` with `staged_path` atomically on Unix, or via `.old` rename-aside on Windows.
pub fn apply_staged_binary(staged_path: &Path, target_path: &Path) -> Result<(), HostError> {
    ensure_not_symlink(staged_path, "staged_path")?;
    ensure_not_symlink(target_path, "target_path")?;
    if let Some(parent) = target_path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent).map_err(|err| {
            HostError::Storage(format!("failed to create target parent dir: {err}"))
        })?;
    }
    #[cfg(unix)]
    {
        set_executable_mode(staged_path)?;
        match fs::rename(staged_path, target_path) {
            Ok(()) => Ok(()),
            Err(err) if is_cross_device_error(&err) => {
                copy_and_rename_cross_device(staged_path, target_path)
            }
            Err(err) => Err(HostError::Storage(format!(
                "failed to apply staged binary: {err}"
            ))),
        }
    }
    #[cfg(windows)]
    {
        let old_path = target_path.with_extension("old");
        let _ = fs::remove_file(&old_path);
        let had_existing = target_path.exists();
        if had_existing {
            fs::rename(target_path, &old_path).map_err(|err| {
                HostError::Storage(format!("failed to move existing binary aside: {err}"))
            })?;
        }
        if let Err(err) = fs::rename(staged_path, target_path) {
            if had_existing {
                let _ = fs::rename(&old_path, target_path);
            }
            return Err(HostError::Storage(format!(
                "failed to apply staged binary: {err}"
            )));
        }
        Ok(())
    }
}

fn validate_archive_entry_path(raw: &str) -> Result<PathBuf, HostError> {
    if raw.is_empty() || raw.contains('\0') || raw.contains('\\') || raw.starts_with('/') {
        return Err(HostError::InvalidInput(format!(
            "unsafe archive entry path: {raw}"
        )));
    }
    let mut normalized = PathBuf::new();
    for component in Path::new(raw).components() {
        match component {
            Component::Normal(seg) => normalized.push(seg),
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err(HostError::InvalidInput(format!(
                    "archive entry path escapes destination: {raw}"
                )));
            }
        }
    }
    if normalized.as_os_str().is_empty() {
        return Err(HostError::InvalidInput(format!(
            "empty normalized archive entry path: {raw}"
        )));
    }
    Ok(normalized)
}

fn ensure_file_limit(count: usize, max_files: usize) -> Result<(), HostError> {
    if count >= max_files {
        return Err(HostError::InvalidInput(format!(
            "update archive exceeds max file count ({max_files})"
        )));
    }
    Ok(())
}

fn check_byte_budget(used: u64, next: u64, max_bytes: u64) -> Result<(), HostError> {
    let total = used
        .checked_add(next)
        .ok_or_else(|| HostError::InvalidInput("archive uncompressed size overflow".to_owned()))?;
    if total > max_bytes {
        return Err(HostError::InvalidInput(format!(
            "update archive exceeds max unpacked bytes ({max_bytes})"
        )));
    }
    Ok(())
}

fn is_zip_symlink(entry: &zip::read::ZipFile<'_, File>) -> bool {
    entry
        .unix_mode()
        .is_some_and(|mode| (mode & 0o170000) == 0o120000)
}

fn ensure_not_symlink(path: &Path, label: &str) -> Result<(), HostError> {
    check_path_not_symlink(path)
        .map_err(|err| HostError::Storage(format!("{label} rejected: {err}")))?;
    Ok(())
}

#[cfg(unix)]
fn set_executable_mode(path: &Path) -> Result<(), HostError> {
    use std::os::unix::fs::PermissionsExt;
    let perms = fs::Permissions::from_mode(0o755);
    fs::set_permissions(path, perms)
        .map_err(|err| HostError::Storage(format!("failed to set binary permissions: {err}")))
}

#[cfg(unix)]
fn is_cross_device_error(err: &std::io::Error) -> bool {
    err.kind() == std::io::ErrorKind::CrossesDevices || err.raw_os_error() == Some(18)
}

#[cfg(unix)]
fn copy_and_rename_cross_device(staged_path: &Path, target_path: &Path) -> Result<(), HostError> {
    let parent = target_path.parent().unwrap_or_else(|| Path::new("."));
    let temp_path = unique_temp_path(parent, ".update-tmp-");
    let copy_res = (|| -> Result<(), HostError> {
        let mut src = File::open(staged_path)
            .map_err(|err| HostError::Storage(format!("failed to open staged binary: {err}")))?;
        let mut dst = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temp_path)
            .map_err(|err| HostError::Storage(format!("failed to create temp binary: {err}")))?;
        std::io::copy(&mut src, &mut dst)
            .map_err(|err| HostError::Storage(format!("failed to copy staged binary: {err}")))?;
        dst.sync_all()
            .map_err(|err| HostError::Storage(format!("failed to sync temp binary: {err}")))?;
        drop(dst);
        set_executable_mode(&temp_path)?;
        fs::rename(&temp_path, target_path)
            .map_err(|err| HostError::Storage(format!("failed to apply staged binary: {err}")))?;
        let _ = fs::remove_file(staged_path);
        Ok(())
    })();
    if copy_res.is_err() {
        let _ = fs::remove_file(&temp_path);
    }
    copy_res
}

fn ensure_parent_dirs_no_symlink(parent: &Path) -> Result<(), HostError> {
    let mut current = PathBuf::new();
    for component in parent.components() {
        current.push(component);
        ensure_not_symlink(&current, "parent_dir")?;
        if !current.exists() {
            fs::create_dir(&current)
                .map_err(|err| HostError::Storage(format!("failed to create parent dir: {err}")))?;
        }
    }
    Ok(())
}

fn copy_entry_bounded(
    reader: &mut impl Read,
    out_path: &Path,
    remaining_bytes: u64,
) -> Result<u64, HostError> {
    if let Some(parent) = out_path.parent()
        && !parent.as_os_str().is_empty()
    {
        ensure_parent_dirs_no_symlink(parent)?;
    }
    ensure_not_symlink(out_path, "out_path")?;
    let mut out = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(out_path)
        .map_err(|err| HostError::Storage(format!("failed to create extracted file: {err}")))?;
    let mut buf = [0u8; COPY_BUF_SIZE];
    let mut written: u64 = 0;
    loop {
        let read_n = reader.read(&mut buf).map_err(|err| {
            HostError::InvalidInput(format!("failed reading archive entry: {err}"))
        })?;
        if read_n == 0 {
            break;
        }
        let next = written
            .checked_add(u64::try_from(read_n).unwrap_or(u64::MAX))
            .ok_or_else(|| {
                HostError::InvalidInput("archive uncompressed size overflow".to_owned())
            })?;
        if next > remaining_bytes {
            drop(out);
            let _ = fs::remove_file(out_path);
            return Err(HostError::InvalidInput(
                "update archive exceeds max unpacked bytes".to_owned(),
            ));
        }
        out.write_all(&buf[..read_n]).map_err(|err| {
            let _ = fs::remove_file(out_path);
            HostError::Storage(format!("failed writing extracted file: {err}"))
        })?;
        written = next;
    }
    out.flush()
        .map_err(|err| HostError::Storage(format!("failed flushing extracted file: {err}")))?;
    Ok(written)
}

#[cfg(test)]
mod tests {
    use super::*;
    use flate2::Compression;
    use flate2::write::GzEncoder;
    use tar::{Builder, Header};
    use zip::ZipWriter;
    use zip::write::SimpleFileOptions;

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("axp-ext-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn write_tar_gz(path: &Path, entries: &[(&str, &[u8], Option<&str>)]) {
        let file = File::create(path).unwrap();
        let enc = GzEncoder::new(file, Compression::default());
        let mut builder = Builder::new(enc);
        for (name, data, symlink_target) in entries {
            let mut header = Header::new_gnu();
            if let Some(target) = symlink_target {
                header.set_entry_type(EntryType::Symlink);
                header.set_size(0);
                header.set_cksum();
                builder.append_link(&mut header, *name, *target).unwrap();
            } else {
                header.set_size(data.len() as u64);
                header.set_mode(0o644);
                header.set_cksum();
                builder.append_data(&mut header, *name, *data).unwrap();
            }
        }
        builder.into_inner().unwrap().finish().unwrap();
    }

    fn write_zip(path: &Path, entries: &[(&str, &[u8])]) {
        let file = File::create(path).unwrap();
        let mut writer = ZipWriter::new(file);
        for (name, data) in entries {
            writer
                .start_file(*name, SimpleFileOptions::default())
                .unwrap();
            writer.write_all(data).unwrap();
        }
        writer.finish().unwrap();
    }

    #[test]
    fn zip_slip_rejected() {
        let dir = temp_dir("zip-slip");
        let archive = dir.join("evil.zip");
        write_zip(&archive, &[("../evil", b"pwned")]);
        let err = extract_zip_safe(
            &archive,
            &dir.join("out"),
            MAX_UNPACKED_BYTES,
            MAX_UNPACKED_FILES,
        )
        .unwrap_err();
        assert!(matches!(err, HostError::InvalidInput(_)));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn tar_symlink_rejected() {
        let dir = temp_dir("tar-symlink");
        let archive = dir.join("sym.tar.gz");
        write_tar_gz(&archive, &[("link", b"", Some("/etc/passwd"))]);
        let err = extract_tar_gz_safe(
            &archive,
            &dir.join("out"),
            MAX_UNPACKED_BYTES,
            MAX_UNPACKED_FILES,
        )
        .unwrap_err();
        assert!(matches!(err, HostError::InvalidInput(_)));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn uncompressed_byte_cap_rejected() {
        let dir = temp_dir("cap");
        let tar_path = dir.join("big.tar.gz");
        write_tar_gz(&tar_path, &[("bin/app", &[b'a'; 256], None)]);
        assert!(matches!(
            extract_tar_gz_safe(&tar_path, &dir.join("out-tar"), 100, MAX_UNPACKED_FILES),
            Err(HostError::InvalidInput(_))
        ));

        let zip_path = dir.join("big.zip");
        write_zip(&zip_path, &[("bin/app", &[b'b'; 256])]);
        assert!(matches!(
            extract_zip_safe(&zip_path, &dir.join("out-zip"), 100, MAX_UNPACKED_FILES),
            Err(HostError::InvalidInput(_))
        ));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn valid_tar_gz_and_zip_extraction_and_apply() {
        let dir = temp_dir("valid");
        let tar_path = dir.join("good.tar.gz");
        write_tar_gz(&tar_path, &[("bin/browsr", b"elf-bytes", None)]);
        let out_tar = dir.join("out-tar");
        let files_tar =
            extract_tar_gz_safe(&tar_path, &out_tar, MAX_UNPACKED_BYTES, MAX_UNPACKED_FILES)
                .unwrap();
        assert_eq!(files_tar.len(), 1);
        assert_eq!(fs::read(&files_tar[0]).unwrap(), b"elf-bytes");

        let zip_path = dir.join("good.zip");
        write_zip(&zip_path, &[("bin/browsr.exe", b"pe-bytes")]);
        let out_zip = dir.join("out-zip");
        let files_zip =
            extract_zip_safe(&zip_path, &out_zip, MAX_UNPACKED_BYTES, MAX_UNPACKED_FILES).unwrap();
        assert_eq!(files_zip.len(), 1);
        assert_eq!(fs::read(&files_zip[0]).unwrap(), b"pe-bytes");

        let target = dir.join("installed/browsr");
        apply_staged_binary(&files_tar[0], &target).unwrap();
        assert_eq!(fs::read(&target).unwrap(), b"elf-bytes");
        let _ = fs::remove_dir_all(&dir);
    }
}
