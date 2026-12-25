//! Partitioned `IndexedDB` backing store sharing [`PartitionedStorage`]'s `redb::Database` and quotas.

use std::collections::BTreeMap;

use redb::{ReadableTable, TableDefinition, WriteTransaction};

use crate::error::NetError;
use crate::storage::{
    ORIGIN_BYTES_TABLE, PROFILE_META_TABLE, PROFILE_TOTAL_KEY, PartitionedStorage,
    TOP_SITE_BYTES_TABLE, entry_size_bytes, map_commit_err, map_storage_err, map_table_err,
    map_txn_err, project_bytes,
};

type IdbStoreKey<'a> = (&'a str, &'a str, &'a str, &'a str, &'a str);
type IdbRecordKey<'a> = (&'a str, &'a str, &'a str, &'a str, &'a str, &'a str);

const IDB_META_TABLE: TableDefinition<(&str, &str, &str, &str), u64> =
    TableDefinition::new("idb_meta");
const IDB_STORES_TABLE: TableDefinition<IdbStoreKey<'_>, &[u8]> =
    TableDefinition::new("idb_stores");
const IDB_RECORDS_TABLE: TableDefinition<IdbRecordKey<'_>, &[u8]> =
    TableDefinition::new("idb_records");
const MAX_IDB_SCHEMA_JSON_BYTES: usize = 64 * 1024;

/// Snapshot of a single `IndexedDB` database for IPC seeding on navigation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IdbExportedDb {
    /// Database name.
    pub name: String,
    /// Active database version (`>= 1`).
    pub version: u64,
    /// Object store schemas as `(store_name, schema_json_bytes)`.
    pub stores: Vec<(String, Vec<u8>)>,
    /// Stored records as `(store_name, key, value_bytes)`.
    pub records: Vec<(String, String, Vec<u8>)>,
}

/// Partitioned `IndexedDB` key-value backing store sharing a profile's [`PartitionedStorage`].
pub struct IndexedDbStore<'a> {
    storage: &'a PartitionedStorage,
}

impl<'a> IndexedDbStore<'a> {
    /// Initialize `IndexedDB` tables inside `storage`'s database and return a handle to them.
    pub fn open(storage: &'a PartitionedStorage) -> Result<Self, NetError> {
        let write_txn = storage.database().begin_write().map_err(map_txn_err)?;
        {
            let _ = write_txn
                .open_table(IDB_META_TABLE)
                .map_err(map_table_err)?;
            let _ = write_txn
                .open_table(IDB_STORES_TABLE)
                .map_err(map_table_err)?;
            let _ = write_txn
                .open_table(IDB_RECORDS_TABLE)
                .map_err(map_table_err)?;
        }
        write_txn.commit().map_err(map_commit_err)?;
        Ok(Self { storage })
    }

    /// Insert or update an object store's JSON-serialized schema (`key_path`, `auto_increment`, `indices`).
    #[allow(clippy::too_many_arguments)]
    pub fn upsert_store_meta(
        &self,
        profile_id: &str,
        top_site: &str,
        origin: &str,
        db_name: &str,
        store_name: &str,
        schema_json: &[u8],
    ) -> Result<(), NetError> {
        if schema_json.len() > MAX_IDB_SCHEMA_JSON_BYTES {
            return Err(NetError::Storage {
                message: format!(
                    "IndexedDB store schema exceeds {MAX_IDB_SCHEMA_JSON_BYTES} bytes limit"
                ),
            });
        }
        let write_txn = self.storage.database().begin_write().map_err(map_txn_err)?;
        {
            let mut stores = write_txn
                .open_table(IDB_STORES_TABLE)
                .map_err(map_table_err)?;
            let key = (profile_id, top_site, origin, db_name, store_name);
            let old_bytes = stores
                .get(key)
                .map_err(map_storage_err)?
                .map(|v| entry_size_bytes(store_name, v.value().len()))
                .transpose()?
                .unwrap_or(0);
            let new_bytes = entry_size_bytes(store_name, schema_json.len())?;
            apply_quota_delta(
                &write_txn,
                self.storage,
                top_site,
                origin,
                old_bytes,
                new_bytes,
            )?;
            stores.insert(key, schema_json).map_err(map_storage_err)?;
        }
        write_txn.commit().map_err(map_commit_err)?;
        Ok(())
    }

