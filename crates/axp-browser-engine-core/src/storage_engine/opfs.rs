//! Pure-Rust Origin Private File System (OPFS) with path-traversal protection and quotas.

use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use super::idb_types::StorageError;

/// Default total storage quota enforced per [`OpfsRoot`] instance (50 MiB).
pub const DEFAULT_OPFS_QUOTA_BYTES: usize = 50 * 1024 * 1024;

#[derive(Debug)]
struct OpfsState {
    files: BTreeMap<String, Vec<u8>>,
    dirs: BTreeSet<String>,
    quota_bytes: usize,
    used_bytes: usize,
    backing_dir: Option<PathBuf>,
}

/// Root handle for an origin-scoped private file system.
#[derive(Debug, Clone)]
pub struct OpfsRoot {
    state: Arc<Mutex<OpfsState>>,
}

/// Directory handle inside an [`OpfsRoot`].
#[derive(Debug, Clone)]
pub struct OpfsDirectory {
    path: String,
    state: Arc<Mutex<OpfsState>>,
}

/// Synchronous read/write file handle matching `FileSystemSyncAccessHandle`.
#[derive(Debug)]
pub struct OpfsSyncAccessHandle {
    path: String,
    state: Arc<Mutex<OpfsState>>,
    dirty: bool,
}

impl OpfsRoot {
    /// Create an in-memory OPFS root bounded by `quota_bytes`.
    pub fn new_in_memory(quota_bytes: usize) -> Self {
        let mut dirs = BTreeSet::new();
        dirs.insert(String::new());
        Self {
            state: Arc::new(Mutex::new(OpfsState {
                files: BTreeMap::new(),
                dirs,
                quota_bytes,
                used_bytes: 0,
                backing_dir: None,
            })),
        }
    }

    /// Open an OPFS root backed by `backing_dir`, loading existing files if present.
    pub fn open_backed(backing_dir: &Path, quota_bytes: usize) -> Result<Self, StorageError> {
        fs::create_dir_all(backing_dir).map_err(|e| StorageError::Io(e.to_string()))?;
        let mut dirs = BTreeSet::new();
        dirs.insert(String::new());
        let mut files = BTreeMap::new();
        let mut used_bytes = 0usize;
        load_dir_recursive(
            backing_dir,
            backing_dir,
            &mut dirs,
            &mut files,
            &mut used_bytes,
        )?;
        Ok(Self {
            state: Arc::new(Mutex::new(OpfsState {
                files,
                dirs,
                quota_bytes,
                used_bytes,
                backing_dir: Some(backing_dir.to_path_buf()),
            })),
        })
    }

    /// Return a handle to the root directory.
    pub fn root_directory(&self) -> OpfsDirectory {
        OpfsDirectory {
            path: String::new(),
            state: Arc::clone(&self.state),
        }
    }

    /// Configured quota ceiling in bytes.
    pub fn quota_bytes(&self) -> Result<usize, StorageError> {
        Ok(lock_state(&self.state)?.quota_bytes)
    }

    /// Total bytes currently occupied by OPFS files.
    pub fn used_bytes(&self) -> Result<usize, StorageError> {
        Ok(lock_state(&self.state)?.used_bytes)
    }
}

impl OpfsDirectory {
    /// Normalized relative path of this directory (`""` for root).
    pub fn path(&self) -> &str {
        &self.path
    }

    /// Open or create a direct child directory named `name`.
    pub fn get_directory_handle(
        &self,
        name: &str,
        create: bool,
    ) -> Result<OpfsDirectory, StorageError> {
        let child = join_child_path(&self.path, name)?;
        let mut state = lock_state(&self.state)?;
        if state.files.contains_key(&child) {
            return Err(StorageError::InvalidState(format!(
                "`{child}` is a file, not a directory"
            )));
        }
        if !state.dirs.contains(&child) {
            if !create {
                return Err(StorageError::NotFound(format!("directory `{child}`")));
            }
            if let Some(base) = &state.backing_dir {
                fs::create_dir_all(base.join(&child))
                    .map_err(|e| StorageError::Io(e.to_string()))?;
            }
            state.dirs.insert(child.clone());
        }
        Ok(OpfsDirectory {
            path: child,
            state: Arc::clone(&self.state),
        })
    }

