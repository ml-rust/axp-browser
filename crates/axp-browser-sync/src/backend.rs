//! Pluggable storage backends for encrypted sync segments.

use std::collections::BTreeMap;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

#[cfg(unix)]
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};

use crate::crypto::{EncryptedSegment, validate_device_id, validate_profile_id};
use crate::error::SyncError;

/// Storage backend for pushing and pulling encrypted delta segments.
pub trait SyncBackend: Send + Sync {
    /// Persists an encrypted segment.
    fn push_segment(&self, segment: &EncryptedSegment) -> Result<(), SyncError>;

    /// Returns all segments for `profile_id` newer than each device's cursor.
    ///
    /// A segment is included when `segment.segment_seq > cursors.get(&segment.device_id).copied().unwrap_or(0)`.
    fn pull_segments_since(
        &self,
        profile_id: &str,
        cursors: &BTreeMap<String, u64>,
    ) -> Result<Vec<EncryptedSegment>, SyncError>;
}

/// Thread-safe in-memory sync backend intended for testing.
#[derive(Default)]
pub struct InMemorySyncBackend {
    segments: Mutex<Vec<EncryptedSegment>>,
}

impl InMemorySyncBackend {
    /// Creates an empty in-memory backend.
    pub fn new() -> Self {
        Self::default()
    }
}

impl SyncBackend for InMemorySyncBackend {
    fn push_segment(&self, segment: &EncryptedSegment) -> Result<(), SyncError> {
        validate_profile_id(&segment.profile_id)?;
        validate_device_id(&segment.device_id)?;
        let mut guard = self.segments.lock().map_err(|_| SyncError::Backend {
            message: "in-memory backend lock poisoned".to_owned(),
        })?;
        guard.push(segment.clone());
        Ok(())
    }

    fn pull_segments_since(
        &self,
        profile_id: &str,
        cursors: &BTreeMap<String, u64>,
    ) -> Result<Vec<EncryptedSegment>, SyncError> {
        validate_profile_id(profile_id)?;
        let guard = self.segments.lock().map_err(|_| SyncError::Backend {
            message: "in-memory backend lock poisoned".to_owned(),
        })?;
        let mut out: Vec<EncryptedSegment> = guard
            .iter()
            .filter(|seg| {
                let after_seq = cursors.get(&seg.device_id).copied().unwrap_or(0);
                seg.profile_id == profile_id && seg.segment_seq > after_seq
            })
            .cloned()
            .collect();
        out.sort_by(|a, b| {
            a.segment_seq
                .cmp(&b.segment_seq)
                .then_with(|| a.device_id.cmp(&b.device_id))
        });
        Ok(out)
    }
}

/// Filesystem sync backend storing encrypted segments under `<root>/<profile_id>/`.
pub struct LocalDirBackend {
    root: PathBuf,
}

impl LocalDirBackend {
    /// Creates or opens a local directory backend rooted at `root`.
    ///
    /// Rejects symlinks and sets directory permissions to `0o700` on Unix.
    pub fn new(root: impl Into<PathBuf>) -> Result<Self, SyncError> {
        let root = root.into();
        ensure_private_dir(&root)?;
        Ok(Self { root })
    }

    /// Returns the root directory path.
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Returns the deterministically sorted filenames of persisted `.seg` files for `profile_id`.
    ///
    /// Returns an empty list if the profile directory does not exist, skips non-`.seg` files,
    /// and rejects symlinked directories or segment entries.
    pub fn list_persisted_segments(&self, profile_id: &str) -> Result<Vec<String>, SyncError> {
        let profile_dir = self.profile_dir(profile_id)?;
        if !exists_no_follow(&profile_dir)? {
            return Ok(Vec::new());
        }
        let meta = fs::symlink_metadata(&profile_dir)?;
        if meta.file_type().is_symlink() || !meta.file_type().is_dir() {
            return Err(SyncError::CorruptSegment {
                reason: "profile sync directory is a symlink or not a directory".to_owned(),
            });
        }

        let mut names = Vec::new();
        for entry in fs::read_dir(&profile_dir)? {
            let entry = entry?;
            let path = entry.path();
            let is_seg = path.extension().and_then(|ext| ext.to_str()) == Some("seg");
            if !is_seg {
                continue;
            }
            reject_if_symlink(&path)?;
            if !entry.file_type()?.is_file() {
                return Err(SyncError::CorruptSegment {
                    reason: format!("non-regular segment entry: {}", path.display()),
                });
            }
            let name = entry
                .file_name()
                .into_string()
                .map_err(|_| SyncError::CorruptSegment {
                    reason: format!("non-UTF-8 segment filename: {}", path.display()),
                })?;
            names.push(name);
        }
        names.sort();
        Ok(names)
    }

