//! Cached per-tab [`DevToolsSnapshot`] telemetry served by `state://` URIs.

use std::collections::BTreeMap;
use std::sync::RwLock;

use axp_browser_proto::DevToolsSnapshot;

/// Cached DevTools telemetry paired with the host revision at capture time.
#[derive(Debug, Clone)]
pub(crate) struct CachedDevToolsSnapshot {
    pub(crate) snapshot: DevToolsSnapshot,
    pub(crate) updated_at_revision: u64,
}

/// Thread-safe per-tab cache of the latest [`DevToolsSnapshot`].
#[derive(Debug, Default)]
pub(crate) struct DevToolsSnapshotCache {
    entries: RwLock<BTreeMap<u64, CachedDevToolsSnapshot>>,
}

impl DevToolsSnapshotCache {
    pub(crate) fn record(&self, tab_id: u64, snapshot: DevToolsSnapshot, revision: u64) {
        if let Ok(mut guard) = self.entries.write() {
            guard.insert(
                tab_id,
                CachedDevToolsSnapshot {
                    snapshot: snapshot.capped(),
                    updated_at_revision: revision,
                },
            );
        }
    }

    pub(crate) fn get(&self, tab_id: u64) -> Option<CachedDevToolsSnapshot> {
        self.entries.read().ok()?.get(&tab_id).cloned()
    }

    pub(crate) fn remove(&self, tab_id: u64) {
        if let Ok(mut guard) = self.entries.write() {
            guard.remove(&tab_id);
        }
    }
}