    /// Open or create a direct child file and return an [`OpfsSyncAccessHandle`].
    pub fn get_file_handle(
        &self,
        name: &str,
        create: bool,
    ) -> Result<OpfsSyncAccessHandle, StorageError> {
        let child = join_child_path(&self.path, name)?;
        let mut state = lock_state(&self.state)?;
        if state.dirs.contains(&child) {
            return Err(StorageError::InvalidState(format!(
                "`{child}` is a directory, not a file"
            )));
        }
        if let Some(base) = &state.backing_dir {
            reject_if_symlink(&base.join(&child))?;
        }
        if !state.files.contains_key(&child) {
            if !create {
                return Err(StorageError::NotFound(format!("file `{child}`")));
            }
            if let Some(base) = &state.backing_dir {
                let target = base.join(&child);
                if let Some(parent) = target.parent() {
                    fs::create_dir_all(parent).map_err(|e| StorageError::Io(e.to_string()))?;
                }
                fs::write(&target, []).map_err(|e| StorageError::Io(e.to_string()))?;
            }
            state.files.insert(child.clone(), Vec::new());
        }
        Ok(OpfsSyncAccessHandle {
            path: child,
            state: Arc::clone(&self.state),
            dirty: false,
        })
    }

    /// Remove a direct child file or directory.
    pub fn remove_entry(&self, name: &str, recursive: bool) -> Result<(), StorageError> {
        let child = join_child_path(&self.path, name)?;
        let mut state = lock_state(&self.state)?;
        if let Some(removed) = state.files.remove(&child) {
            state.used_bytes = state.used_bytes.saturating_sub(removed.len());
            if let Some(base) = &state.backing_dir {
                let _ = fs::remove_file(base.join(&child));
            }
            return Ok(());
        }
        if !state.dirs.contains(&child) {
            return Err(StorageError::NotFound(format!("entry `{child}`")));
        }
        let prefix = format!("{child}/");
        let has_children = state.files.keys().any(|p| p.starts_with(&prefix))
            || state.dirs.iter().any(|p| p.starts_with(&prefix));
        if has_children && !recursive {
            return Err(StorageError::InvalidState(format!(
                "directory `{child}` is not empty"
            )));
        }
        let removed_bytes: usize = state
            .files
            .iter()
            .filter(|(p, _)| p.starts_with(&prefix))
            .map(|(_, data)| data.len())
            .sum();
        state.files.retain(|p, _| !p.starts_with(&prefix));
        state
            .dirs
            .retain(|p| p != &child && !p.starts_with(&prefix));
        state.used_bytes = state.used_bytes.saturating_sub(removed_bytes);
        if let Some(base) = &state.backing_dir {
            let _ = fs::remove_dir_all(base.join(&child));
        }
        Ok(())
    }

    /// List direct child file and directory names in sorted order.
    pub fn list_entries(&self) -> Result<Vec<String>, StorageError> {
        let state = lock_state(&self.state)?;
        let prefix = if self.path.is_empty() {
            String::new()
        } else {
            format!("{}/", self.path)
        };
        let mut names = BTreeSet::new();
        for key in state.files.keys().chain(state.dirs.iter()) {
            if key == &self.path {
                continue;
            }
            if let Some(rest) = key.strip_prefix(&prefix)
                && !rest.is_empty()
                && !rest.contains('/')
            {
                names.insert(rest.to_owned());
            }
        }
        Ok(names.into_iter().collect())
    }
}

impl OpfsSyncAccessHandle {
    /// Normalized relative path of the open file.
    pub fn path(&self) -> &str {
        &self.path
    }

    /// Read bytes starting at `offset` into `buf`, returning the byte count read.
    pub fn read(&self, buf: &mut [u8], offset: u64) -> Result<usize, StorageError> {
        let state = lock_state(&self.state)?;
        let data = state
            .files
            .get(&self.path)
            .ok_or_else(|| StorageError::NotFound(format!("file `{}`", self.path)))?;
        let start = usize::try_from(offset)
            .map_err(|_| StorageError::DataError("offset exceeds platform usize".to_owned()))?;
        if start >= data.len() {
            return Ok(0);
        }
        let count = buf.len().min(data.len() - start);
        buf[..count].copy_from_slice(&data[start..start + count]);
        Ok(count)
    }