    /// Open or upgrade a database version. Rejects version `0` and downgrades with [`NetError::Storage`].
    pub fn open_db(
        &self,
        profile_id: &str,
        top_site: &str,
        origin: &str,
        db_name: &str,
        version: u64,
    ) -> Result<u64, NetError> {
        if version == 0 {
            return Err(NetError::Storage {
                message: "IndexedDB version must be >= 1".to_owned(),
            });
        }
        let write_txn = self.storage.database().begin_write().map_err(map_txn_err)?;
        let active_version = {
            let mut meta = write_txn
                .open_table(IDB_META_TABLE)
                .map_err(map_table_err)?;
            let key = (profile_id, top_site, origin, db_name);
            if let Some(existing) = meta.get(key).map_err(map_storage_err)? {
                let current = existing.value();
                if version < current {
                    return Err(NetError::Storage {
                        message: format!(
                            "IndexedDB version downgrade rejected for `{db_name}`: requested {version} < current {current}"
                        ),
                    });
                }
            }
            meta.insert(key, version).map_err(map_storage_err)?;
            version
        };
        write_txn.commit().map_err(map_commit_err)?;
        Ok(active_version)
    }

    /// Insert or replace a record while atomically enforcing [`PartitionedStorage`] quotas.
    #[allow(clippy::too_many_arguments)]
    pub fn put(
        &self,
        profile_id: &str,
        top_site: &str,
        origin: &str,
        db_name: &str,
        store_name: &str,
        key: &str,
        value: &[u8],
    ) -> Result<(), NetError> {
        let new_bytes = entry_size_bytes(key, value.len())?;
        let write_txn = self.storage.database().begin_write().map_err(map_txn_err)?;
        {
            let mut records = write_txn
                .open_table(IDB_RECORDS_TABLE)
                .map_err(map_table_err)?;
            let rkey = (profile_id, top_site, origin, db_name, store_name, key);
            let old_bytes = records
                .get(rkey)
                .map_err(map_storage_err)?
                .map(|g| entry_size_bytes(key, g.value().len()))
                .transpose()?
                .unwrap_or(0);

            apply_quota_delta(
                &write_txn,
                self.storage,
                top_site,
                origin,
                old_bytes,
                new_bytes,
            )?;
            records.insert(rkey, value).map_err(map_storage_err)?;
        }
        write_txn.commit().map_err(map_commit_err)?;
        Ok(())
    }

    /// Read a record value if present.
    pub fn get(
        &self,
        profile_id: &str,
        top_site: &str,
        origin: &str,
        db_name: &str,
        store_name: &str,
        key: &str,
    ) -> Result<Option<Vec<u8>>, NetError> {
        let read_txn = self.storage.database().begin_read().map_err(map_txn_err)?;
        let table = read_txn
            .open_table(IDB_RECORDS_TABLE)
            .map_err(map_table_err)?;
        let value = table
            .get((profile_id, top_site, origin, db_name, store_name, key))
            .map_err(map_storage_err)?
            .map(|g| g.value().to_vec());
        Ok(value)
    }

    /// Delete a record and release its reserved quota bytes atomically.
    pub fn delete(
        &self,
        profile_id: &str,
        top_site: &str,
        origin: &str,
        db_name: &str,
        store_name: &str,
        key: &str,
    ) -> Result<bool, NetError> {
        let write_txn = self.storage.database().begin_write().map_err(map_txn_err)?;
        let removed = {
            let mut records = write_txn
                .open_table(IDB_RECORDS_TABLE)
                .map_err(map_table_err)?;
            let rkey = (profile_id, top_site, origin, db_name, store_name, key);
            let Some(guard) = records.remove(rkey).map_err(map_storage_err)? else {
                return Ok(false);
            };
            let freed = entry_size_bytes(key, guard.value().len())?;
            release_quota(&write_txn, top_site, origin, freed)?;
            true
        };
        write_txn.commit().map_err(map_commit_err)?;
        Ok(removed)
    }

