//! Pure-Rust durable `IndexedDB` v3 engine with transactions, indices, cursors, and quotas.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use super::idb_helpers::{
    IdbDatabase, IdbIndex, IdbObjectStore, estimate_value_bytes, insert_into_index,
    load_databases_from_path, push_cursor_entry, remove_from_index, resolve_record_key,
    save_databases_to_path,
};
use super::idb_types::{
    IdbCursorDirection, IdbCursorEntry, IdbIndexSpec, IdbKey, IdbKeyRange, IdbRecord, StorageError,
};

/// Default total storage quota enforced per [`IndexedDbEngine`] instance (50 MiB).
pub const DEFAULT_IDB_QUOTA_BYTES: usize = 50 * 1024 * 1024;

struct ActiveTx {
    db_name: String,
    snapshot: IdbDatabase,
}

/// Pure-Rust `IndexedDB` v3 engine supporting schema upgrades, secondary indices,
/// cursors in all four directions, atomic transaction rollback, quotas, and JSON persistence.
#[derive(Debug, Clone)]
pub struct IndexedDbEngine {
    databases: BTreeMap<String, IdbDatabase>,
    active_txs: BTreeMap<u64, ActiveTx>,
    next_tx_id: u64,
    quota_bytes: usize,
    used_bytes: usize,
}

impl std::fmt::Debug for ActiveTx {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ActiveTx")
            .field("db_name", &self.db_name)
            .finish()
    }
}

impl Clone for ActiveTx {
    fn clone(&self) -> Self {
        Self {
            db_name: self.db_name.clone(),
            snapshot: self.snapshot.clone(),
        }
    }
}

impl Default for IndexedDbEngine {
    fn default() -> Self {
        Self::new()
    }
}

impl IndexedDbEngine {
    /// Create an empty engine with [`DEFAULT_IDB_QUOTA_BYTES`].
    pub fn new() -> Self {
        Self::with_quota(DEFAULT_IDB_QUOTA_BYTES)
    }

    /// Create an empty engine with a custom byte quota.
    pub fn with_quota(quota_bytes: usize) -> Self {
        Self {
            databases: BTreeMap::new(),
            active_txs: BTreeMap::new(),
            next_tx_id: 1,
            quota_bytes,
            used_bytes: 0,
        }
    }

    /// Configured quota ceiling in bytes.
    pub fn quota_bytes(&self) -> usize {
        self.quota_bytes
    }

    /// Approximate bytes currently stored across all databases.
    pub fn used_bytes(&self) -> usize {
        self.used_bytes
    }

    /// Open or upgrade a database to `version`.
    ///
    /// Rejects `version == 0` with [`StorageError::DataError`] and downgrades with
    /// [`StorageError::VersionError`].
    pub fn open_database(&mut self, name: &str, version: u64) -> Result<u64, StorageError> {
        if version == 0 {
            return Err(StorageError::DataError(
                "database version must be >= 1".to_owned(),
            ));
        }
        if let Some(db) = self.databases.get_mut(name) {
            if version < db.version {
                return Err(StorageError::VersionError {
                    requested: version,
                    existing: db.version,
                });
            }
            db.version = version;
            return Ok(db.version);
        }
        self.databases.insert(
            name.to_owned(),
            IdbDatabase {
                version,
                stores: BTreeMap::new(),
            },
        );
        Ok(version)
    }

    /// Delete a database by name, returning `true` if it existed.
    pub fn delete_database(&mut self, name: &str) -> Result<bool, StorageError> {
        if self.active_txs.values().any(|tx| tx.db_name == name) {
            return Err(StorageError::InvalidState(
                "cannot delete database with an active transaction".to_owned(),
            ));
        }
        let removed = self.databases.remove(name).is_some();
        if removed {
            self.recompute_used_bytes();
        }
        Ok(removed)
    }

    /// Return the current version of a database if it exists.
    pub fn database_version(&self, name: &str) -> Option<u64> {
        self.databases.get(name).map(|db| db.version)
    }