    /// Write `data` starting at `offset`, zero-filling any gap and enforcing quota.
    pub fn write(&mut self, data: &[u8], offset: u64) -> Result<usize, StorageError> {
        let start = usize::try_from(offset)
            .map_err(|_| StorageError::DataError("offset exceeds platform usize".to_owned()))?;
        let end = start
            .checked_add(data.len())
            .ok_or_else(|| StorageError::DataError("write range overflows usize".to_owned()))?;
        let mut state = lock_state(&self.state)?;
        let old_len = state
            .files
            .get(&self.path)
            .ok_or_else(|| StorageError::NotFound(format!("file `{}`", self.path)))?
            .len();
        let new_len = old_len.max(end);
        let growth = new_len.saturating_sub(old_len);
        let projected = state.used_bytes.saturating_add(growth);
        if projected > state.quota_bytes {
            return Err(StorageError::QuotaExceeded {
                used: state.used_bytes,
                requested: growth,
                limit: state.quota_bytes,
            });
        }
        if let Some(buf) = state.files.get_mut(&self.path) {
            if new_len > buf.len() {
                buf.resize(new_len, 0);
            }
            buf[start..end].copy_from_slice(data);
        }
        state.used_bytes = projected;
        self.dirty = true;
        Ok(data.len())
    }

    /// Resize the file to `new_size`, zero-filling on extension or shrinking in place.
    pub fn truncate(&mut self, new_size: u64) -> Result<(), StorageError> {
        let target = usize::try_from(new_size)
            .map_err(|_| StorageError::DataError("size exceeds platform usize".to_owned()))?;
        let mut state = lock_state(&self.state)?;
        let old_len = state
            .files
            .get(&self.path)
            .ok_or_else(|| StorageError::NotFound(format!("file `{}`", self.path)))?
            .len();
        if target > old_len {
            let growth = target - old_len;
            let projected = state.used_bytes.saturating_add(growth);
            if projected > state.quota_bytes {
                return Err(StorageError::QuotaExceeded {
                    used: state.used_bytes,
                    requested: growth,
                    limit: state.quota_bytes,
                });
            }
            state.used_bytes = projected;
        } else {
            let shrink = old_len - target;
            state.used_bytes = state.used_bytes.saturating_sub(shrink);
        }
        if let Some(buf) = state.files.get_mut(&self.path) {
            buf.resize(target, 0);
        }
        self.dirty = true;
        Ok(())
    }

    /// Return the current file size in bytes.
    pub fn get_size(&self) -> Result<u64, StorageError> {
        let state = lock_state(&self.state)?;
        let data = state
            .files
            .get(&self.path)
            .ok_or_else(|| StorageError::NotFound(format!("file `{}`", self.path)))?;
        Ok(data.len() as u64)
    }

    /// Flush buffered writes atomically to the backing directory, if configured.
    pub fn flush(&mut self) -> Result<(), StorageError> {
        let state = lock_state(&self.state)?;
        if let Some(base) = &state.backing_dir {
            let data = state
                .files
                .get(&self.path)
                .ok_or_else(|| StorageError::NotFound(format!("file `{}`", self.path)))?;
            let target = base.join(&self.path);
            reject_if_symlink(&target)?;
            if let Some(parent) = target.parent() {
                fs::create_dir_all(parent).map_err(|e| StorageError::Io(e.to_string()))?;
            }
            let tmp = atomic_temp_path(&target, ".opfs.tmp");
            reject_if_symlink(&tmp)?;
            let mut file = File::create(&tmp).map_err(|e| StorageError::Io(e.to_string()))?;
            file.write_all(data)
                .map_err(|e| StorageError::Io(e.to_string()))?;
            file.sync_all()
                .map_err(|e| StorageError::Io(e.to_string()))?;
            fs::rename(&tmp, &target).map_err(|e| StorageError::Io(e.to_string()))?;
        }
        self.dirty = false;
        Ok(())
    }
}

fn lock_state(
    state: &Arc<Mutex<OpfsState>>,
) -> Result<std::sync::MutexGuard<'_, OpfsState>, StorageError> {
    state
        .lock()
        .map_err(|_| StorageError::InvalidState("OPFS state lock poisoned".to_owned()))
}

fn reject_if_symlink(path: &Path) -> Result<(), StorageError> {
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.file_type().is_symlink() => Err(StorageError::PathTraversal(format!(
            "refusing to follow symlink `{}`",
            path.display()
        ))),
        Ok(_) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(StorageError::Io(e.to_string())),
    }
}

fn atomic_temp_path(target: &Path, suffix: &str) -> PathBuf {
    let mut name = target
        .file_name()
        .map(std::ffi::OsStr::to_os_string)
        .unwrap_or_default();
    name.push(suffix);
    target.with_file_name(name)
}

