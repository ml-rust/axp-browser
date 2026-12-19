//! Atomic download staging broker, symlink-safe upload opener, and redirect header sanitizer.

use std::collections::HashMap;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Component, Path, PathBuf};

use sha2::{Digest, Sha256};

use crate::error::NetError;
use crate::transfer::{TransferLimits, digest_to_hex, sanitize_filename};

const UPLOAD_READ_BUF_BYTES: usize = 64 * 1024;
const SENSITIVE_REDIRECT_HEADERS: &[&str] = &["authorization", "proxy-authorization", "cookie"];

/// Maximum permitted length in bytes for a transfer identifier.
pub const MAX_TRANSFER_ID_BYTES: usize = 64;

/// Verified receipt emitted after committing a download or opening an approved upload.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TransferReceipt {
    /// Caller-supplied or content-derived transfer identifier.
    pub transfer_id: String,
    /// Sanitized basename for the transferred artifact.
    pub filename: String,
    /// Exact byte count verified against the digest.
    pub bytes: u64,
    /// Lowercase hex SHA-256 digest of the transferred bytes.
    pub sha256_hex: String,
    /// Final committed artifact path (or verified upload path).
    pub path: PathBuf,
}

struct ActiveDownload {
    filename: String,
    temp_path: PathBuf,
    file: File,
    bytes: u64,
    hasher: Sha256,
}

/// Host-owned broker enforcing atomic staging/publish downloads and safe uploads.
pub struct TransferBroker {
    root_dir: PathBuf,
    staging_dir: PathBuf,
    published_dir: PathBuf,
    limits: TransferLimits,
    active: HashMap<String, ActiveDownload>,
}

impl TransferBroker {
    /// Create a broker managing `staging/` and `published/` subdirectories under `root_dir`.
    pub fn new(root_dir: PathBuf, limits: TransferLimits) -> Result<Self, NetError> {
        let staging_dir = root_dir.join("staging");
        let published_dir = root_dir.join("published");
        create_dir_0700(&staging_dir)?;
        create_dir_0700(&published_dir)?;
        Ok(Self {
            root_dir,
            staging_dir,
            published_dir,
            limits,
            active: HashMap::new(),
        })
    }

    /// Return the broker root directory.
    #[must_use]
    pub fn root_dir(&self) -> &Path {
        &self.root_dir
    }

    /// Return the staging directory holding incomplete `.part` downloads.
    #[must_use]
    pub fn staging_dir(&self) -> &Path {
        &self.staging_dir
    }

    /// Return the published directory holding atomically committed downloads.
    #[must_use]
    pub fn published_dir(&self) -> &Path {
        &self.published_dir
    }

    /// Return the configured upload and download byte caps.
    #[must_use]
    pub const fn limits(&self) -> TransferLimits {
        self.limits
    }

    /// Start a staged download using a sanitized filename and temporary `.part` file.
    pub fn begin_download(
        &mut self,
        transfer_id: &str,
        raw_filename: &str,
    ) -> Result<(), NetError> {
        validate_transfer_id(transfer_id)?;
        if self.active.contains_key(transfer_id) {
            return Err(NetError::Io {
                message: format!("transfer `{transfer_id}` is already active"),
            });
        }
        let filename = sanitize_filename(raw_filename)?;
        create_dir_0700(&self.staging_dir)?;
        let temp_path = self.staging_dir.join(format!("{transfer_id}.part"));
        let file = open_staging_file(&temp_path)?;
        self.active.insert(
            transfer_id.to_owned(),
            ActiveDownload {
                filename,
                temp_path,
                file,
                bytes: 0,
                hasher: Sha256::new(),
            },
        );
        Ok(())
    }

