//! Partitioned `storage.redb` key-value store with atomic quota enforcement.

use std::path::Path;

use redb::{Database, ReadableTable, TableDefinition, backends::InMemoryBackend};

use crate::error::NetError;

/// Default per-origin storage quota (5 MiB).
pub const MAX_ORIGIN_STORAGE_BYTES: u64 = 5 * 1024 * 1024;

/// Default per-top-site storage quota (50 MiB).
pub const MAX_TOP_SITE_STORAGE_BYTES: u64 = 50 * 1024 * 1024;

/// Default per-profile storage quota (256 MiB).
pub const MAX_PROFILE_STORAGE_BYTES: u64 = 256 * 1024 * 1024;

const KV_TABLE: TableDefinition<(&str, &str, &str), &[u8]> = TableDefinition::new("kv");
pub(crate) const ORIGIN_BYTES_TABLE: TableDefinition<(&str, &str), u64> =
    TableDefinition::new("origin_bytes");
pub(crate) const TOP_SITE_BYTES_TABLE: TableDefinition<&str, u64> =
    TableDefinition::new("top_site_bytes");
pub(crate) const PROFILE_META_TABLE: TableDefinition<&str, u64> =
    TableDefinition::new("profile_meta");
pub(crate) const PROFILE_TOTAL_KEY: &str = "total_bytes";

/// Configurable byte caps for [`PartitionedStorage`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StorageQuotas {
    /// Maximum bytes stored under a single `(top_site, origin)` pair.
    pub max_origin_bytes: u64,
    /// Maximum bytes stored under a single `top_site`.
    pub max_top_site_bytes: u64,
    /// Maximum bytes stored across the entire profile database.
    pub max_profile_bytes: u64,
}

impl Default for StorageQuotas {
    fn default() -> Self {
        Self {
            max_origin_bytes: MAX_ORIGIN_STORAGE_BYTES,
            max_top_site_bytes: MAX_TOP_SITE_STORAGE_BYTES,
            max_profile_bytes: MAX_PROFILE_STORAGE_BYTES,
        }
    }
}

/// Per-profile persistent store backed by `storage.redb`, partitioned by `(top_site, origin, key)`.
pub struct PartitionedStorage {
    db: Database,
    quotas: StorageQuotas,
}

impl PartitionedStorage {
    /// Open or create a partitioned store at `path` with default quotas.
    pub fn open(path: &Path) -> Result<Self, NetError> {
        Self::open_with_quotas(path, StorageQuotas::default())
    }

    /// Open or create a partitioned store at `path` with custom quotas.
    pub fn open_with_quotas(path: &Path, quotas: StorageQuotas) -> Result<Self, NetError> {
        if let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
        {
            std::fs::create_dir_all(parent).map_err(|err| NetError::Storage {
                message: err.to_string(),
            })?;
        }
        let db = Database::create(path).map_err(map_db_err)?;
        init_tables(db, quotas)
    }

    /// Create an in-memory partitioned store with default quotas.
    pub fn in_memory() -> Result<Self, NetError> {
        Self::in_memory_with_quotas(StorageQuotas::default())
    }

    /// Create an in-memory partitioned store with custom quotas.
    pub fn in_memory_with_quotas(quotas: StorageQuotas) -> Result<Self, NetError> {
        let db = Database::builder()
            .create_with_backend(InMemoryBackend::new())
            .map_err(map_db_err)?;
        init_tables(db, quotas)
    }

    /// Return the active quota configuration.
    #[must_use]
    pub const fn quotas(&self) -> StorageQuotas {
        self.quotas
    }

    pub(crate) const fn database(&self) -> &Database {
        &self.db
    }

    /// Read the value for `(top_site, origin, key)` if present.
    pub fn get(
        &self,
        top_site: &str,
        origin: &str,
        key: &str,
    ) -> Result<Option<Vec<u8>>, NetError> {
        let read_txn = self.db.begin_read().map_err(map_txn_err)?;
        let table = read_txn.open_table(KV_TABLE).map_err(map_table_err)?;
        let value = table
            .get((top_site, origin, key))
            .map_err(map_storage_err)?
            .map(|guard| guard.value().to_vec());
        Ok(value)
    }

