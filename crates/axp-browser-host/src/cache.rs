//! Revision-gated observation read cache keyed by `frame_id`.

use std::collections::HashMap;

use axp_browser_ipc::WireProjectionPatch;

/// Read consistency mode controlling whether `observe` trusts the local cache.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ObserveConsistency {
    /// Return the cached projection patch without querying the renderer watermark.
    Cached,
    /// Query the renderer watermark and fetch fresh state on epoch or mutation drift.
    Consistent,
    /// Query the renderer watermark and require a fresh snapshot on any drift.
    Settled,
}

/// Cached projection patch gated by `(document_epoch, mutation_seq, cursor)`.
#[derive(Debug, Clone, PartialEq)]
pub struct CachedObservation {
    /// Document epoch associated with this cached patch.
    pub document_epoch: u64,
    /// Renderer mutation sequence reflected by this cached patch.
    pub mutation_seq: u64,
    /// Projection patch cursor reflected by this cached patch.
    pub cursor: u64,
    /// Validated projection patch payload.
    pub patch: WireProjectionPatch,
}

/// Host-side cache mapping `frame_id` to its latest validated `CachedObservation`.
#[derive(Debug, Default)]
pub struct ObservationCache {
    entries: HashMap<u64, CachedObservation>,
    frame_tabs: HashMap<u64, u64>,
}

impl ObservationCache {
    /// Create an empty observation cache.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Store or replace the cached observation for `patch.frame_id`.
    pub fn insert(&mut self, tab_id: u64, patch: WireProjectionPatch) {
        let frame_id = patch.frame_id;
        let entry = CachedObservation {
            document_epoch: patch.document_epoch,
            mutation_seq: patch.mutation_seq,
            cursor: patch.cursor,
            patch,
        };
        self.frame_tabs.insert(frame_id, tab_id);
        self.entries.insert(frame_id, entry);
    }

    /// Return the cached observation for `frame_id`, regardless of renderer watermark.
    #[must_use]
    pub fn get(&self, frame_id: u64) -> Option<&CachedObservation> {
        self.entries.get(&frame_id)
    }

    /// Return the cached observation only when `(document_epoch, mutation_seq)` match.
    #[must_use]
    pub fn get_if_fresh(
        &self,
        frame_id: u64,
        document_epoch: u64,
        mutation_seq: u64,
    ) -> Option<&CachedObservation> {
        self.entries.get(&frame_id).filter(|entry| {
            entry.document_epoch == document_epoch && entry.mutation_seq == mutation_seq
        })
    }

    /// Invalidate the cached observation for a single frame.
    pub fn invalidate_frame(&mut self, frame_id: u64) -> bool {
        self.frame_tabs.remove(&frame_id);
        self.entries.remove(&frame_id).is_some()
    }

    /// Invalidate all cached observations belonging to `tab_id`.
    pub fn invalidate_tab(&mut self, tab_id: u64) -> usize {
        let frame_ids: Vec<u64> = self
            .frame_tabs
            .iter()
            .filter_map(|(&frame_id, &owner_tab)| (owner_tab == tab_id).then_some(frame_id))
            .collect();
        let mut removed = 0usize;
        for frame_id in frame_ids {
            self.frame_tabs.remove(&frame_id);
            if self.entries.remove(&frame_id).is_some() {
                removed += 1;
            }
        }
        removed
    }

    /// Return the number of cached frames.
    #[must_use]
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Return `true` when no observations are cached.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}