    /// Computes a `sha256:<64-lowercase-hex>` digest over all sorted persisted `(filename, file_bytes)`
    /// pairs for `profile_id`.
    ///
    /// Returns `Ok(None)` when no `.seg` files are persisted.
    pub fn manifest_sha256(&self, profile_id: &str) -> Result<Option<String>, SyncError> {
        let segments = self.list_persisted_segments(profile_id)?;
        if segments.is_empty() {
            return Ok(None);
        }
        let profile_dir = self.profile_dir(profile_id)?;
        let mut ctx = ring::digest::Context::new(&ring::digest::SHA256);
        for name in &segments {
            let path = profile_dir.join(name);
            reject_if_symlink(&path)?;
            let bytes = fs::read(&path)?;
            ctx.update(name.as_bytes());
            ctx.update(&[0]);
            ctx.update(&bytes);
        }
        let digest = ctx.finish();
        let mut hex = String::with_capacity("sha256:".len() + digest.as_ref().len() * 2);
        hex.push_str("sha256:");
        for byte in digest.as_ref() {
            use std::fmt::Write as _;
            let _ = write!(hex, "{byte:02x}");
        }
        Ok(Some(hex))
    }

    fn profile_dir(&self, profile_id: &str) -> Result<PathBuf, SyncError> {
        validate_profile_id(profile_id)?;
        Ok(self.root.join(profile_id))
    }
}

impl SyncBackend for LocalDirBackend {
    fn push_segment(&self, segment: &EncryptedSegment) -> Result<(), SyncError> {
        let profile_dir = self.profile_dir(&segment.profile_id)?;
        validate_device_id(&segment.device_id)?;
        ensure_private_dir(&self.root)?;
        ensure_private_dir(&profile_dir)?;

        let file_name = format!("{}-{:020}.seg", segment.device_id, segment.segment_seq);
        let target_path = profile_dir.join(&file_name);
        reject_if_symlink(&target_path)?;

        let encoded = serde_json::to_vec(segment)?;
        let tmp_name = make_tmp_name(&segment.device_id, segment.segment_seq)?;
        let tmp_path = profile_dir.join(tmp_name);

        let write_result = write_atomic_file(&tmp_path, &target_path, &encoded);
        if write_result.is_err() {
            let _ = fs::remove_file(&tmp_path);
        }
        write_result
    }

    fn pull_segments_since(
        &self,
        profile_id: &str,
        cursors: &BTreeMap<String, u64>,
    ) -> Result<Vec<EncryptedSegment>, SyncError> {
        let profile_dir = self.profile_dir(profile_id)?;
        if !exists_no_follow(&profile_dir)? {
            return Ok(Vec::new());
        }
        let meta = fs::symlink_metadata(&profile_dir)?;
        if meta.file_type().is_symlink() || !meta.file_type().is_dir() {
            return Err(SyncError::CorruptSegment {
                reason: "profile sync directory is a symlink or not a directory".to_owned(),
            });
        }

        let mut segments = Vec::new();
        for entry in fs::read_dir(&profile_dir)? {
            let entry = entry?;
            let path = entry.path();
            let file_type = entry.file_type()?;
            let is_seg = path.extension().and_then(|ext| ext.to_str()) == Some("seg");
            if !is_seg {
                continue;
            }
            if file_type.is_symlink() {
                return Err(SyncError::CorruptSegment {
                    reason: format!("symlink segment rejected: {}", path.display()),
                });
            }
            if !file_type.is_file() {
                return Err(SyncError::CorruptSegment {
                    reason: format!("non-regular segment entry: {}", path.display()),
                });
            }
            let bytes = fs::read(&path)?;
            let segment: EncryptedSegment = serde_json::from_slice(&bytes)?;
            if segment.profile_id != profile_id {
                return Err(SyncError::CorruptSegment {
                    reason: format!("segment profile mismatch in {}", path.display()),
                });
            }
            let after_seq = cursors.get(&segment.device_id).copied().unwrap_or(0);
            if segment.segment_seq > after_seq {
                segments.push(segment);
            }
        }

        segments.sort_by(|a, b| {
            a.segment_seq
                .cmp(&b.segment_seq)
                .then_with(|| a.device_id.cmp(&b.device_id))
        });
        Ok(segments)
    }
}

fn exists_no_follow(path: &Path) -> Result<bool, SyncError> {
    match fs::symlink_metadata(path) {
        Ok(_) => Ok(true),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(err) => Err(SyncError::Io(err)),
    }
}

fn reject_if_symlink(path: &Path) -> Result<(), SyncError> {
    if exists_no_follow(path)? && fs::symlink_metadata(path)?.file_type().is_symlink() {
        return Err(SyncError::CorruptSegment {
            reason: format!("symlink rejected at {}", path.display()),
        });
    }
    Ok(())
}

fn ensure_private_dir(path: &Path) -> Result<(), SyncError> {
    if exists_no_follow(path)? {
        let meta = fs::symlink_metadata(path)?;
        if meta.file_type().is_symlink() || !meta.file_type().is_dir() {
            return Err(SyncError::CorruptSegment {
                reason: format!("expected non-symlink directory at {}", path.display()),
            });
        }
    } else {
        fs::create_dir_all(path)?;
    }

    #[cfg(unix)]
    fs::set_permissions(path, fs::Permissions::from_mode(0o700))?;

    Ok(())
}