    /// Return up to `limit` `(key, value)` pairs within `[start_key, end_key]` (inclusive).
    #[allow(clippy::too_many_arguments)]
    pub fn get_range(
        &self,
        profile_id: &str,
        top_site: &str,
        origin: &str,
        db_name: &str,
        store_name: &str,
        start_key: Option<&str>,
        end_key: Option<&str>,
        limit: usize,
    ) -> Result<Vec<(String, Vec<u8>)>, NetError> {
        if limit == 0 {
            return Ok(Vec::new());
        }
        let read_txn = self.storage.database().begin_read().map_err(map_txn_err)?;
        let table = read_txn
            .open_table(IDB_RECORDS_TABLE)
            .map_err(map_table_err)?;
        let mut results = Vec::new();
        for item in table.iter().map_err(map_storage_err)? {
            let (k, v) = item.map_err(map_storage_err)?;
            let (p, t, o, d, s, key) = k.value();
            if p != profile_id || t != top_site || o != origin || d != db_name || s != store_name {
                continue;
            }
            if start_key.is_some_and(|start| key < start) {
                continue;
            }
            if end_key.is_some_and(|end| key > end) {
                continue;
            }
            results.push((key.to_owned(), v.value().to_vec()));
            if results.len() >= limit {
                break;
            }
        }
        Ok(results)
    }

    /// Delete every record inside a single object store and reclaim its quota bytes.
    pub fn clear_store(
        &self,
        profile_id: &str,
        top_site: &str,
        origin: &str,
        db_name: &str,
        store_name: &str,
    ) -> Result<usize, NetError> {
        let write_txn = self.storage.database().begin_write().map_err(map_txn_err)?;
        let count = {
            let mut records = write_txn
                .open_table(IDB_RECORDS_TABLE)
                .map_err(map_table_err)?;
            let mut keys = Vec::new();
            let mut freed = 0u64;
            for item in records.iter().map_err(map_storage_err)? {
                let (k, v) = item.map_err(map_storage_err)?;
                let (p, t, o, d, s, key) = k.value();
                if p == profile_id
                    && t == top_site
                    && o == origin
                    && d == db_name
                    && s == store_name
                {
                    freed = freed.saturating_add(entry_size_bytes(key, v.value().len())?);
                    keys.push(key.to_owned());
                }
            }
            for key in &keys {
                let _ = records
                    .remove((
                        profile_id,
                        top_site,
                        origin,
                        db_name,
                        store_name,
                        key.as_str(),
                    ))
                    .map_err(map_storage_err)?;
            }
            if freed > 0 {
                release_quota(&write_txn, top_site, origin, freed)?;
            }
            keys.len()
        };
        write_txn.commit().map_err(map_commit_err)?;
        Ok(count)
    }

