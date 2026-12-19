//! Site-isolated renderer process pool with `COOP`/`COEP` process-swap semantics.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use crate::error::HostError;
use crate::frame_tree::FrameTree;
use crate::oopif::OpenerRegistry;

/// Default maximum number of concurrent renderer process slots tracked by [`SiteProcessPool`].
pub const MAX_PROCESS_SLOTS: usize = 256;

/// Opaque monotonic identifier for a site-isolated renderer process slot.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ProcessSlotId(pub u64);

impl ProcessSlotId {
    /// Return the raw numeric identifier of this process slot.
    #[must_use]
    pub const fn as_u64(self) -> u64 {
        self.0
    }
}

impl fmt::Display for ProcessSlotId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "slot-{}", self.0)
    }
}

/// Cross-Origin-Opener-Policy / Cross-Origin-Embedder-Policy isolation group.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub enum CoopCoepGroup {
    /// Standard browsing context group without cross-origin isolation.
    #[default]
    Default,
    /// Cross-origin isolated group (`COOP: same-origin` paired with `COEP: require-corp`
    /// or `COEP: credentialless`).
    CrossOriginIsolated,
}

impl CoopCoepGroup {
    /// Derive the isolation group from HTTP `Cross-Origin-Opener-Policy` and
    /// `Cross-Origin-Embedder-Policy` response header values.
    #[must_use]
    pub fn from_headers(coop: Option<&str>, coep: Option<&str>) -> Self {
        let coop_same_origin = coop
            .map(str::trim)
            .is_some_and(|v| v.eq_ignore_ascii_case("same-origin"));
        let coep_isolated = coep.map(str::trim).is_some_and(|v| {
            v.eq_ignore_ascii_case("require-corp") || v.eq_ignore_ascii_case("credentialless")
        });
        if coop_same_origin && coep_isolated {
            Self::CrossOriginIsolated
        } else {
            Self::Default
        }
    }
}

/// Authoritative process-isolation key `(profile_id, site_origin, coop_coep)`.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct SiteInstanceKey {
    /// Browser profile identifier isolating cookies, storage, and processes.
    pub profile_id: String,
    /// Authoritative serialized site origin (for example `https://example.test`).
    pub site_origin: String,
    /// `COOP`/`COEP` browsing-context isolation group.
    pub coop_coep: CoopCoepGroup,
}

impl SiteInstanceKey {
    /// Construct a validated [`SiteInstanceKey`].
    ///
    /// Rejects empty or control-character-containing `profile_id` or `site_origin`.
    pub fn new(
        profile_id: impl Into<String>,
        site_origin: impl Into<String>,
        coop_coep: CoopCoepGroup,
    ) -> Result<Self, HostError> {
        let profile_id = profile_id.into().trim().to_owned();
        let site_origin = site_origin.into().trim().to_owned();
        if profile_id.is_empty() || profile_id.bytes().any(|b| b.is_ascii_control()) {
            return Err(HostError::InvalidParams(
                "profile_id must be non-empty without control characters".to_owned(),
            ));
        }
        if site_origin.is_empty() || site_origin.bytes().any(|b| b.is_ascii_control()) {
            return Err(HostError::InvalidParams(
                "site_origin must be non-empty without control characters".to_owned(),
            ));
        }
        Ok(Self {
            profile_id,
            site_origin,
            coop_coep,
        })
    }
}

/// Host-tracked Back/Forward Cache entry bound to a tab and process slot.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BfCacheEntry {
    /// Tab identifier owning this cached navigation entry.
    pub tab_id: u64,
    /// Root frame identifier of the cached document.
    pub frame_id: u64,
    /// Document epoch captured when the entry entered BFCache.
    pub document_epoch: u64,
    /// Process slot that hosted the cached document.
    pub slot_id: ProcessSlotId,
}

/// Result of binding or navigating a tab inside [`SiteProcessPool`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProcessSwapOutcome {
    /// Previously bound process slot for the tab, if any.
    pub previous_slot: Option<ProcessSlotId>,
    /// Active process slot bound to the tab after navigation.
    pub active_slot: ProcessSlotId,
    /// `true` when navigation swapped to a distinct process slot.
    pub swapped: bool,
    /// `true` when an opener link for the tab was severed during the swap.
    pub opener_severed: bool,
    /// Number of BFCache entries cleared for the tab during the swap.
    pub cleared_bfcache_entries: usize,
    /// Authoritative `document_epoch` of the tab's root frame after navigation.
    pub document_epoch: u64,
}