fn make_tmp_name(device_id: &str, segment_seq: u64) -> Result<String, SyncError> {
    let mut rnd = [0u8; 8];
    getrandom::fill(&mut rnd).map_err(|err| SyncError::Crypto(err.to_string()))?;
    let suffix = u64::from_le_bytes(rnd);
    Ok(format!(".{device_id}-{segment_seq:020}-{suffix:016x}.tmp"))
}

fn write_atomic_file(tmp_path: &Path, target_path: &Path, bytes: &[u8]) -> Result<(), SyncError> {
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    options.mode(0o600);

    let mut file = options.open(tmp_path)?;
    file.write_all(bytes)?;
    file.sync_all()?;
    drop(file);

    fs::rename(tmp_path, target_path)?;
    #[cfg(unix)]
    if let Some(parent) = target_path.parent() {
        let dir = fs::File::open(parent)?;
        dir.sync_all()?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn unique_temp_dir(label: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let pid = std::process::id();
        std::env::temp_dir().join(format!("axp-sync-test-{label}-{pid}-{nanos}"))
    }

    fn sample_segment(profile_id: &str, device_id: &str, seq: u64) -> EncryptedSegment {
        EncryptedSegment {
            schema_ver: 1,
            profile_id: profile_id.to_owned(),
            device_id: device_id.to_owned(),
            segment_seq: seq,
            nonce: [1u8; 12],
            ciphertext: vec![2u8; 32],
        }
    }

    #[test]
    fn local_dir_backend_writes_and_pulls_segments() {
        let root = unique_temp_dir("roundtrip");
        let backend = LocalDirBackend::new(&root).unwrap_or_else(|e| panic!("new failed: {e}"));
        backend
            .push_segment(&sample_segment("default", "dev1", 1))
            .unwrap_or_else(|e| panic!("push 1 failed: {e}"));
        backend
            .push_segment(&sample_segment("default", "dev2", 2))
            .unwrap_or_else(|e| panic!("push 2 failed: {e}"));

        let pulled = backend
            .pull_segments_since("default", &BTreeMap::new())
            .unwrap_or_else(|e| panic!("pull failed: {e}"));
        assert_eq!(pulled.len(), 2);
        assert_eq!(pulled[0].segment_seq, 1);
        assert_eq!(pulled[1].segment_seq, 2);

        let mut cursors = BTreeMap::new();
        cursors.insert("dev1".to_owned(), 1);
        let after_one = backend
            .pull_segments_since("default", &cursors)
            .unwrap_or_else(|e| panic!("pull failed: {e}"));
        assert_eq!(after_one.len(), 1);
        assert_eq!(after_one[0].segment_seq, 2);

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn local_dir_backend_rejects_path_traversal_and_ephemeral() {
        let root = unique_temp_dir("traversal");
        let backend = LocalDirBackend::new(&root).unwrap_or_else(|e| panic!("new failed: {e}"));

        assert!(matches!(
            backend.push_segment(&sample_segment("../escape", "dev1", 1)),
            Err(SyncError::InvalidProfileId { .. })
        ));
        assert!(matches!(
            backend.push_segment(&sample_segment("default", "../dev", 1)),
            Err(SyncError::InvalidDeviceId { .. })
        ));
        assert!(matches!(
            backend.pull_segments_since("ephemeral:tmp", &BTreeMap::new()),
            Err(SyncError::EphemeralProfileForbidden { .. })
        ));

        let _ = fs::remove_dir_all(&root);
    }

    #[cfg(unix)]
    #[test]
    fn local_dir_backend_rejects_symlink_segment() {
        use std::os::unix::fs::symlink;

        let root = unique_temp_dir("symlink");
        let backend = LocalDirBackend::new(&root).unwrap_or_else(|e| panic!("new failed: {e}"));
        let profile_dir = root.join("default");
        ensure_private_dir(&profile_dir).unwrap_or_else(|e| panic!("mkdir failed: {e}"));

        let decoy = root.join("decoy.seg");
        fs::write(&decoy, b"{}").unwrap_or_else(|e| panic!("write decoy failed: {e}"));
        let link = profile_dir.join("dev1-00000000000000000001.seg");
        symlink(&decoy, &link).unwrap_or_else(|e| panic!("symlink failed: {e}"));

        assert!(matches!(
            backend.pull_segments_since("default", &BTreeMap::new()),
            Err(SyncError::CorruptSegment { .. })
        ));
        assert!(matches!(
            backend.push_segment(&sample_segment("default", "dev1", 1)),
            Err(SyncError::CorruptSegment { .. })
        ));

        let _ = fs::remove_dir_all(&root);
    }
}
