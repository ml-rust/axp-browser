//! Per-origin `localStorage` persistence helpers for [`SocketPairAdapter`].

use std::collections::BTreeMap;
use std::sync::atomic::Ordering;

use axp_browser_ipc::MAX_LOCAL_STORAGE_WRITES;
use axp_browser_net::PartitionedStorage;

use super::adapter::{LOCAL_STORAGE_KEY, SocketPairAdapter};
use super::net_bridge::{format_origin, parse_origin};

impl SocketPairAdapter {
    fn storage_target(&self, url: &str) -> Option<(&PartitionedStorage, String)> {
        Some((
            self.web_storage.as_deref()?,
            format_origin(&parse_origin(url)?),
        ))
    }

    fn read_storage(
        &self,
        s: &PartitionedStorage,
        origin: &str,
    ) -> Result<BTreeMap<String, String>, ()> {
        let bytes = match s.get(&self.profile_id, origin, LOCAL_STORAGE_KEY) {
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

    pub(super) fn load_local_storage_seed(&self, url: &str) -> Vec<(String, String)> {
        let Some((storage, origin)) = self.storage_target(url) else {
            return Vec::new();
        };
        self.read_storage(storage, &origin)
            .unwrap_or_default()
            .into_iter()
            .collect()
    }

    pub(super) fn persist_local_storage_writes(
        &self,
        url: &str,
        writes: Vec<(String, Option<String>)>,
    ) {
        if writes.is_empty() {
            return;
        }
        let Some((storage, origin)) = self.storage_target(url) else {
            return;
        };
        let Ok(mut entries) = self.read_storage(storage, &origin) else {
            return;
        };
        for (key, value) in writes.into_iter().take(MAX_LOCAL_STORAGE_WRITES) {
            if let Some(val) = value {
                entries.insert(key, val);
            } else {
                entries.remove(&key);
            }
        }
        let profile = &self.profile_id;
        let ok = if entries.is_empty() {
            storage.remove(profile, &origin, LOCAL_STORAGE_KEY).is_ok()
        } else {
            serde_json::to_vec(&entries)
                .is_ok_and(|b| storage.set(profile, &origin, LOCAL_STORAGE_KEY, &b).is_ok())
        };
        if !ok {
            self.storage_errors.fetch_add(1, Ordering::Relaxed);
        }
    }
}
