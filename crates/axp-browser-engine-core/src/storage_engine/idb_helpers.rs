//! Internal key extraction, index maintenance, and JSON snapshot helpers for `IndexedDB` v3.

use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File};
use std::io::Write;
use std::path::Path;

use serde::{Deserialize, Serialize};

use super::idb_types::{IdbCursorEntry, IdbIndexSpec, IdbKey, IdbRecord, StorageError};

#[derive(Debug, Clone)]
pub(super) struct IdbDatabase {
    pub(super) version: u64,
    pub(super) stores: BTreeMap<String, IdbObjectStore>,
}

#[derive(Debug, Clone)]
pub(super) struct IdbObjectStore {
    pub(super) key_path: Option<String>,
    pub(super) auto_increment: bool,
    pub(super) next_id: u64,
    pub(super) records: BTreeMap<IdbKey, serde_json::Value>,
    pub(super) indices: BTreeMap<String, IdbIndex>,
}

#[derive(Debug, Clone)]
pub(super) struct IdbIndex {
    pub(super) spec: IdbIndexSpec,
    pub(super) entries: BTreeMap<IdbKey, BTreeSet<IdbKey>>,
}

#[derive(Serialize, Deserialize)]
struct EngineSnapshot {
    databases: Vec<DbSnapshot>,
}

#[derive(Serialize, Deserialize)]
struct DbSnapshot {
    name: String,
    version: u64,
    stores: Vec<StoreSnapshot>,
}

#[derive(Serialize, Deserialize)]
struct StoreSnapshot {
    name: String,
    key_path: Option<String>,
    auto_increment: bool,
    next_id: u64,
    records: Vec<IdbRecord>,
    indices: Vec<IdbIndexSpec>,
}

pub(super) fn save_databases_to_path(
    databases: &BTreeMap<String, IdbDatabase>,
    path: &Path,
) -> Result<(), StorageError> {
    let snapshot = build_snapshot(databases);
    let bytes =
        serde_json::to_vec(&snapshot).map_err(|e| StorageError::Serialization(e.to_string()))?;
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent).map_err(|e| StorageError::Io(e.to_string()))?;
    }
    let mut tmp_name = path
        .file_name()
        .map(std::ffi::OsStr::to_os_string)
        .unwrap_or_default();
    tmp_name.push(".idb.tmp");
    let tmp_path = path.with_file_name(tmp_name);
    let mut file = File::create(&tmp_path).map_err(|e| StorageError::Io(e.to_string()))?;
    file.write_all(&bytes)
        .map_err(|e| StorageError::Io(e.to_string()))?;
    file.sync_all()
        .map_err(|e| StorageError::Io(e.to_string()))?;
    fs::rename(&tmp_path, path).map_err(|e| StorageError::Io(e.to_string()))?;
    Ok(())
}

pub(super) fn load_databases_from_path(
    path: &Path,
) -> Result<BTreeMap<String, IdbDatabase>, StorageError> {
    let bytes = fs::read(path).map_err(|e| StorageError::Io(e.to_string()))?;
    let snapshot: EngineSnapshot =
        serde_json::from_slice(&bytes).map_err(|e| StorageError::Serialization(e.to_string()))?;
    let mut databases = BTreeMap::new();
    for db_snap in snapshot.databases {
        let mut stores = BTreeMap::new();
        for st_snap in db_snap.stores {
            let mut records = BTreeMap::new();
            for rec in st_snap.records {
                records.insert(rec.key, rec.value);
            }
            let mut indices = BTreeMap::new();
            for spec in st_snap.indices {
                let mut idx = IdbIndex {
                    spec: spec.clone(),
                    entries: BTreeMap::new(),
                };
                for (pk, val) in &records {
                    insert_into_index(&mut idx, pk, val)?;
                }
                indices.insert(spec.name, idx);
            }
            stores.insert(
                st_snap.name,
                IdbObjectStore {
                    key_path: st_snap.key_path,
                    auto_increment: st_snap.auto_increment,
                    next_id: st_snap.next_id,
                    records,
                    indices,
                },
            );
        }
        databases.insert(
            db_snap.name,
            IdbDatabase {
                version: db_snap.version,
                stores,
            },
        );
    }
    Ok(databases)
}