    /// List all database names in sorted order.
    pub fn database_names(&self) -> Vec<String> {
        self.databases.keys().cloned().collect()
    }

    /// Begin an atomic transaction on `db_name` and return its transaction ID.
    pub fn begin_transaction(&mut self, db_name: &str) -> Result<u64, StorageError> {
        if self.active_txs.values().any(|tx| tx.db_name == db_name) {
            return Err(StorageError::InvalidState(format!(
                "database `{db_name}` already has an active transaction"
            )));
        }
        let db = self
            .databases
            .get(db_name)
            .ok_or_else(|| StorageError::NotFound(format!("database `{db_name}`")))?;
        let tx_id = self.next_tx_id;
        self.next_tx_id = self.next_tx_id.saturating_add(1);
        self.active_txs.insert(
            tx_id,
            ActiveTx {
                db_name: db_name.to_owned(),
                snapshot: db.clone(),
            },
        );
        Ok(tx_id)
    }

    /// Commit an active transaction, making all mutations durable in memory.
    pub fn commit_transaction(&mut self, tx_id: u64) -> Result<(), StorageError> {
        if self.active_txs.remove(&tx_id).is_none() {
            return Err(StorageError::TransactionInactive);
        }
        Ok(())
    }

    /// Abort an active transaction, rolling back schema and record mutations atomically.
    pub fn abort_transaction(&mut self, tx_id: u64) -> Result<(), StorageError> {
        let tx = self
            .active_txs
            .remove(&tx_id)
            .ok_or(StorageError::TransactionInactive)?;
        self.databases.insert(tx.db_name, tx.snapshot);
        self.recompute_used_bytes();
        Ok(())
    }

    /// Create an object store inside `db_name`.
    pub fn create_object_store(
        &mut self,
        db_name: &str,
        store_name: &str,
        key_path: Option<String>,
        auto_increment: bool,
    ) -> Result<(), StorageError> {
        let db = self.db_mut(db_name)?;
        if db.stores.contains_key(store_name) {
            return Err(StorageError::ConstraintError(format!(
                "object store `{store_name}` already exists"
            )));
        }
        db.stores.insert(
            store_name.to_owned(),
            IdbObjectStore {
                key_path,
                auto_increment,
                next_id: 1,
                records: BTreeMap::new(),
                indices: BTreeMap::new(),
            },
        );
        Ok(())
    }

    /// Delete an object store from `db_name`.
    pub fn delete_object_store(
        &mut self,
        db_name: &str,
        store_name: &str,
    ) -> Result<(), StorageError> {
        let db = self.db_mut(db_name)?;
        if db.stores.remove(store_name).is_none() {
            return Err(StorageError::NotFound(format!(
                "object store `{store_name}`"
            )));
        }
        self.recompute_used_bytes();
        Ok(())
    }

    /// Create a secondary index on `store_name`, backfilling existing records.
    pub fn create_index(
        &mut self,
        db_name: &str,
        store_name: &str,
        spec: IdbIndexSpec,
    ) -> Result<(), StorageError> {
        let store = self.store_mut(db_name, store_name)?;
        if store.indices.contains_key(&spec.name) {
            return Err(StorageError::ConstraintError(format!(
                "index `{}` already exists",
                spec.name
            )));
        }
        let mut index = IdbIndex {
            spec: spec.clone(),
            entries: BTreeMap::new(),
        };
        for (pk, val) in &store.records {
            insert_into_index(&mut index, pk, val)?;
        }
        store.indices.insert(spec.name, index);
        Ok(())
    }

    /// Delete a secondary index from `store_name`.
    pub fn delete_index(
        &mut self,
        db_name: &str,
        store_name: &str,
        index_name: &str,
    ) -> Result<(), StorageError> {
        let store = self.store_mut(db_name, store_name)?;
        if store.indices.remove(index_name).is_none() {
            return Err(StorageError::NotFound(format!("index `{index_name}`")));
        }
        Ok(())
    }