/// Process pool enforcing strict per-`(profile_id, site_origin, coop_coep)` isolation
/// and `COOP`/`COEP` process-swap semantics.
#[derive(Debug)]
pub struct SiteProcessPool {
    max_slots: usize,
    next_slot_id: u64,
    key_to_slot: BTreeMap<SiteInstanceKey, ProcessSlotId>,
    slot_to_key: BTreeMap<ProcessSlotId, SiteInstanceKey>,
    slot_tabs: BTreeMap<ProcessSlotId, BTreeSet<u64>>,
    tab_slot: BTreeMap<u64, ProcessSlotId>,
    bfcache: BTreeMap<u64, Vec<BfCacheEntry>>,
}

impl Default for SiteProcessPool {
    fn default() -> Self {
        Self::new()
    }
}

impl SiteProcessPool {
    /// Create a process pool bounded by [`MAX_PROCESS_SLOTS`].
    #[must_use]
    pub fn new() -> Self {
        Self {
            max_slots: MAX_PROCESS_SLOTS,
            next_slot_id: 1,
            key_to_slot: BTreeMap::new(),
            slot_to_key: BTreeMap::new(),
            slot_tabs: BTreeMap::new(),
            tab_slot: BTreeMap::new(),
            bfcache: BTreeMap::new(),
        }
    }

    /// Create a process pool with a custom maximum slot capacity (`>= 1`).
    pub fn with_max_slots(max_slots: usize) -> Result<Self, HostError> {
        if max_slots == 0 {
            return Err(HostError::InvalidParams(
                "max_slots must be at least 1".to_owned(),
            ));
        }
        Ok(Self {
            max_slots,
            ..Self::new()
        })
    }

    /// Return the maximum number of concurrent process slots allowed by this pool.
    #[must_use]
    pub const fn max_slots(&self) -> usize {
        self.max_slots
    }

    /// Return the number of currently allocated process slots.
    #[must_use]
    pub fn slot_count(&self) -> usize {
        self.slot_to_key.len()
    }

    /// Look up the active [`ProcessSlotId`] bound to `tab_id`.
    #[must_use]
    pub fn slot_for_tab(&self, tab_id: u64) -> Option<ProcessSlotId> {
        self.tab_slot.get(&tab_id).copied()
    }

    /// Look up the authoritative [`SiteInstanceKey`] bound to `slot_id`.
    #[must_use]
    pub fn key_for_slot(&self, slot_id: ProcessSlotId) -> Option<&SiteInstanceKey> {
        self.slot_to_key.get(&slot_id)
    }

    /// Look up an existing [`ProcessSlotId`] for an exact [`SiteInstanceKey`].
    #[must_use]
    pub fn slot_for_key(&self, key: &SiteInstanceKey) -> Option<ProcessSlotId> {
        self.key_to_slot.get(key).copied()
    }

    /// Record a BFCache entry associated with `entry.tab_id`.
    pub fn push_bfcache_entry(&mut self, entry: BfCacheEntry) {
        self.bfcache.entry(entry.tab_id).or_default().push(entry);
    }

    /// Return all BFCache entries currently retained for `tab_id`.
    #[must_use]
    pub fn bfcache_entries(&self, tab_id: u64) -> &[BfCacheEntry] {
        self.bfcache.get(&tab_id).map_or(&[], Vec::as_slice)
    }

    /// Clear all BFCache entries for `tab_id` and return how many were removed.
    pub fn clear_bfcache(&mut self, tab_id: u64) -> usize {
        self.bfcache
            .remove(&tab_id)
            .map_or(0, |entries| entries.len())
    }

    /// Allocate a new [`ProcessSlotId`] or reuse the existing slot matching `key`.
    ///
    /// Fails when `key` requires a new slot and `slot_count() >= max_slots()`.
    pub fn allocate_or_reuse(&mut self, key: SiteInstanceKey) -> Result<ProcessSlotId, HostError> {
        if let Some(&existing) = self.key_to_slot.get(&key) {
            return Ok(existing);
        }
        if self.slot_to_key.len() >= self.max_slots {
            return Err(HostError::Server(format!(
                "process pool capacity exceeded (max_slots={})",
                self.max_slots
            )));
        }
        let slot_id = ProcessSlotId(self.next_slot_id);
        self.next_slot_id = self.next_slot_id.saturating_add(1);
        self.key_to_slot.insert(key.clone(), slot_id);
        self.slot_to_key.insert(slot_id, key);
        self.slot_tabs.entry(slot_id).or_default();
        Ok(slot_id)
    }

