//! Per-origin `localStorage` persistence helpers for [`SocketPairAdapter`].

use std::collections::{BTreeMap, HashSet};
use std::sync::atomic::Ordering;

use axp_browser_ipc::{
    MAX_IDB_OPS_PER_REPLY, MAX_IDB_SEED_DBS, MAX_LOCAL_STORAGE_WRITES, WireIdbDbSeed, WireIdbOp,
};
use axp_browser_net::{IndexedDbStore, PartitionedStorage};

use super::adapter::{LOCAL_STORAGE_KEY, SocketPairAdapter};
use super::net_bridge::{format_origin, parse_origin};
pub(super) use crate::process_pool::schemeful_site;

impl SocketPairAdapter {
    fn partition_key(&self, top_url: &str) -> String {
        format!("{}\0{}", self.profile_id, schemeful_site(top_url))
    }

    fn storage_target(&self, url: &str) -> Option<(&PartitionedStorage, String, String)> {
        let origin = format_origin(&parse_origin(url)?);
        let top_site = self.partition_key(url);
        Some((self.web_storage.as_deref()?, top_site, origin))
    }

    fn read_storage(
        &self,
        s: &PartitionedStorage,
        top_site: &str,
        origin: &str,
    ) -> Result<BTreeMap<String, String>, ()> {
        let bytes = match s.get(top_site, origin, LOCAL_STORAGE_KEY) {
            Ok(Some(bytes)) => bytes,
            Ok(None) => return Ok(BTreeMap::new()),
            Err(_) => {
                self.storage_errors.fetch_add(1, Ordering::Relaxed);
                return Err(());
            }
        };
        serde_json::from_slice(&bytes).map_err(|_| {
            self.storage_errors.fetch_add(1, Ordering::Relaxed);
        })
    }

    pub(super) fn cookie_snapshot_lines(&self, url: &str) -> Option<Vec<String>> {
        self.cookie_snapshot_lines_for_top(url, url)
    }

    pub(super) fn cookie_snapshot_lines_for_top(
        &self,
        top_url: &str,
        url: &str,
    ) -> Option<Vec<String>> {
        let jar = self.cookie_jar.as_ref()?;
        let top_origin = format_origin(&parse_origin(top_url)?);
        let origin = format_origin(&parse_origin(url)?);
        let guard = jar
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        Some(guard.document_cookie_snapshot(&self.profile_id, &top_origin, &origin))
    }

    pub(super) fn apply_script_cookie_writes(&self, writes: &[(String, String)]) {
        self.apply_script_cookie_writes_with_top(None, writes);
    }

    pub(super) fn apply_script_cookie_writes_for_top(
        &self,
        top_url: &str,
        writes: &[(String, String)],
    ) {
        self.apply_script_cookie_writes_with_top(Some(top_url), writes);
    }

    fn apply_script_cookie_writes_with_top(
        &self,
        top_url: Option<&str>,
        writes: &[(String, String)],
    ) {
        if writes.is_empty() {
            return;
        }
        let Some(jar) = self.cookie_jar.as_ref() else {
            return;
        };
        let top_override = top_url.and_then(|u| parse_origin(u).as_ref().map(format_origin));
        let mut guard = jar
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        for (doc_url, raw) in writes {
            let Some(origin) = parse_origin(doc_url).as_ref().map(format_origin) else {
                continue;
            };
            let top_origin = top_override.as_deref().unwrap_or(&origin);
            let default_path = url::Url::parse(doc_url)
                .ok()
                .map(|u| {
                    let p = u.path();
                    if !p.starts_with('/') {
                        "/".to_owned()
                    } else {
                        match p.rfind('/') {
                            Some(0) | None => "/".to_owned(),
                            Some(idx) => p[..idx].to_owned(),
                        }
                    }
                })
                .unwrap_or_else(|| "/".to_owned());
            if let Some(cookie) =
                axp_browser_net::Cookie::parse_set_cookie_with_default_path(raw, &default_path)
            {
                let _ = guard.set_cookie_from_script(&self.profile_id, top_origin, &origin, cookie);
            }
        }
    }

    pub(super) fn load_local_storage_seed(&self, url: &str) -> Vec<(String, String)> {
        let mut seed: Vec<(String, String)> = match self.storage_target(url) {
            Some((storage, top_site, origin)) => self
                .read_storage(storage, &top_site, &origin)
                .unwrap_or_default()
                .into_iter()
                .collect(),
            None => Vec::new(),
        };
        if let Some(lines) = self.cookie_snapshot_lines(url)
            && !lines.is_empty()
        {
            seed.push(("\0axp_cookie_sync".to_owned(), "1".to_owned()));
            for (idx, line) in lines.into_iter().enumerate() {
                seed.push((format!("\0axp_cookie_in:{idx}"), line));
            }
        }
        seed
    }