    /// Delete a single database's metadata, store schemas, and records, reclaiming quota bytes.
    pub fn delete_db(
        &self,
        profile_id: &str,
        top_site: &str,
        origin: &str,
        db_name: &str,
    ) -> Result<(), NetError> {
        let write_txn = self.storage.database().begin_write().map_err(map_txn_err)?;
        {
            let mut records = write_txn
                .open_table(IDB_RECORDS_TABLE)
                .map_err(map_table_err)?;
            let mut record_keys = Vec::new();
            let mut freed = 0u64;
            for item in records.iter().map_err(map_storage_err)? {
                let (k, v) = item.map_err(map_storage_err)?;
                let (p, t, o, d, s, key) = k.value();
                if p == profile_id && t == top_site && o == origin && d == db_name {
                    freed = freed.saturating_add(entry_size_bytes(key, v.value().len())?);
                    record_keys.push((s.to_owned(), key.to_owned()));
                }
            }
            for (s, key) in &record_keys {
                let _ = records
                    .remove((
                        profile_id,
                        top_site,
                        origin,
                        db_name,
                        s.as_str(),
                        key.as_str(),
                    ))
                    .map_err(map_storage_err)?;
            }
            drop(records);

            let mut stores = write_txn
                .open_table(IDB_STORES_TABLE)
                .map_err(map_table_err)?;
            let mut store_keys = Vec::new();
            for item in stores.iter().map_err(map_storage_err)? {
                let (k, v) = item.map_err(map_storage_err)?;
                let (p, t, o, d, s) = k.value();
                if p == profile_id && t == top_site && o == origin && d == db_name {
                    freed = freed.saturating_add(entry_size_bytes(s, v.value().len())?);
                    store_keys.push(s.to_owned());
                }
            }
            for s in &store_keys {
                let _ = stores
                    .remove((profile_id, top_site, origin, db_name, s.as_str()))
                    .map_err(map_storage_err)?;
            }
            drop(stores);

            let mut meta = write_txn
                .open_table(IDB_META_TABLE)
                .map_err(map_table_err)?;
            let _ = meta
                .remove((profile_id, top_site, origin, db_name))
                .map_err(map_storage_err)?;
            drop(meta);

            if freed > 0 {
                release_quota(&write_txn, top_site, origin, freed)?;
            }
        }
        write_txn.commit().map_err(map_commit_err)?;
        Ok(())
    }

    /// Export all databases, store schemas, and records for `(profile_id, top_site, origin)`.
    pub fn export_origin(
        &self,
        profile_id: &str,
        top_site: &str,
        origin: &str,
    ) -> Result<Vec<IdbExportedDb>, NetError> {
        let read_txn = self.storage.database().begin_read().map_err(map_txn_err)?;
        let mut by_db: BTreeMap<String, IdbExportedDb> = BTreeMap::new();

        let meta = read_txn.open_table(IDB_META_TABLE).map_err(map_table_err)?;
        for item in meta.iter().map_err(map_storage_err)? {
            let (k, v) = item.map_err(map_storage_err)?;
            let (p, t, o, d) = k.value();
            if p == profile_id && t == top_site && o == origin {
                by_db.insert(
                    d.to_owned(),
                    IdbExportedDb {
                        name: d.to_owned(),
                        version: v.value(),
                        stores: Vec::new(),
                        records: Vec::new(),
                    },
                );
            }
        }

        let stores = read_txn
            .open_table(IDB_STORES_TABLE)
            .map_err(map_table_err)?;
        for item in stores.iter().map_err(map_storage_err)? {
            let (k, v) = item.map_err(map_storage_err)?;
            let (p, t, o, d, s) = k.value();
            if p == profile_id && t == top_site && o == origin {
                let entry = by_db.entry(d.to_owned()).or_insert_with(|| IdbExportedDb {
                    name: d.to_owned(),
                    version: 1,
                    stores: Vec::new(),
                    records: Vec::new(),
                });
                entry.stores.push((s.to_owned(), v.value().to_vec()));
            }
        }

        let records = read_txn
            .open_table(IDB_RECORDS_TABLE)
            .map_err(map_table_err)?;
        for item in records.iter().map_err(map_storage_err)? {
            let (k, v) = item.map_err(map_storage_err)?;
            let (p, t, o, d, s, key) = k.value();
            if p == profile_id && t == top_site && o == origin {
                let entry = by_db.entry(d.to_owned()).or_insert_with(|| IdbExportedDb {
                    name: d.to_owned(),
                    version: 1,
                    stores: Vec::new(),
                    records: Vec::new(),
                });
                entry
                    .records
                    .push((s.to_owned(), key.to_owned(), v.value().to_vec()));
            }
        }

        Ok(by_db.into_values().collect())
    }