    /// Append `bytes` to an active download, enforcing `max_download_bytes` incrementally.
    pub fn write_chunk(&mut self, transfer_id: &str, bytes: &[u8]) -> Result<u64, NetError> {
        let entry = self
            .active
            .get_mut(transfer_id)
            .ok_or_else(|| NetError::TransferNotFound {
                transfer_id: transfer_id.to_owned(),
            })?;
        let chunk_len = u64::try_from(bytes.len()).map_err(|_| NetError::TransferTooLarge {
            limit: self.limits.max_download_bytes,
            actual: u64::MAX,
        })?;
        let next_total = entry
            .bytes
            .checked_add(chunk_len)
            .ok_or(NetError::TransferTooLarge {
                limit: self.limits.max_download_bytes,
                actual: u64::MAX,
            })?;
        self.limits.check_download_size(next_total)?;
        entry.file.write_all(bytes).map_err(map_io_err)?;
        entry.hasher.update(bytes);
        entry.bytes = next_total;
        Ok(next_total)
    }

    /// Flush, atomically rename into `published/`, and return the verified SHA-256 receipt.
    pub fn finish_download(&mut self, transfer_id: &str) -> Result<TransferReceipt, NetError> {
        let mut entry =
            self.active
                .remove(transfer_id)
                .ok_or_else(|| NetError::TransferNotFound {
                    transfer_id: transfer_id.to_owned(),
                })?;
        if let Err(err) = entry.file.flush() {
            drop(entry.file);
            let _ = fs::remove_file(&entry.temp_path);
            return Err(map_io_err(err));
        }
        if let Err(err) = entry.file.sync_all() {
            drop(entry.file);
            let _ = fs::remove_file(&entry.temp_path);
            return Err(map_io_err(err));
        }
        drop(entry.file);

        if let Err(err) = create_dir_0700(&self.published_dir) {
            let _ = fs::remove_file(&entry.temp_path);
            return Err(err);
        }
        let final_path = self
            .published_dir
            .join(format!("{transfer_id}-{}", entry.filename));
        if let Err(err) = publish_no_overwrite(&entry.temp_path, &final_path, &self.published_dir) {
            let _ = fs::remove_file(&entry.temp_path);
            return Err(err);
        }

        let digest = entry.hasher.finalize();
        Ok(TransferReceipt {
            transfer_id: transfer_id.to_owned(),
            filename: entry.filename,
            bytes: entry.bytes,
            sha256_hex: digest_to_hex(&digest),
            path: final_path,
        })
    }

    /// Cancel an active download, delete its staging file, and publish zero artifacts.
    pub fn cancel_download(&mut self, transfer_id: &str) -> Result<(), NetError> {
        let entry = self
            .active
            .remove(transfer_id)
            .ok_or_else(|| NetError::TransferNotFound {
                transfer_id: transfer_id.to_owned(),
            })?;
        drop(entry.file);
        match fs::remove_file(&entry.temp_path) {
            Ok(()) => Ok(()),
            Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(err) => Err(map_io_err(err)),
        }
    }

    /// Open a user-approved upload file after rejecting traversal, symlinks, non-regular
    /// files, and payloads exceeding `max_upload_bytes`.
    pub fn open_approved_upload(
        &self,
        base_dir: &Path,
        rel_path: &Path,
    ) -> Result<(File, TransferReceipt), NetError> {
        validate_relative_upload_path(rel_path)?;
        let (full_path, pre_meta) = verify_no_symlinks(base_dir, rel_path)?;
        let mut file = open_nofollow_readonly(&full_path)?;

        let meta = file.metadata().map_err(map_io_err)?;
        if !meta.file_type().is_file() {
            return Err(NetError::Io {
                message: format!(
                    "upload target `{}` is not a regular file",
                    full_path.display()
                ),
            });
        }
        verify_same_inode(&full_path, &pre_meta, &meta)?;
        self.limits.check_upload_size(meta.len())?;

        let (bytes, sha256_hex) = hash_upload_file(&mut file, self.limits)?;
        file.seek(SeekFrom::Start(0)).map_err(map_io_err)?;

        let raw_name = rel_path
            .file_name()
            .and_then(|name| name.to_str())
            .ok_or(NetError::EmptyFilename)?;
        let filename = sanitize_filename(raw_name)?;
        let short_digest: String = sha256_hex.chars().take(16).collect();
        let receipt = TransferReceipt {
            transfer_id: format!("upload-{short_digest}"),
            filename,
            bytes,
            sha256_hex,
            path: full_path,
        };
        Ok((file, receipt))
    }
}