    /// Bind or navigate `tab_id` to `target_key`, enforcing process-swap semantics on any
    /// `(profile_id, site_origin, coop_coep)` mismatch.
    ///
    /// When a swap occurs from an existing slot:
    /// - Allocates or reuses a strictly distinct [`ProcessSlotId`] for `target_key`.
    /// - Severs any opener link for `tab_id` in `openers`.
    /// - Clears all BFCache entries for `tab_id`.
    /// - Bumps `document_epoch` on `root_frame_id` in `frame_tree`.
    pub fn navigate_tab(
        &mut self,
        tab_id: u64,
        root_frame_id: u64,
        target_key: SiteInstanceKey,
        frame_tree: &mut FrameTree,
        openers: &mut OpenerRegistry,
    ) -> Result<ProcessSwapOutcome, HostError> {
        let current_epoch = frame_tree
            .get(root_frame_id)
            .ok_or(HostError::UnknownFrame(root_frame_id))?
            .document_epoch;

        let previous_slot = self.tab_slot.get(&tab_id).copied();
        let previous_key = previous_slot.and_then(|id| self.slot_to_key.get(&id));

        if let (Some(slot), Some(prev)) = (previous_slot, previous_key)
            && *prev == target_key
        {
            return Ok(ProcessSwapOutcome {
                previous_slot: Some(slot),
                active_slot: slot,
                swapped: false,
                opener_severed: false,
                cleared_bfcache_entries: 0,
                document_epoch: current_epoch,
            });
        }

        // Pre-check capacity before mutating any state so errors stay atomic.
        let needs_new_slot = !self.key_to_slot.contains_key(&target_key);
        let will_reclaim_previous = previous_slot.is_some_and(|prev| {
            self.slot_tabs
                .get(&prev)
                .is_some_and(|tabs| tabs.len() == 1 && tabs.contains(&tab_id))
        });
        if needs_new_slot && !will_reclaim_previous && self.slot_to_key.len() >= self.max_slots {
            return Err(HostError::Server(format!(
                "process pool capacity exceeded (max_slots={})",
                self.max_slots
            )));
        }

        if let Some(prev) = previous_slot {
            self.detach_tab_from_slot(tab_id, prev);
        }

        let active_slot = self.allocate_or_reuse(target_key)?;
        self.tab_slot.insert(tab_id, active_slot);
        self.slot_tabs
            .entry(active_slot)
            .or_default()
            .insert(tab_id);

        if previous_slot.is_some() {
            let opener_severed = openers.remove(tab_id).is_some();
            let cleared_bfcache_entries = self.clear_bfcache(tab_id);
            let document_epoch = frame_tree.bump_document_epoch(root_frame_id)?;
            Ok(ProcessSwapOutcome {
                previous_slot,
                active_slot,
                swapped: true,
                opener_severed,
                cleared_bfcache_entries,
                document_epoch,
            })
        } else {
            Ok(ProcessSwapOutcome {
                previous_slot: None,
                active_slot,
                swapped: false,
                opener_severed: false,
                cleared_bfcache_entries: 0,
                document_epoch: current_epoch,
            })
        }
    }

    /// Release `tab_id` from the pool, clearing its BFCache and reclaiming its slot if unused.
    pub fn release_tab(&mut self, tab_id: u64) -> Option<ProcessSlotId> {
        self.bfcache.remove(&tab_id);
        let prev = self.tab_slot.remove(&tab_id)?;
        self.detach_tab_from_slot(tab_id, prev);
        Some(prev)
    }

    fn detach_tab_from_slot(&mut self, tab_id: u64, slot_id: ProcessSlotId) {
        let should_reclaim = if let Some(tabs) = self.slot_tabs.get_mut(&slot_id) {
            tabs.remove(&tab_id);
            tabs.is_empty()
        } else {
            false
        };
        if should_reclaim {
            self.slot_tabs.remove(&slot_id);
            if let Some(key) = self.slot_to_key.remove(&slot_id) {
                self.key_to_slot.remove(&key);
            }
        }
    }
}