    /// Remove all `IndexedDB` databases and records for `(profile_id, origin)` and reclaim quotas.
    pub fn clear_origin(&self, profile_id: &str, origin: &str) -> Result<usize, NetError> {
        let write_txn = self.storage.database().begin_write().map_err(map_txn_err)?;
        let removed_count = {
            let mut freed_by_site: BTreeMap<String, u64> = BTreeMap::new();
            let mut record_keys = Vec::new();
            let mut records = write_txn
                .open_table(IDB_RECORDS_TABLE)
                .map_err(map_table_err)?;
            for item in records.iter().map_err(map_storage_err)? {
                let (k, v) = item.map_err(map_storage_err)?;
                let (p, t, o, d, s, key) = k.value();
                if p == profile_id && o == origin {
                    let bytes = entry_size_bytes(key, v.value().len())?;
                    let entry = freed_by_site.entry(t.to_owned()).or_insert(0);
                    *entry = entry.saturating_add(bytes);
                    record_keys.push((t.to_owned(), d.to_owned(), s.to_owned(), key.to_owned()));
                }
            }
            for (t, d, s, key) in &record_keys {
                let _ = records
                    .remove((
                        profile_id,
                        t.as_str(),
                        origin,
                        d.as_str(),
                        s.as_str(),
                        key.as_str(),
                    ))
                    .map_err(map_storage_err)?;
            }
            drop(records);

            let mut store_keys = Vec::new();
            let mut stores = write_txn
                .open_table(IDB_STORES_TABLE)
                .map_err(map_table_err)?;
            for item in stores.iter().map_err(map_storage_err)? {
                let (k, v) = item.map_err(map_storage_err)?;
                let (p, t, o, d, s) = k.value();
                if p == profile_id && o == origin {
                    let size = entry_size_bytes(s, v.value().len())?;
                    *freed_by_site.entry(t.to_owned()).or_insert(0) += size;
                    store_keys.push((t.to_owned(), d.to_owned(), s.to_owned()));
                }
            }
            for (t, d, s) in &store_keys {
                let _ = stores
                    .remove((profile_id, t.as_str(), origin, d.as_str(), s.as_str()))
                    .map_err(map_storage_err)?;
            }
            drop(stores);

            let mut meta_keys = Vec::new();
            let mut meta = write_txn
                .open_table(IDB_META_TABLE)
                .map_err(map_table_err)?;
            for item in meta.iter().map_err(map_storage_err)? {
                let (k, _) = item.map_err(map_storage_err)?;
                let (p, t, o, d) = k.value();
                if p == profile_id && o == origin {
                    meta_keys.push((t.to_owned(), d.to_owned()));
                }
            }
            for (t, d) in &meta_keys {
                let _ = meta
                    .remove((profile_id, t.as_str(), origin, d.as_str()))
                    .map_err(map_storage_err)?;
            }
            drop(meta);

            for (site, freed) in freed_by_site {
                release_quota(&write_txn, &site, origin, freed)?;
            }
            record_keys.len()
        };
        write_txn.commit().map_err(map_commit_err)?;
        Ok(removed_count)
    }
}