impl Drop for TransferBroker {
    fn drop(&mut self) {
        for (_, entry) in self.active.drain() {
            drop(entry.file);
            let _ = fs::remove_file(&entry.temp_path);
        }
    }
}

/// Strip `Authorization`, `Proxy-Authorization`, and `Cookie` headers on cross-origin redirects.
///
/// Compares `from_origin` and `to_origin` ASCII case-insensitively and returns the number of
/// headers removed.
pub fn sanitize_redirect_headers(
    from_origin: &str,
    to_origin: &str,
    headers: &mut Vec<(String, String)>,
) -> usize {
    if from_origin.eq_ignore_ascii_case(to_origin) {
        return 0;
    }
    let before = headers.len();
    headers.retain(|(name, _)| {
        let lower = name.to_ascii_lowercase();
        !SENSITIVE_REDIRECT_HEADERS.contains(&lower.as_str())
    });
    before.saturating_sub(headers.len())
}

/// Reject empty, oversized, `.`, traversal, separator, and control-character transfer identifiers.
pub fn validate_transfer_id(transfer_id: &str) -> Result<(), NetError> {
    if transfer_id.is_empty()
        || transfer_id.len() > MAX_TRANSFER_ID_BYTES
        || transfer_id == "."
        || transfer_id.contains("..")
        || transfer_id.contains('/')
        || transfer_id.contains('\\')
        || transfer_id.chars().any(|ch| ch.is_control() || ch == '\0')
    {
        return Err(NetError::PathTraversal {
            path: transfer_id.to_owned(),
        });
    }
    Ok(())
}

fn validate_relative_upload_path(rel_path: &Path) -> Result<(), NetError> {
    let raw = rel_path.as_os_str();
    if raw.is_empty() {
        return Err(NetError::PathTraversal {
            path: String::new(),
        });
    }
    if rel_path.to_string_lossy().contains('\0') {
        return Err(NetError::PathTraversal {
            path: rel_path.display().to_string(),
        });
    }
    if rel_path.is_absolute() {
        return Err(NetError::PathTraversal {
            path: rel_path.display().to_string(),
        });
    }
    let mut normal_count = 0usize;
    for component in rel_path.components() {
        match component {
            Component::Normal(_) => normal_count += 1,
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err(NetError::PathTraversal {
                    path: rel_path.display().to_string(),
                });
            }
            Component::CurDir => {}
        }
    }
    if normal_count == 0 {
        return Err(NetError::PathTraversal {
            path: rel_path.display().to_string(),
        });
    }
    Ok(())
}

fn verify_no_symlinks(
    base_dir: &Path,
    rel_path: &Path,
) -> Result<(PathBuf, fs::Metadata), NetError> {
    let mut current = base_dir.to_path_buf();
    let mut last_meta = None;
    for component in rel_path.components() {
        if let Component::Normal(segment) = component {
            current.push(segment);
            let meta = fs::symlink_metadata(&current).map_err(map_io_err)?;
            if meta.file_type().is_symlink() {
                return Err(NetError::SymlinkRejected {
                    path: current.display().to_string(),
                });
            }
            last_meta = Some(meta);
        }
    }
    let meta = last_meta.ok_or_else(|| NetError::PathTraversal {
        path: rel_path.display().to_string(),
    })?;
    Ok((current, meta))
}

#[cfg(unix)]
fn verify_same_inode(
    path: &Path,
    pre_meta: &fs::Metadata,
    open_meta: &fs::Metadata,
) -> Result<(), NetError> {
    use std::os::unix::fs::MetadataExt as _;
    if pre_meta.dev() != open_meta.dev() || pre_meta.ino() != open_meta.ino() {
        return Err(NetError::SymlinkRejected {
            path: path.display().to_string(),
        });
    }
    Ok(())
}

#[cfg(not(unix))]
fn verify_same_inode(
    _path: &Path,
    _pre_meta: &fs::Metadata,
    _open_meta: &fs::Metadata,
) -> Result<(), NetError> {
    Ok(())
}