    /// Store `value` under `(top_site, origin, key)` while atomically enforcing quotas.
    pub fn set(
        &self,
        top_site: &str,
        origin: &str,
        key: &str,
        value: &[u8],
    ) -> Result<(), NetError> {
        let new_bytes = entry_size_bytes(key, value.len())?;
        let write_txn = self.db.begin_write().map_err(map_txn_err)?;
        {
            let mut kv = write_txn.open_table(KV_TABLE).map_err(map_table_err)?;
            let mut origin_totals = write_txn
                .open_table(ORIGIN_BYTES_TABLE)
                .map_err(map_table_err)?;
            let mut top_site_totals = write_txn
                .open_table(TOP_SITE_BYTES_TABLE)
                .map_err(map_table_err)?;
            let mut profile_totals = write_txn
                .open_table(PROFILE_META_TABLE)
                .map_err(map_table_err)?;

            let old_bytes = kv
                .get((top_site, origin, key))
                .map_err(map_storage_err)?
                .map(|guard| entry_size_bytes(key, guard.value().len()))
                .transpose()?
                .unwrap_or(0);

            let origin_cur = origin_totals
                .get((top_site, origin))
                .map_err(map_storage_err)?
                .map_or(0, |guard| guard.value());
            let top_site_cur = top_site_totals
                .get(top_site)
                .map_err(map_storage_err)?
                .map_or(0, |guard| guard.value());
            let profile_cur = profile_totals
                .get(PROFILE_TOTAL_KEY)
                .map_err(map_storage_err)?
                .map_or(0, |guard| guard.value());

            let next_origin = project_bytes(
                "origin",
                origin_cur,
                old_bytes,
                new_bytes,
                self.quotas.max_origin_bytes,
            )?;
            let next_top_site = project_bytes(
                "top_site",
                top_site_cur,
                old_bytes,
                new_bytes,
                self.quotas.max_top_site_bytes,
            )?;
            let next_profile = project_bytes(
                "profile",
                profile_cur,
                old_bytes,
                new_bytes,
                self.quotas.max_profile_bytes,
            )?;

            kv.insert((top_site, origin, key), value)
                .map_err(map_storage_err)?;
            origin_totals
                .insert((top_site, origin), next_origin)
                .map_err(map_storage_err)?;
            top_site_totals
                .insert(top_site, next_top_site)
                .map_err(map_storage_err)?;
            profile_totals
                .insert(PROFILE_TOTAL_KEY, next_profile)
                .map_err(map_storage_err)?;
        }
        write_txn.commit().map_err(map_commit_err)?;
        Ok(())
    }

    /// Remove `(top_site, origin, key)` and release its reserved bytes atomically.
    pub fn remove(&self, top_site: &str, origin: &str, key: &str) -> Result<bool, NetError> {
        let write_txn = self.db.begin_write().map_err(map_txn_err)?;
        let removed_entry = {
            let mut kv = write_txn.open_table(KV_TABLE).map_err(map_table_err)?;
            let mut origin_totals = write_txn
                .open_table(ORIGIN_BYTES_TABLE)
                .map_err(map_table_err)?;
            let mut top_site_totals = write_txn
                .open_table(TOP_SITE_BYTES_TABLE)
                .map_err(map_table_err)?;
            let mut profile_totals = write_txn
                .open_table(PROFILE_META_TABLE)
                .map_err(map_table_err)?;

            let removed = kv
                .remove((top_site, origin, key))
                .map_err(map_storage_err)?;
            let Some(guard) = removed else {
                return Ok(false);
            };
            let freed = entry_size_bytes(key, guard.value().len())?;
            let origin_cur = origin_totals
                .get((top_site, origin))
                .map_err(map_storage_err)?
                .map_or(0, |g| g.value());
            origin_totals
                .insert((top_site, origin), origin_cur.saturating_sub(freed))
                .map_err(map_storage_err)?;

            let top_site_cur = top_site_totals
                .get(top_site)
                .map_err(map_storage_err)?
                .map_or(0, |g| g.value());
            top_site_totals
                .insert(top_site, top_site_cur.saturating_sub(freed))
                .map_err(map_storage_err)?;

            let profile_cur = profile_totals
                .get(PROFILE_TOTAL_KEY)
                .map_err(map_storage_err)?
                .map_or(0, |g| g.value());
            profile_totals
                .insert(PROFILE_TOTAL_KEY, profile_cur.saturating_sub(freed))
                .map_err(map_storage_err)?;
            true
        };
        write_txn.commit().map_err(map_commit_err)?;
        Ok(removed_entry)
    }