fn apply_quota_delta(
    write_txn: &WriteTransaction,
    storage: &PartitionedStorage,
    top_site: &str,
    origin: &str,
    old_bytes: u64,
    new_bytes: u64,
) -> Result<(), NetError> {
    let quotas = storage.quotas();
    let mut origin_totals = write_txn
        .open_table(ORIGIN_BYTES_TABLE)
        .map_err(map_table_err)?;
    let mut top_site_totals = write_txn
        .open_table(TOP_SITE_BYTES_TABLE)
        .map_err(map_table_err)?;
    let mut profile_totals = write_txn
        .open_table(PROFILE_META_TABLE)
        .map_err(map_table_err)?;

    let origin_cur = origin_totals
        .get((top_site, origin))
        .map_err(map_storage_err)?
        .map_or(0, |g| g.value());
    let top_site_cur = top_site_totals
        .get(top_site)
        .map_err(map_storage_err)?
        .map_or(0, |g| g.value());
    let profile_cur = profile_totals
        .get(PROFILE_TOTAL_KEY)
        .map_err(map_storage_err)?
        .map_or(0, |g| g.value());

    let next_origin = project_bytes(
        "origin",
        origin_cur,
        old_bytes,
        new_bytes,
        quotas.max_origin_bytes,
    )?;
    let next_top_site = project_bytes(
        "top_site",
        top_site_cur,
        old_bytes,
        new_bytes,
        quotas.max_top_site_bytes,
    )?;
    let next_profile = project_bytes(
        "profile",
        profile_cur,
        old_bytes,
        new_bytes,
        quotas.max_profile_bytes,
    )?;

    origin_totals
        .insert((top_site, origin), next_origin)
        .map_err(map_storage_err)?;
    top_site_totals
        .insert(top_site, next_top_site)
        .map_err(map_storage_err)?;
    profile_totals
        .insert(PROFILE_TOTAL_KEY, next_profile)
        .map_err(map_storage_err)?;
    Ok(())
}