    /// Insert or overwrite a record and update all secondary indices atomically.
    pub fn put(
        &mut self,
        db_name: &str,
        store_name: &str,
        key: Option<IdbKey>,
        value: serde_json::Value,
    ) -> Result<IdbKey, StorageError> {
        self.write_record(db_name, store_name, key, value, true)
    }

    /// Insert a new record, failing with [`StorageError::ConstraintError`] if the key exists.
    pub fn add(
        &mut self,
        db_name: &str,
        store_name: &str,
        key: Option<IdbKey>,
        value: serde_json::Value,
    ) -> Result<IdbKey, StorageError> {
        self.write_record(db_name, store_name, key, value, false)
    }

    /// Retrieve a single record value by primary key.
    pub fn get(
        &self,
        db_name: &str,
        store_name: &str,
        key: &IdbKey,
    ) -> Result<Option<serde_json::Value>, StorageError> {
        let store = self.store_ref(db_name, store_name)?;
        Ok(store.records.get(key).cloned())
    }

    /// Retrieve records matching an optional key range and limit in ascending primary key order.
    pub fn get_all(
        &self,
        db_name: &str,
        store_name: &str,
        range: Option<&IdbKeyRange>,
        limit: Option<usize>,
    ) -> Result<Vec<IdbRecord>, StorageError> {
        let store = self.store_ref(db_name, store_name)?;
        let iter = store
            .records
            .iter()
            .filter(|(k, _)| range.is_none_or(|r| r.includes(k)))
            .map(|(k, v)| IdbRecord {
                key: k.clone(),
                value: v.clone(),
            });
        Ok(match limit {
            Some(n) => iter.take(n).collect(),
            None => iter.collect(),
        })
    }

    /// Delete a record by primary key, removing its entries from all secondary indices.
    pub fn delete(
        &mut self,
        db_name: &str,
        store_name: &str,
        key: &IdbKey,
    ) -> Result<bool, StorageError> {
        let store = self.store_mut(db_name, store_name)?;
        let Some(old_val) = store.records.remove(key) else {
            return Ok(false);
        };
        for index in store.indices.values_mut() {
            remove_from_index(index, key, &old_val);
        }
        self.recompute_used_bytes();
        Ok(true)
    }

    /// Remove all records and index entries from `store_name`.
    pub fn clear(&mut self, db_name: &str, store_name: &str) -> Result<(), StorageError> {
        let store = self.store_mut(db_name, store_name)?;
        store.records.clear();
        for index in store.indices.values_mut() {
            index.entries.clear();
        }
        self.recompute_used_bytes();
        Ok(())
    }

    /// Count records matching an optional primary key range.
    pub fn count(
        &self,
        db_name: &str,
        store_name: &str,
        range: Option<&IdbKeyRange>,
    ) -> Result<usize, StorageError> {
        let store = self.store_ref(db_name, store_name)?;
        Ok(store
            .records
            .keys()
            .filter(|k| range.is_none_or(|r| r.includes(k)))
            .count())
    }

    /// Retrieve the first matching record from a secondary index.
    pub fn index_get(
        &self,
        db_name: &str,
        store_name: &str,
        index_name: &str,
        range: &IdbKeyRange,
    ) -> Result<Option<IdbRecord>, StorageError> {
        let mut results =
            self.index_get_all(db_name, store_name, index_name, Some(range), Some(1))?;
        Ok(results.pop())
    }

    /// Retrieve records matching an optional index key range in ascending `(index_key, primary_key)` order.
    pub fn index_get_all(
        &self,
        db_name: &str,
        store_name: &str,
        index_name: &str,
        range: Option<&IdbKeyRange>,
        limit: Option<usize>,
    ) -> Result<Vec<IdbRecord>, StorageError> {
        let store = self.store_ref(db_name, store_name)?;
        let index = store
            .indices
            .get(index_name)
            .ok_or_else(|| StorageError::NotFound(format!("index `{index_name}`")))?;
        let mut out = Vec::new();
        for (idx_key, pks) in &index.entries {
            if range.is_some_and(|r| !r.includes(idx_key)) {
                continue;
            }
            for pk in pks {
                if let Some(val) = store.records.get(pk) {
                    out.push(IdbRecord {
                        key: pk.clone(),
                        value: val.clone(),
                    });
                    if limit.is_some_and(|max| out.len() >= max) {
                        return Ok(out);
                    }
                }
            }
        }
        Ok(out)
    }