    /// Return currently reserved bytes for `(top_site, origin)`.
    pub fn origin_bytes(&self, top_site: &str, origin: &str) -> Result<u64, NetError> {
        let read_txn = self.db.begin_read().map_err(map_txn_err)?;
        let table = read_txn
            .open_table(ORIGIN_BYTES_TABLE)
            .map_err(map_table_err)?;
        let total = table
            .get((top_site, origin))
            .map_err(map_storage_err)?
            .map_or(0, |guard| guard.value());
        Ok(total)
    }

    /// Return currently reserved bytes for `top_site`.
    pub fn top_site_bytes(&self, top_site: &str) -> Result<u64, NetError> {
        let read_txn = self.db.begin_read().map_err(map_txn_err)?;
        let table = read_txn
            .open_table(TOP_SITE_BYTES_TABLE)
            .map_err(map_table_err)?;
        let total = table
            .get(top_site)
            .map_err(map_storage_err)?
            .map_or(0, |guard| guard.value());
        Ok(total)
    }

    /// Return currently reserved bytes across the entire profile store.
    pub fn profile_bytes(&self) -> Result<u64, NetError> {
        let read_txn = self.db.begin_read().map_err(map_txn_err)?;
        let table = read_txn
            .open_table(PROFILE_META_TABLE)
            .map_err(map_table_err)?;
        let total = table
            .get(PROFILE_TOTAL_KEY)
            .map_err(map_storage_err)?
            .map_or(0, |guard| guard.value());
        Ok(total)
    }
}

fn init_tables(db: Database, quotas: StorageQuotas) -> Result<PartitionedStorage, NetError> {
    let write_txn = db.begin_write().map_err(map_txn_err)?;
    {
        let _ = write_txn.open_table(KV_TABLE).map_err(map_table_err)?;
        let _ = write_txn
            .open_table(ORIGIN_BYTES_TABLE)
            .map_err(map_table_err)?;
        let _ = write_txn
            .open_table(TOP_SITE_BYTES_TABLE)
            .map_err(map_table_err)?;
        let _ = write_txn
            .open_table(PROFILE_META_TABLE)
            .map_err(map_table_err)?;
    }
    write_txn.commit().map_err(map_commit_err)?;
    Ok(PartitionedStorage { db, quotas })
}

pub(crate) fn entry_size_bytes(key: &str, value_len: usize) -> Result<u64, NetError> {
    let key_len = u64::try_from(key.len()).map_err(|_| NetError::Storage {
        message: "key length exceeds u64".to_owned(),
    })?;
    let val_len = u64::try_from(value_len).map_err(|_| NetError::Storage {
        message: "value length exceeds u64".to_owned(),
    })?;
    key_len
        .checked_add(val_len)
        .ok_or_else(|| NetError::Storage {
            message: "entry byte count overflowed u64".to_owned(),
        })
}

pub(crate) fn project_bytes(
    scope: &str,
    current: u64,
    old_bytes: u64,
    new_bytes: u64,
    limit: u64,
) -> Result<u64, NetError> {
    let next = current
        .saturating_sub(old_bytes)
        .checked_add(new_bytes)
        .ok_or_else(|| NetError::QuotaExceeded {
            scope: scope.to_owned(),
            limit,
            actual: u64::MAX,
        })?;
    if next > limit {
        return Err(NetError::QuotaExceeded {
            scope: scope.to_owned(),
            limit,
            actual: next,
        });
    }
    Ok(next)
}

fn map_db_err(err: redb::DatabaseError) -> NetError {
    NetError::Storage {
        message: err.to_string(),
    }
}

pub(crate) fn map_txn_err(err: redb::TransactionError) -> NetError {
    NetError::Storage {
        message: err.to_string(),
    }
}

pub(crate) fn map_table_err(err: redb::TableError) -> NetError {
    NetError::Storage {
        message: err.to_string(),
    }
}

pub(crate) fn map_storage_err(err: redb::StorageError) -> NetError {
    NetError::Storage {
        message: err.to_string(),
    }
}

pub(crate) fn map_commit_err(err: redb::CommitError) -> NetError {
    NetError::Storage {
        message: err.to_string(),
    }
}