fn release_quota(
    write_txn: &WriteTransaction,
    top_site: &str,
    origin: &str,
    freed: u64,
) -> Result<(), NetError> {
    let mut origin_totals = write_txn
        .open_table(ORIGIN_BYTES_TABLE)
        .map_err(map_table_err)?;
    let mut top_site_totals = write_txn
        .open_table(TOP_SITE_BYTES_TABLE)
        .map_err(map_table_err)?;
    let mut profile_totals = write_txn
        .open_table(PROFILE_META_TABLE)
        .map_err(map_table_err)?;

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
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::StorageQuotas;

    #[test]
    fn version_upgrade_and_downgrade_rejection() -> Result<(), NetError> {
        let storage = PartitionedStorage::in_memory()?;
        let idb = IndexedDbStore::open(&storage)?;
        assert!(
            idb.open_db("p1", "https://a.test", "https://a.test", "app", 0)
                .is_err()
        );
        assert_eq!(
            idb.open_db("p1", "https://a.test", "https://a.test", "app", 1)?,
            1
        );
        assert_eq!(
            idb.open_db("p1", "https://a.test", "https://a.test", "app", 3)?,
            3
        );
        assert!(
            idb.open_db("p1", "https://a.test", "https://a.test", "app", 2)
                .is_err()
        );
        Ok(())
    }

    #[test]
    fn partition_isolation_range_and_clear_origin() -> Result<(), NetError> {
        let storage = PartitionedStorage::in_memory()?;
        let idb = IndexedDbStore::open(&storage)?;
        idb.open_db("p1", "https://a.test", "https://x.test", "db", 1)?;
        idb.put(
            "p1",
            "https://a.test",
            "https://x.test",
            "db",
            "items",
            "k1",
            b"v1",
        )?;
        idb.put(
            "p1",
            "https://a.test",
            "https://x.test",
            "db",
            "items",
            "k2",
            b"v2",
        )?;
        idb.put(
            "p1",
            "https://a.test",
            "https://x.test",
            "db",
            "items",
            "k3",
            b"v3",
        )?;
        idb.put(
            "p1",
            "https://b.test",
            "https://x.test",
            "db",
            "items",
            "k1",
            b"other",
        )?;

        assert_eq!(
            idb.get(
                "p2",
                "https://a.test",
                "https://x.test",
                "db",
                "items",
                "k1"
            )?,
            None
        );
        let range = idb.get_range(
            "p1",
            "https://a.test",
            "https://x.test",
            "db",
            "items",
            Some("k1"),
            Some("k3"),
            2,
        )?;
        assert_eq!(range.len(), 2);
        assert_eq!(range[0].0, "k1");
        assert_eq!(range[1].0, "k2");

        assert!(storage.profile_bytes()? > 0);
        let removed = idb.clear_origin("p1", "https://x.test")?;
        assert_eq!(removed, 4);
        assert_eq!(storage.profile_bytes()?, 0);
        Ok(())
    }

    #[test]
    fn enforces_shared_storage_quota() -> Result<(), NetError> {
        let storage = PartitionedStorage::in_memory_with_quotas(StorageQuotas {
            max_origin_bytes: 10,
            max_top_site_bytes: 20,
            max_profile_bytes: 20,
        })?;
        let idb = IndexedDbStore::open(&storage)?;
        idb.put(
            "p1",
            "https://a.test",
            "https://a.test",
            "db",
            "s",
            "k",
            b"12345",
        )?;
        let err = idb.put(
            "p1",
            "https://a.test",
            "https://a.test",
            "db",
            "s",
            "k2",
            b"123456",
        );
        assert!(matches!(err, Err(NetError::QuotaExceeded { .. })));
        Ok(())
    }

    #[test]
    fn schema_export_and_delete_db_persist_across_reopen() -> Result<(), NetError> {
        let dir = std::env::temp_dir().join(format!(
            "axp_idb_persist_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos())
        ));
        std::fs::create_dir_all(&dir).map_err(|err| NetError::Io {
            message: err.to_string(),
        })?;
        let db_path = dir.join("storage.redb");

        let schema_v1 = br#"{"key_path":"id","auto_increment":true,"indices":[]}"#;
        let schema_v2 =
            br#"{"key_path":"id","auto_increment":true,"indices":[{"name":"by_email"}]}"#;
        {
            let storage = PartitionedStorage::open(&db_path)?;
            let idb = IndexedDbStore::open(&storage)?;
            let _ = idb.open_db("p1", "https://a.test", "https://a.test", "app", 2)?;
            idb.upsert_store_meta(
                "p1",
                "https://a.test",
                "https://a.test",
                "app",
                "users",
                schema_v1,
            )?;
            idb.upsert_store_meta(
                "p1",
                "https://a.test",
                "https://a.test",
                "app",
                "users",
                schema_v2,
            )?;
            idb.put(
                "p1",
                "https://a.test",
                "https://a.test",
                "app",
                "users",
                "1",
                b"alice",
            )?;
            let _ = idb.open_db("p1", "https://a.test", "https://a.test", "keep", 1)?;
            idb.put(
                "p1",
                "https://a.test",
                "https://a.test",
                "keep",
                "notes",
                "n1",
                b"hi",
            )?;
        }

        let bytes_after_app_delete = {
            let storage = PartitionedStorage::open(&db_path)?;
            let idb = IndexedDbStore::open(&storage)?;
            let exported = idb.export_origin("p1", "https://a.test", "https://a.test")?;
            assert_eq!(exported.len(), 2);
            assert_eq!(
                exported[0],
                IdbExportedDb {
                    name: "app".to_owned(),
                    version: 2,
                    stores: vec![("users".to_owned(), schema_v2.to_vec())],
                    records: vec![("users".to_owned(), "1".to_owned(), b"alice".to_vec())],
                }
            );
            assert_eq!(
                exported[1],
                IdbExportedDb {
                    name: "keep".to_owned(),
                    version: 1,
                    stores: Vec::new(),
                    records: vec![("notes".to_owned(), "n1".to_owned(), b"hi".to_vec())],
                }
            );
            let before = storage.profile_bytes()?;
            idb.delete_db("p1", "https://a.test", "https://a.test", "app")?;
            let after = storage.profile_bytes()?;
            assert!(after < before);
            after
        };

        {
            let storage = PartitionedStorage::open(&db_path)?;
            let idb = IndexedDbStore::open(&storage)?;
            assert_eq!(storage.profile_bytes()?, bytes_after_app_delete);
            let exported = idb.export_origin("p1", "https://a.test", "https://a.test")?;
            assert_eq!(exported.len(), 1);
            assert_eq!(exported[0].name, "keep");
        }

        let _ = std::fs::remove_dir_all(&dir);
        Ok(())
    }
}