fn build_snapshot(databases: &BTreeMap<String, IdbDatabase>) -> EngineSnapshot {
    let dbs = databases
        .iter()
        .map(|(name, db)| DbSnapshot {
            name: name.clone(),
            version: db.version,
            stores: db
                .stores
                .iter()
                .map(|(st_name, st)| StoreSnapshot {
                    name: st_name.clone(),
                    key_path: st.key_path.clone(),
                    auto_increment: st.auto_increment,
                    next_id: st.next_id,
                    records: st
                        .records
                        .iter()
                        .map(|(k, v)| IdbRecord {
                            key: k.clone(),
                            value: v.clone(),
                        })
                        .collect(),
                    indices: st.indices.values().map(|i| i.spec.clone()).collect(),
                })
                .collect(),
        })
        .collect();
    EngineSnapshot { databases: dbs }
}

pub(super) fn resolve_record_key(
    store: &IdbObjectStore,
    explicit: Option<IdbKey>,
    value: &serde_json::Value,
) -> Result<IdbKey, StorageError> {
    if let Some(k) = explicit {
        return Ok(k);
    }
    if let Some(path) = &store.key_path {
        let extracted = extract_key_path(value, path)
            .ok_or_else(|| StorageError::DataError(format!("missing key_path `{path}`")))?;
        return IdbKey::from_json(extracted);
    }
    if store.auto_increment {
        return IdbKey::number(store.next_id as f64);
    }
    Err(StorageError::DataError(
        "record requires an explicit key, key_path, or auto_increment".to_owned(),
    ))
}

fn extract_key_path<'a>(
    mut current: &'a serde_json::Value,
    key_path: &str,
) -> Option<&'a serde_json::Value> {
    for segment in key_path.split('.') {
        current = current.get(segment)?;
    }
    Some(current)
}

fn extract_index_keys(spec: &IdbIndexSpec, value: &serde_json::Value) -> Vec<IdbKey> {
    let Some(target) = extract_key_path(value, &spec.key_path) else {
        return Vec::new();
    };
    if spec.multi_entry
        && let serde_json::Value::Array(items) = target
    {
        let mut keys = Vec::new();
        for item in items {
            if let Ok(k) = IdbKey::from_json(item)
                && !keys.contains(&k)
            {
                keys.push(k);
            }
        }
        return keys;
    }
    IdbKey::from_json(target).into_iter().collect()
}

pub(super) fn insert_into_index(
    index: &mut IdbIndex,
    primary_key: &IdbKey,
    value: &serde_json::Value,
) -> Result<(), StorageError> {
    let keys = extract_index_keys(&index.spec, value);
    for key in keys {
        let set = index.entries.entry(key).or_default();
        if index.spec.unique && !set.is_empty() && !set.contains(primary_key) {
            return Err(StorageError::ConstraintError(format!(
                "unique index `{}` constraint violated",
                index.spec.name
            )));
        }
        set.insert(primary_key.clone());
    }
    Ok(())
}

pub(super) fn remove_from_index(
    index: &mut IdbIndex,
    primary_key: &IdbKey,
    value: &serde_json::Value,
) {
    let keys = extract_index_keys(&index.spec, value);
    for key in keys {
        if let Some(set) = index.entries.get_mut(&key) {
            set.remove(primary_key);
            if set.is_empty() {
                index.entries.remove(&key);
            }
        }
    }
}

pub(super) fn push_cursor_entry(
    out: &mut Vec<IdbCursorEntry>,
    store: &IdbObjectStore,
    idx_key: &IdbKey,
    pk: &IdbKey,
) {
    if let Some(val) = store.records.get(pk) {
        out.push(IdbCursorEntry {
            key: idx_key.clone(),
            primary_key: pk.clone(),
            value: val.clone(),
        });
    }
}

pub(super) fn estimate_value_bytes(value: &serde_json::Value) -> usize {
    serde_json::to_vec(value).map(|b| b.len()).unwrap_or(0)
}
