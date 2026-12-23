//! Per-URI monotonic state revision tracker isolating unrelated `state://` domains.

use std::collections::BTreeMap;
use std::sync::Mutex;

/// Tracks the highest monotonic revision recorded for each `state://` URI.
#[derive(Debug, Default)]
pub(crate) struct DomainRevTracker {
    revs: Mutex<BTreeMap<String, u64>>,
}

impl DomainRevTracker {
    /// Record `rev` for `uri`, retaining `max(existing, rev)` so revisions never regress.
    pub(crate) fn record(&self, uri: &str, rev: u64) {
        if let Ok(mut guard) = self.revs.lock() {
            let entry = guard.entry(uri.to_owned()).or_insert(0);
            if rev > *entry {
                *entry = rev;
            }
        }
    }

    /// Return the last recorded monotonic revision for `uri`, or `0` if never updated.
    #[must_use]
    pub(crate) fn get(&self, uri: &str) -> u64 {
        self.revs
            .lock()
            .ok()
            .and_then(|guard| guard.get(uri).copied())
            .unwrap_or(0)
    }
}