    /// Count index entries matching an optional index key range.
    pub fn index_count(
        &self,
        db_name: &str,
        store_name: &str,
        index_name: &str,
        range: Option<&IdbKeyRange>,
    ) -> Result<usize, StorageError> {
        let store = self.store_ref(db_name, store_name)?;
        let index = store
            .indices
            .get(index_name)
            .ok_or_else(|| StorageError::NotFound(format!("index `{index_name}`")))?;
        Ok(index
            .entries
            .iter()
            .filter(|(k, _)| range.is_none_or(|r| r.includes(k)))
            .map(|(_, pks)| pks.len())
            .sum())
    }

    /// Materialize cursor entries over an object store in the specified [`IdbCursorDirection`].
    pub fn open_cursor(
        &self,
        db_name: &str,
        store_name: &str,
        range: Option<&IdbKeyRange>,
        direction: IdbCursorDirection,
    ) -> Result<Vec<IdbCursorEntry>, StorageError> {
        let store = self.store_ref(db_name, store_name)?;
        let mut entries: Vec<IdbCursorEntry> = store
            .records
            .iter()
            .filter(|(k, _)| range.is_none_or(|r| r.includes(k)))
            .map(|(k, v)| IdbCursorEntry {
                key: k.clone(),
                primary_key: k.clone(),
                value: v.clone(),
            })
            .collect();
        if matches!(
            direction,
            IdbCursorDirection::Prev | IdbCursorDirection::PrevUnique
        ) {
            entries.reverse();
        }
        Ok(entries)
    }

    /// Materialize cursor entries over a secondary index in the specified [`IdbCursorDirection`].
    pub fn open_index_cursor(
        &self,
        db_name: &str,
        store_name: &str,
        index_name: &str,
        range: Option<&IdbKeyRange>,
        direction: IdbCursorDirection,
    ) -> Result<Vec<IdbCursorEntry>, StorageError> {
        let store = self.store_ref(db_name, store_name)?;
        let index = store
            .indices
            .get(index_name)
            .ok_or_else(|| StorageError::NotFound(format!("index `{index_name}`")))?;
        let mut out = Vec::new();
        let groups: Vec<(&IdbKey, &BTreeSet<IdbKey>)> = match direction {
            IdbCursorDirection::Next | IdbCursorDirection::NextUnique => index
                .entries
                .iter()
                .filter(|(k, _)| range.is_none_or(|r| r.includes(k)))
                .collect(),
            IdbCursorDirection::Prev | IdbCursorDirection::PrevUnique => index
                .entries
                .iter()
                .rev()
                .filter(|(k, _)| range.is_none_or(|r| r.includes(k)))
                .collect(),
        };
        for (idx_key, pks) in groups {
            match direction {
                IdbCursorDirection::Next => {
                    for pk in pks {
                        push_cursor_entry(&mut out, store, idx_key, pk);
                    }
                }
                IdbCursorDirection::NextUnique | IdbCursorDirection::PrevUnique => {
                    if let Some(pk) = pks.iter().next() {
                        push_cursor_entry(&mut out, store, idx_key, pk);
                    }
                }
                IdbCursorDirection::Prev => {
                    for pk in pks.iter().rev() {
                        push_cursor_entry(&mut out, store, idx_key, pk);
                    }
                }
            }
        }
        Ok(out)
    }

    /// Atomically persist all databases to a JSON file at `path`.
    pub fn save_to_path(&self, path: &Path) -> Result<(), StorageError> {
        save_databases_to_path(&self.databases, path)
    }