    pub(super) fn load_child_frame_seed(
        &self,
        top_url: &str,
        child_url: &str,
    ) -> Vec<(String, String)> {
        let mut seed = self.load_child_local_storage_seed(top_url, child_url);
        if let Some(lines) = self.cookie_snapshot_lines_for_top(top_url, child_url)
            && !lines.is_empty()
        {
            seed.push(("\0axp_cookie_sync".to_owned(), "1".to_owned()));
            for (idx, line) in lines.into_iter().enumerate() {
                seed.push((format!("\0axp_cookie_in:{idx}"), line));
            }
        }
        seed
    }

    pub(super) fn persist_child_frame_local_storage_writes(
        &self,
        top_url: &str,
        child_url: &str,
        writes: Vec<(String, Option<String>)>,
    ) {
        if writes.is_empty() {
            return;
        }
        let mut cookie_writes = Vec::new();
        let mut ls_writes = Vec::new();
        for (key, value) in writes {
            if key.starts_with("\0axp_cookie_w:") {
                if let Some(payload) = value
                    && let Some((doc_url, raw)) = payload.split_once('\t')
                {
                    cookie_writes.push((doc_url.to_owned(), raw.to_owned()));
                }
            } else {
                ls_writes.push((key, value));
            }
        }
        self.apply_script_cookie_writes_for_top(top_url, &cookie_writes);
        if ls_writes.is_empty() {
            return;
        }
        let Some(storage) = self.web_storage.as_deref() else {
            return;
        };
        let Some(origin) = parse_origin(child_url).as_ref().map(format_origin) else {
            return;
        };
        if origin == "null" {
            return;
        }
        let top_site = self.partition_key(top_url);
        let Ok(mut entries) = self.read_storage(storage, &top_site, &origin) else {
            return;
        };
        for (key, value) in ls_writes.into_iter().take(MAX_LOCAL_STORAGE_WRITES) {
            if let Some(val) = value {
                entries.insert(key, val);
            } else {
                entries.remove(&key);
            }
        }
        let ok = if entries.is_empty() {
            storage
                .remove(&top_site, &origin, LOCAL_STORAGE_KEY)
                .is_ok()
        } else {
            serde_json::to_vec(&entries).is_ok_and(|b| {
                storage
                    .set(&top_site, &origin, LOCAL_STORAGE_KEY, &b)
                    .is_ok()
            })
        };
        if !ok {
            self.storage_errors.fetch_add(1, Ordering::Relaxed);
        }
    }

    pub(super) fn load_child_local_storage_seed(
        &self,
        top_url: &str,
        child_url: &str,
    ) -> Vec<(String, String)> {
        let Some(storage) = self.web_storage.as_deref() else {
            return Vec::new();
        };
        let Some(child_origin) = parse_origin(child_url).as_ref().map(format_origin) else {
            return Vec::new();
        };
        if child_origin == "null" {
            return Vec::new();
        }
        let top_site = self.partition_key(top_url);
        self.read_storage(storage, &top_site, &child_origin)
            .unwrap_or_default()
            .into_iter()
            .collect()
    }

    pub(super) fn persist_child_local_storage_writes(
        &self,
        top_url: &str,
        committed_origins: &HashSet<String>,
        writes: Vec<(String, String, Option<String>)>,
    ) -> usize {
        if writes.is_empty() {
            return 0;
        }
        let Some(storage) = self.web_storage.as_deref() else {
            return 0;
        };
        let top_site = self.partition_key(top_url);
        let mut by_origin: BTreeMap<String, Vec<(String, Option<String>)>> = BTreeMap::new();
        let mut rejected = 0usize;
        for (origin, key, value) in writes.into_iter().take(MAX_LOCAL_STORAGE_WRITES) {
            if origin == "null" || !committed_origins.contains(&origin) {
                rejected = rejected.saturating_add(1);
                continue;
            }
            by_origin.entry(origin).or_default().push((key, value));
        }
        for (origin, ops) in by_origin {
            let Ok(mut entries) = self.read_storage(storage, &top_site, &origin) else {
                continue;
            };
            for (key, value) in ops {
                if let Some(val) = value {
                    entries.insert(key, val);
                } else {
                    entries.remove(&key);
                }
            }
            let ok = if entries.is_empty() {
                storage
                    .remove(&top_site, &origin, LOCAL_STORAGE_KEY)
                    .is_ok()
            } else {
                serde_json::to_vec(&entries).is_ok_and(|b| {
                    storage
                        .set(&top_site, &origin, LOCAL_STORAGE_KEY, &b)
                        .is_ok()
                })
            };
            if !ok {
                self.storage_errors.fetch_add(1, Ordering::Relaxed);
            }
        }
        rejected
    }