fn publish_no_overwrite(
    temp_path: &Path,
    final_path: &Path,
    published_dir: &Path,
) -> Result<(), NetError> {
    fs::hard_link(temp_path, final_path).map_err(|err| {
        if err.kind() == io::ErrorKind::AlreadyExists {
            return NetError::TargetExists {
                path: final_path.display().to_string(),
            };
        }
        map_io_err(err)
    })?;
    fs::remove_file(temp_path).map_err(map_io_err)?;
    File::open(published_dir)
        .and_then(|dir| dir.sync_all())
        .map_err(map_io_err)?;
    Ok(())
}

fn create_dir_0700(path: &Path) -> Result<(), NetError> {
    match fs::symlink_metadata(path) {
        Ok(meta) => {
            if meta.file_type().is_symlink() {
                return Err(NetError::SymlinkRejected {
                    path: path.display().to_string(),
                });
            }
            if !meta.file_type().is_dir() {
                return Err(NetError::Io {
                    message: format!("broker path `{}` is not a directory", path.display()),
                });
            }
            #[cfg(unix)]
            {
                use std::os::unix::fs::{MetadataExt as _, PermissionsExt as _};
                let expected_uid = current_effective_uid()?;
                let actual_uid = meta.uid();
                if actual_uid != expected_uid {
                    return Err(NetError::OwnershipMismatch {
                        path: path.display().to_string(),
                        expected_uid,
                        actual_uid,
                    });
                }
                fs::set_permissions(path, fs::Permissions::from_mode(0o700)).map_err(map_io_err)?;
            }
            Ok(())
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => {
            let mut builder = fs::DirBuilder::new();
            builder.recursive(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::DirBuilderExt as _;
                builder.mode(0o700);
            }
            builder.create(path).map_err(map_io_err)
        }
        Err(err) => Err(map_io_err(err)),
    }
}

#[cfg(unix)]
fn current_effective_uid() -> Result<u32, NetError> {
    let status = fs::read_to_string("/proc/self/status").map_err(map_io_err)?;
    for line in status.lines() {
        if let Some(rest) = line.strip_prefix("Uid:") {
            let mut parts = rest.split_whitespace();
            let _real = parts.next();
            if let Some(effective) = parts.next() {
                return effective.parse::<u32>().map_err(|err| NetError::Io {
                    message: format!("failed to parse effective uid: {err}"),
                });
            }
        }
    }
    Err(NetError::Io {
        message: "effective uid not found in /proc/self/status".to_owned(),
    })
}

fn open_staging_file(path: &Path) -> Result<File, NetError> {
    let mut opts = OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        opts.mode(0o600);
        opts.custom_flags(libc::O_NOFOLLOW);
    }
    opts.open(path).map_err(map_io_err)
}

fn open_nofollow_readonly(path: &Path) -> Result<File, NetError> {
    let mut opts = OpenOptions::new();
    opts.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        opts.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    opts.open(path).map_err(|err| {
        #[cfg(unix)]
        if err.raw_os_error() == Some(libc::ELOOP) {
            return NetError::SymlinkRejected {
                path: path.display().to_string(),
            };
        }
        map_io_err(err)
    })
}

fn hash_upload_file(file: &mut File, limits: TransferLimits) -> Result<(u64, String), NetError> {
    let mut hasher = Sha256::new();
    let mut buf = [0u8; UPLOAD_READ_BUF_BYTES];
    let mut total = 0u64;
    loop {
        let read = file.read(&mut buf).map_err(map_io_err)?;
        if read == 0 {
            break;
        }
        let read_u64 = u64::try_from(read).map_err(|_| NetError::TransferTooLarge {
            limit: limits.max_upload_bytes,
            actual: u64::MAX,
        })?;
        total = total
            .checked_add(read_u64)
            .ok_or(NetError::TransferTooLarge {
                limit: limits.max_upload_bytes,
                actual: u64::MAX,
            })?;
        limits.check_upload_size(total)?;
        hasher.update(&buf[..read]);
    }
    let digest = hasher.finalize();
    Ok((total, digest_to_hex(&digest)))
}

fn map_io_err(err: io::Error) -> NetError {
    NetError::Io {
        message: err.to_string(),
    }
}