    /// Load a previously persisted [`IndexedDbEngine`] from a JSON file at `path`.
    pub fn load_from_path(path: &Path, quota_bytes: usize) -> Result<Self, StorageError> {
        let databases = load_databases_from_path(path)?;
        let mut engine = Self::with_quota(quota_bytes);
        engine.databases = databases;
        engine.recompute_used_bytes();
        Ok(engine)
    }

    fn write_record(
        &mut self,
        db_name: &str,
        store_name: &str,
        key: Option<IdbKey>,
        value: serde_json::Value,
        overwrite: bool,
    ) -> Result<IdbKey, StorageError> {
        let value_size = estimate_value_bytes(&value);
        let (resolved_key, old_size) = {
            let store = self.store_ref(db_name, store_name)?;
            let k = resolve_record_key(store, key, &value)?;
            if !overwrite && store.records.contains_key(&k) {
                return Err(StorageError::ConstraintError(
                    "key already exists".to_owned(),
                ));
            }
            let old = store.records.get(&k).map(estimate_value_bytes).unwrap_or(0);
            (k, old)
        };
        let projected = self
            .used_bytes
            .saturating_sub(old_size)
            .saturating_add(value_size);
        if projected > self.quota_bytes {
            return Err(StorageError::QuotaExceeded {
                used: self.used_bytes,
                requested: value_size,
                limit: self.quota_bytes,
            });
        }
        let store = self.store_mut(db_name, store_name)?;
        let prev_val = store.records.get(&resolved_key).cloned();
        let prev_indices = store.indices.clone();

        if let Some(old_val) = &prev_val {
            for index in store.indices.values_mut() {
                remove_from_index(index, &resolved_key, old_val);
            }
        }
        for index in store.indices.values_mut() {
            if let Err(err) = insert_into_index(index, &resolved_key, &value) {
                store.indices = prev_indices;
                return Err(err);
            }
        }
        if store.auto_increment
            && let IdbKey::Number(n) = resolved_key
            && n >= 1.0
            && n.fract() == 0.0
        {
            let next = (n as u64).saturating_add(1);
            if next > store.next_id {
                store.next_id = next;
            }
        }
        store.records.insert(resolved_key.clone(), value);
        self.used_bytes = projected;
        Ok(resolved_key)
    }

    fn db_mut(&mut self, name: &str) -> Result<&mut IdbDatabase, StorageError> {
        self.databases
            .get_mut(name)
            .ok_or_else(|| StorageError::NotFound(format!("database `{name}`")))
    }

    fn store_ref(&self, db_name: &str, store_name: &str) -> Result<&IdbObjectStore, StorageError> {
        self.databases
            .get(db_name)
            .ok_or_else(|| StorageError::NotFound(format!("database `{db_name}`")))?
            .stores
            .get(store_name)
            .ok_or_else(|| StorageError::NotFound(format!("object store `{store_name}`")))
    }

    fn store_mut(
        &mut self,
        db_name: &str,
        store_name: &str,
    ) -> Result<&mut IdbObjectStore, StorageError> {
        self.db_mut(db_name)?
            .stores
            .get_mut(store_name)
            .ok_or_else(|| StorageError::NotFound(format!("object store `{store_name}`")))
    }