fn validate_segment(name: &str) -> Result<(), StorageError> {
    if name.is_empty()
        || name == "."
        || name == ".."
        || name.contains('/')
        || name.contains('\\')
        || name.contains('\0')
        || name.contains(':')
    {
        return Err(StorageError::PathTraversal(name.to_owned()));
    }
    Ok(())
}

fn join_child_path(parent: &str, name: &str) -> Result<String, StorageError> {
    validate_segment(name)?;
    if parent.is_empty() {
        Ok(name.to_owned())
    } else {
        Ok(format!("{parent}/{name}"))
    }
}

fn load_dir_recursive(
    base: &Path,
    current: &Path,
    dirs: &mut BTreeSet<String>,
    files: &mut BTreeMap<String, Vec<u8>>,
    used_bytes: &mut usize,
) -> Result<(), StorageError> {
    for entry in fs::read_dir(current).map_err(|e| StorageError::Io(e.to_string()))? {
        let entry = entry.map_err(|e| StorageError::Io(e.to_string()))?;
        let ft = entry
            .file_type()
            .map_err(|e| StorageError::Io(e.to_string()))?;
        if ft.is_symlink() {
            continue;
        }
        let path = entry.path();
        if ft.is_file()
            && path
                .file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.ends_with(".opfs.tmp"))
        {
            continue;
        }
        let rel = path
            .strip_prefix(base)
            .map_err(|e| StorageError::PathTraversal(e.to_string()))?;
        let rel_str = rel
            .components()
            .map(|c| c.as_os_str().to_string_lossy().into_owned())
            .collect::<Vec<_>>()
            .join("/");
        if rel_str.is_empty() {
            continue;
        }
        if ft.is_dir() {
            dirs.insert(rel_str);
            load_dir_recursive(base, &path, dirs, files, used_bytes)?;
        } else if ft.is_file() {
            let data = fs::read(&path).map_err(|e| StorageError::Io(e.to_string()))?;
            *used_bytes = used_bytes.saturating_add(data.len());
            files.insert(rel_str, data);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sync_access_handle_read_write_truncate_and_quota() {
        let opfs = OpfsRoot::new_in_memory(16);
        let root = opfs.root_directory();
        let sub = root.get_directory_handle("cache", true).unwrap();
        let mut handle = sub.get_file_handle("data.bin", true).unwrap();

        assert_eq!(handle.write(b"hello", 0).unwrap(), 5);
        assert_eq!(handle.write(b"!", 7).unwrap(), 1);
        assert_eq!(handle.get_size().unwrap(), 8);

        let mut buf = [0u8; 8];
        assert_eq!(handle.read(&mut buf, 0).unwrap(), 8);
        assert_eq!(&buf, b"hello\0\0!");

        handle.truncate(5).unwrap();
        assert_eq!(handle.get_size().unwrap(), 5);

        let err = handle.write(&[1u8; 20], 0);
        assert!(matches!(err, Err(StorageError::QuotaExceeded { .. })));
    }

    #[test]
    fn rejects_path_traversal_segments() {
        let opfs = OpfsRoot::new_in_memory(1024);
        let root = opfs.root_directory();
        for bad in ["", ".", "..", "../secret", "a/b", "a\\b", "a\0b"] {
            assert!(matches!(
                root.get_file_handle(bad, true),
                Err(StorageError::PathTraversal(_))
            ));
            assert!(matches!(
                root.get_directory_handle(bad, true),
                Err(StorageError::PathTraversal(_))
            ));
        }
    }

    #[test]
    fn backed_directory_flush_and_reopen() {
        let dir = std::env::temp_dir().join("axp-opfs-test-backed");
        let _ = fs::remove_dir_all(&dir);
        let opfs = OpfsRoot::open_backed(&dir, 4096).unwrap();
        let mut fh = opfs
            .root_directory()
            .get_file_handle("notes.txt", true)
            .unwrap();
        fh.write(b"durable", 0).unwrap();
        fh.flush().unwrap();

        let reopened = OpfsRoot::open_backed(&dir, 4096).unwrap();
        let fh2 = reopened
            .root_directory()
            .get_file_handle("notes.txt", false)
            .unwrap();
        let mut out = [0u8; 7];
        assert_eq!(fh2.read(&mut out, 0).unwrap(), 7);
        assert_eq!(&out, b"durable");
        let _ = fs::remove_dir_all(&dir);
    }
}