    pub(super) fn persist_local_storage_writes(
        &self,
        url: &str,
        writes: Vec<(String, Option<String>)>,
    ) {
        if writes.is_empty() {
            return;
        }
        let mut cookie_writes = Vec::new();
        let mut ls_writes = Vec::new();
        for (key, value) in writes {
            if key.starts_with("\0axp_cookie_w:") {
                if let Some(payload) = value
                    && let Some((doc_url, raw)) = payload.split_once('\t')
                {
                    cookie_writes.push((doc_url.to_owned(), raw.to_owned()));
                }
            } else {
                ls_writes.push((key, value));
            }
        }
        self.apply_script_cookie_writes(&cookie_writes);
        if ls_writes.is_empty() {
            return;
        }
        let Some((storage, top_site, origin)) = self.storage_target(url) else {
            return;
        };
        let Ok(mut entries) = self.read_storage(storage, &top_site, &origin) else {
            return;
        };
        for (key, value) in ls_writes.into_iter().take(MAX_LOCAL_STORAGE_WRITES) {
            if let Some(val) = value {
                entries.insert(key, val);
            } else {
                entries.remove(&key);
            }
        }
        let ok = if entries.is_empty() {
            storage
                .remove(&top_site, &origin, LOCAL_STORAGE_KEY)
                .is_ok()
        } else {
            serde_json::to_vec(&entries).is_ok_and(|b| {
                storage
                    .set(&top_site, &origin, LOCAL_STORAGE_KEY, &b)
                    .is_ok()
            })
        };
        if !ok {
            self.storage_errors.fetch_add(1, Ordering::Relaxed);
        }
    }

    /// Export persisted IndexedDB databases, stores, and records for `url`'s origin.
    pub(super) fn load_idb_seed(&self, url: &str) -> Vec<WireIdbDbSeed> {
        let Some((storage, top_site, origin)) = self.storage_target(url) else {
            return Vec::new();
        };
        self.export_idb_seed(storage, &top_site, &origin)
    }

    /// Export persisted IndexedDB databases for a child frame double-keyed by `top_url`.
    pub(super) fn load_child_idb_seed(&self, top_url: &str, child_url: &str) -> Vec<WireIdbDbSeed> {
        let Some(storage) = self.web_storage.as_deref() else {
            return Vec::new();
        };
        let Some(child_origin) = parse_origin(child_url).as_ref().map(format_origin) else {
            return Vec::new();
        };
        if child_origin == "null" {
            return Vec::new();
        }
        let top_site = self.partition_key(top_url);
        self.export_idb_seed(storage, &top_site, &child_origin)
    }

    fn export_idb_seed(
        &self,
        storage: &PartitionedStorage,
        top_site: &str,
        origin: &str,
    ) -> Vec<WireIdbDbSeed> {
        let Ok(store) = IndexedDbStore::open(storage) else {
            self.storage_errors.fetch_add(1, Ordering::Relaxed);
            return Vec::new();
        };
        match store.export_origin(&self.profile_id, top_site, origin) {
            Ok(dbs) => dbs
                .into_iter()
                .take(MAX_IDB_SEED_DBS)
                .map(|db| WireIdbDbSeed {
                    name: db.name,
                    version: db.version,
                    stores: db.stores,
                    records: db.records,
                })
                .collect(),
            Err(_) => {
                self.storage_errors.fetch_add(1, Ordering::Relaxed);
                Vec::new()
            }
        }
    }

    /// Persist renderer-emitted IndexedDB mutation operations for `url`'s origin.
    pub(super) fn persist_idb_ops(&self, url: &str, ops: &[WireIdbOp]) {
        if ops.is_empty() {
            return;
        }
        let Some((storage, top_site, origin)) = self.storage_target(url) else {
            return;
        };
        self.apply_idb_ops(storage, &top_site, &origin, ops);
    }