    fn recompute_used_bytes(&mut self) {
        self.used_bytes = self
            .databases
            .values()
            .flat_map(|db| db.stores.values())
            .flat_map(|s| s.records.values())
            .map(estimate_value_bytes)
            .sum();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn unique_index_violation_and_transaction_rollback() {
        let mut engine = IndexedDbEngine::new();
        engine.open_database("app", 1).unwrap();
        engine
            .create_object_store("app", "users", Some("id".to_owned()), false)
            .unwrap();
        engine
            .create_index(
                "app",
                "users",
                IdbIndexSpec {
                    name: "by_email".to_owned(),
                    key_path: "email".to_owned(),
                    unique: true,
                    multi_entry: false,
                },
            )
            .unwrap();

        engine
            .put(
                "app",
                "users",
                None,
                json!({"id": 1, "email": "a@example.com"}),
            )
            .unwrap();

        let tx = engine.begin_transaction("app").unwrap();
        engine
            .put(
                "app",
                "users",
                None,
                json!({"id": 2, "email": "b@example.com"}),
            )
            .unwrap();
        let err = engine.put(
            "app",
            "users",
            None,
            json!({"id": 3, "email": "a@example.com"}),
        );
        assert!(matches!(err, Err(StorageError::ConstraintError(_))));
        engine.abort_transaction(tx).unwrap();

        assert_eq!(engine.count("app", "users", None).unwrap(), 1);
    }

    #[test]
    fn index_cursor_all_four_directions() {
        let mut engine = IndexedDbEngine::new();
        engine.open_database("db", 1).unwrap();
        engine
            .create_object_store("db", "items", Some("id".to_owned()), false)
            .unwrap();
        engine
            .create_index(
                "db",
                "items",
                IdbIndexSpec {
                    name: "by_tag".to_owned(),
                    key_path: "tag".to_owned(),
                    unique: false,
                    multi_entry: false,
                },
            )
            .unwrap();
        engine
            .put("db", "items", None, json!({"id": 1, "tag": "a"}))
            .unwrap();
        engine
            .put("db", "items", None, json!({"id": 2, "tag": "a"}))
            .unwrap();
        engine
            .put("db", "items", None, json!({"id": 3, "tag": "b"}))
            .unwrap();

        let next: Vec<_> = engine
            .open_index_cursor("db", "items", "by_tag", None, IdbCursorDirection::Next)
            .unwrap()
            .into_iter()
            .map(|e| e.primary_key)
            .collect();
        assert_eq!(
            next,
            vec![
                IdbKey::number(1.0).unwrap(),
                IdbKey::number(2.0).unwrap(),
                IdbKey::number(3.0).unwrap(),
            ]
        );

        let next_u: Vec<_> = engine
            .open_index_cursor(
                "db",
                "items",
                "by_tag",
                None,
                IdbCursorDirection::NextUnique,
            )
            .unwrap()
            .into_iter()
            .map(|e| e.primary_key)
            .collect();
        assert_eq!(
            next_u,
            vec![IdbKey::number(1.0).unwrap(), IdbKey::number(3.0).unwrap()]
        );

        let prev: Vec<_> = engine
            .open_index_cursor("db", "items", "by_tag", None, IdbCursorDirection::Prev)
            .unwrap()
            .into_iter()
            .map(|e| e.primary_key)
            .collect();
        assert_eq!(
            prev,
            vec![
                IdbKey::number(3.0).unwrap(),
                IdbKey::number(2.0).unwrap(),
                IdbKey::number(1.0).unwrap(),
            ]
        );

        let prev_u: Vec<_> = engine
            .open_index_cursor(
                "db",
                "items",
                "by_tag",
                None,
                IdbCursorDirection::PrevUnique,
            )
            .unwrap()
            .into_iter()
            .map(|e| e.primary_key)
            .collect();
        assert_eq!(
            prev_u,
            vec![IdbKey::number(3.0).unwrap(), IdbKey::number(1.0).unwrap()]
        );
    }

    #[test]
    fn persistence_round_trip() {
        let mut engine = IndexedDbEngine::new();
        engine.open_database("persist", 2).unwrap();
        engine
            .create_object_store("persist", "kv", None, true)
            .unwrap();
        let k = engine
            .put(
                "persist",
                "kv",
                Some(IdbKey::Binary(vec![1, 2, 3])),
                json!({"ok": true}),
            )
            .unwrap();

        let dir = std::env::temp_dir().join("axp-idb-test-roundtrip");
        let path = dir.join("store.json");
        engine.save_to_path(&path).unwrap();

        let loaded = IndexedDbEngine::load_from_path(&path, DEFAULT_IDB_QUOTA_BYTES).unwrap();
        assert_eq!(loaded.database_version("persist"), Some(2));
        assert_eq!(
            loaded.get("persist", "kv", &k).unwrap(),
            Some(json!({"ok": true}))
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