    /// Persist renderer-emitted IndexedDB mutation operations for a child frame.
    pub(super) fn persist_child_idb_ops(&self, top_url: &str, child_url: &str, ops: &[WireIdbOp]) {
        if ops.is_empty() {
            return;
        }
        let Some(storage) = self.web_storage.as_deref() else {
            return;
        };
        let Some(child_origin) = parse_origin(child_url).as_ref().map(format_origin) else {
            return;
        };
        if child_origin == "null" {
            return;
        }
        let top_site = self.partition_key(top_url);
        self.apply_idb_ops(storage, &top_site, &child_origin, ops);
    }

    fn apply_idb_ops(
        &self,
        storage: &PartitionedStorage,
        top_site: &str,
        origin: &str,
        ops: &[WireIdbOp],
    ) {
        let Ok(store) = IndexedDbStore::open(storage) else {
            self.storage_errors.fetch_add(1, Ordering::Relaxed);
            return;
        };
        for op in ops.iter().take(MAX_IDB_OPS_PER_REPLY) {
            let ok = match op {
                WireIdbOp::OpenDb { name, version } => store
                    .open_db(&self.profile_id, top_site, origin, name, *version)
                    .is_ok(),
                WireIdbOp::DeleteDb { name } => store
                    .delete_db(&self.profile_id, top_site, origin, name)
                    .is_ok(),
                WireIdbOp::CreateStore {
                    db,
                    store: store_name,
                    schema_json,
                } => store
                    .upsert_store_meta(
                        &self.profile_id,
                        top_site,
                        origin,
                        db,
                        store_name,
                        schema_json,
                    )
                    .is_ok(),
                WireIdbOp::Put {
                    db,
                    store: store_name,
                    key,
                    value,
                } => store
                    .put(
                        &self.profile_id,
                        top_site,
                        origin,
                        db,
                        store_name,
                        key,
                        value,
                    )
                    .is_ok(),
                WireIdbOp::Delete {
                    db,
                    store: store_name,
                    key,
                } => store
                    .delete(&self.profile_id, top_site, origin, db, store_name, key)
                    .is_ok(),
                WireIdbOp::ClearStore {
                    db,
                    store: store_name,
                } => store
                    .clear_store(&self.profile_id, top_site, origin, db, store_name)
                    .is_ok(),
            };
            if !ok {
                self.storage_errors.fetch_add(1, Ordering::Relaxed);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;
    use std::sync::Arc;

    use axp_browser_ipc::FramedTransport;
    use axp_browser_net::PartitionedStorage;

    use super::schemeful_site;
    use crate::socket_adapter::SocketPairAdapter;

    #[test]
    fn schemeful_site_groups_subdomains_and_respects_multi_label_suffixes() {
        assert_eq!(
            schemeful_site("https://sub.example.com/a"),
            "https://example.com"
        );
        assert_eq!(
            schemeful_site("https://www.example.co.uk:8443/b"),
            "https://example.co.uk"
        );
        assert_eq!(
            schemeful_site("http://127.0.0.1:8080/page"),
            "http://127.0.0.1"
        );
        assert_eq!(schemeful_site("data:text/html,hi"), "null");
    }

    #[tokio::test]
    async fn child_storage_is_double_keyed_persists_and_rejects_forged_origins() {
        let storage = Arc::new(PartitionedStorage::in_memory().expect("in-memory storage"));
        let (host_transport, _child_transport) = FramedTransport::pair().expect("transport pair");
        let adapter =
            SocketPairAdapter::for_loopback(host_transport).with_web_storage(Arc::clone(&storage));

        let committed_a = HashSet::from([
            "https://top-a.example".to_owned(),
            "https://child.example".to_owned(),
        ]);
        let rejected_a = adapter.persist_child_local_storage_writes(
            "https://sub.top-a.example/page",
            &committed_a,
            vec![
                (
                    "https://child.example".to_owned(),
                    "token".to_owned(),
                    Some("under-a".to_owned()),
                ),
                (
                    "https://evil.example".to_owned(),
                    "token".to_owned(),
                    Some("forged".to_owned()),
                ),
                (
                    "null".to_owned(),
                    "token".to_owned(),
                    Some("opaque".to_owned()),
                ),
            ],
        );
        assert_eq!(rejected_a, 2);

        let committed_b = HashSet::from([
            "https://top-b.example".to_owned(),
            "https://child.example".to_owned(),
        ]);
        let rejected_b = adapter.persist_child_local_storage_writes(
            "https://top-b.example/page",
            &committed_b,
            vec![(
                "https://child.example".to_owned(),
                "token".to_owned(),
                Some("under-b".to_owned()),
            )],
        );
        assert_eq!(rejected_b, 0);

        // Fresh adapter sharing the same backing store simulates reload / renderer restart.
        let (host_transport2, _child_transport2) = FramedTransport::pair().expect("transport pair");
        let reloaded = SocketPairAdapter::for_loopback(host_transport2).with_web_storage(storage);
        assert_eq!(
            reloaded.load_child_local_storage_seed(
                "https://top-a.example/other",
                "https://child.example/frame"
            ),
            vec![("token".to_owned(), "under-a".to_owned())]
        );
        assert_eq!(
            reloaded.load_child_local_storage_seed(
                "https://top-b.example/other",
                "https://child.example/frame"
            ),
            vec![("token".to_owned(), "under-b".to_owned())]
        );
        assert!(
            reloaded
                .load_child_local_storage_seed(
                    "https://top-a.example/other",
                    "https://evil.example/frame"
                )
                .is_empty()
        );
    }

    #[tokio::test]
    async fn persist_idb_ops_survives_reopen_with_origin_isolation() {
        use axp_browser_ipc::{WireIdbDbSeed, WireIdbOp};

        let path = std::env::temp_dir().join(format!(
            "axp-host-idb-persist-{}-{}.redb",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .expect("clock")
                .as_nanos()
        ));
        let storage = Arc::new(PartitionedStorage::open(&path).expect("open storage"));
        let (host_transport, _child_transport) = FramedTransport::pair().expect("transport pair");
        let adapter = SocketPairAdapter::for_loopback(host_transport).with_web_storage(storage);

        adapter.persist_idb_ops(
            "https://alpha.example/app",
            &[
                WireIdbOp::OpenDb {
                    name: "notes".to_owned(),
                    version: 2,
                },
                WireIdbOp::CreateStore {
                    db: "notes".to_owned(),
                    store: "items".to_owned(),
                    schema_json: br#"{"keyPath":"id"}"#.to_vec(),
                },
                WireIdbOp::Put {
                    db: "notes".to_owned(),
                    store: "items".to_owned(),
                    key: "k1".to_owned(),
                    value: br#"{"text":"hello"}"#.to_vec(),
                },
                WireIdbOp::Put {
                    db: "notes".to_owned(),
                    store: "items".to_owned(),
                    key: "k2".to_owned(),
                    value: br#"{"text":"temp"}"#.to_vec(),
                },
                WireIdbOp::Delete {
                    db: "notes".to_owned(),
                    store: "items".to_owned(),
                    key: "k2".to_owned(),
                },
            ],
        );
        adapter.persist_idb_ops(
            "https://beta.example/app",
            &[
                WireIdbOp::OpenDb {
                    name: "prefs".to_owned(),
                    version: 1,
                },
                WireIdbOp::CreateStore {
                    db: "prefs".to_owned(),
                    store: "kv".to_owned(),
                    schema_json: br#"{}"#.to_vec(),
                },
                WireIdbOp::Put {
                    db: "prefs".to_owned(),
                    store: "kv".to_owned(),
                    key: "theme".to_owned(),
                    value: b"dark".to_vec(),
                },
            ],
        );
        drop(adapter);

        let reopened_storage = Arc::new(PartitionedStorage::open(&path).expect("reopen storage"));
        let (host_transport2, _child_transport2) = FramedTransport::pair().expect("transport pair");
        let reloaded =
            SocketPairAdapter::for_loopback(host_transport2).with_web_storage(reopened_storage);

        assert_eq!(
            reloaded.load_idb_seed("https://alpha.example/other"),
            vec![WireIdbDbSeed {
                name: "notes".to_owned(),
                version: 2,
                stores: vec![("items".to_owned(), br#"{"keyPath":"id"}"#.to_vec())],
                records: vec![(
                    "items".to_owned(),
                    "k1".to_owned(),
                    br#"{"text":"hello"}"#.to_vec()
                )],
            }]
        );
        assert_eq!(
            reloaded.load_idb_seed("https://beta.example/other"),
            vec![WireIdbDbSeed {
                name: "prefs".to_owned(),
                version: 1,
                stores: vec![("kv".to_owned(), br#"{}"#.to_vec())],
                records: vec![("kv".to_owned(), "theme".to_owned(), b"dark".to_vec())],
            }]
        );
        assert!(
            reloaded
                .load_idb_seed("https://gamma.example/other")
                .is_empty()
        );

        let _ = std::fs::remove_file(&path);
    }
}
