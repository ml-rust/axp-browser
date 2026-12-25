//! Site-isolated renderer process pool with `COOP`/`COEP` process-swap semantics.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use axp_browser_proto::EngineBackendKind;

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

/// Authoritative process-isolation key `(profile_id, site_origin, coop_coep, backend)`.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct SiteInstanceKey {
    /// Browser profile identifier isolating cookies, storage, and processes.
    pub profile_id: String,
    /// Authoritative serialized site origin (for example `https://example.test`).
    pub site_origin: String,
    /// `COOP`/`COEP` browsing-context isolation group.
    pub coop_coep: CoopCoepGroup,
    /// Engine backend hosting this site instance (`Core` by default).
    pub backend: EngineBackendKind,
}

/// Normalize a serialized site origin by trimming whitespace, ASCII-lowercasing,
/// and stripping default `:80` (for `http://`) or `:443` (for `https://`) ports.
pub(crate) fn normalize_site_origin(raw: &str) -> String {
    let lowered = raw.trim().to_ascii_lowercase();
    if let Some(rest) = lowered.strip_prefix("http://")
        && let Some(host) = rest.strip_suffix(":80")
        && !host.is_empty()
    {
        return format!("http://{host}");
    }
    if let Some(rest) = lowered.strip_prefix("https://")
        && let Some(host) = rest.strip_suffix(":443")
        && !host.is_empty()
    {
        return format!("https://{host}");
    }
    lowered
}

impl SiteInstanceKey {
    /// Construct a validated [`SiteInstanceKey`].
    ///
    /// Normalizes `site_origin` (ASCII lowercase + strips default `:80`/`:443`) and
    /// rejects empty or control-character-containing `profile_id` or `site_origin`.
    pub fn new(
        profile_id: impl Into<String>,
        site_origin: impl Into<String>,
        coop_coep: CoopCoepGroup,
    ) -> Result<Self, HostError> {
        let profile_id = profile_id.into().trim().to_owned();
        let raw_origin = site_origin.into();
        let trimmed_origin = raw_origin.trim();
        if profile_id.is_empty() || profile_id.bytes().any(|b| b.is_ascii_control()) {
            return Err(HostError::InvalidParams(
                "profile_id must be non-empty without control characters".to_owned(),
            ));
        }
        if trimmed_origin.is_empty() || trimmed_origin.bytes().any(|b| b.is_ascii_control()) {
            return Err(HostError::InvalidParams(
                "site_origin must be non-empty without control characters".to_owned(),
            ));
        }
        let site_origin = normalize_site_origin(trimmed_origin);
        Ok(Self {
            profile_id,
            site_origin,
            coop_coep,
            backend: EngineBackendKind::Core,
        })
    }

    /// Construct a validated [`SiteInstanceKey`] from a full URL using its
    /// schemeful site (`<scheme>://<eTLD+1>`).
    pub fn from_url(profile_id: impl Into<String>, url: &str) -> Result<Self, HostError> {
        let site = schemeful_site(url);
        Self::new(profile_id, site, CoopCoepGroup::Default)
    }

    /// Return a copy of this key bound to the specified [`EngineBackendKind`].
    #[must_use]
    pub const fn with_backend(mut self, backend: EngineBackendKind) -> Self {
        self.backend = backend;
        self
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

/// Process pool enforcing strict per-`(profile_id, site_origin, coop_coep, backend)`
/// isolation and `COOP`/`COEP` process-swap semantics.
#[derive(Debug)]
pub struct SiteProcessPool {
    max_slots: usize,
    next_slot_id: u64,
    key_to_slot: BTreeMap<SiteInstanceKey, ProcessSlotId>,
    slot_to_key: BTreeMap<ProcessSlotId, SiteInstanceKey>,
    slot_tabs: BTreeMap<ProcessSlotId, BTreeSet<u64>>,
    tab_slot: BTreeMap<u64, ProcessSlotId>,
    slot_oopif_frames: BTreeMap<ProcessSlotId, BTreeSet<u64>>,
    oopif_frame_slot: BTreeMap<u64, ProcessSlotId>,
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
            slot_oopif_frames: BTreeMap::new(),
            oopif_frame_slot: BTreeMap::new(),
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
    /// `(profile_id, site_origin, coop_coep, backend)` mismatch.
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
            !self.has_oopif_frames(prev)
                && self
                    .slot_tabs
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

    /// Attach an out-of-process iframe (`frame_id`) to an allocated `slot_id`.
    ///
    /// Keeps `slot_id` pinned against reclamation while at least one OOPIF frame references it.
    pub fn attach_oopif_frame(
        &mut self,
        frame_id: u64,
        slot_id: ProcessSlotId,
    ) -> Result<(), HostError> {
        if !self.slot_to_key.contains_key(&slot_id) {
            return Err(HostError::InvalidParams(format!(
                "cannot attach OOPIF frame {frame_id} to unknown process {slot_id}"
            )));
        }
        if let Some(prev_slot) = self.oopif_frame_slot.insert(frame_id, slot_id)
            && prev_slot != slot_id
        {
            if let Some(frames) = self.slot_oopif_frames.get_mut(&prev_slot) {
                frames.remove(&frame_id);
            }
            self.maybe_reclaim_slot(prev_slot);
        }
        self.slot_oopif_frames
            .entry(slot_id)
            .or_default()
            .insert(frame_id);
        Ok(())
    }

    /// Detach an out-of-process iframe (`frame_id`) and reclaim its slot if no tabs or OOPIFs remain.
    pub fn detach_oopif_frame(&mut self, frame_id: u64) -> Option<ProcessSlotId> {
        let slot_id = self.oopif_frame_slot.remove(&frame_id)?;
        if let Some(frames) = self.slot_oopif_frames.get_mut(&slot_id) {
            frames.remove(&frame_id);
        }
        self.maybe_reclaim_slot(slot_id);
        Some(slot_id)
    }

    /// Look up the [`ProcessSlotId`] currently hosting OOPIF `frame_id`.
    #[must_use]
    pub fn slot_for_oopif_frame(&self, frame_id: u64) -> Option<ProcessSlotId> {
        self.oopif_frame_slot.get(&frame_id).copied()
    }

    /// Return the number of OOPIF frames currently pinned to `slot_id`.
    #[must_use]
    pub fn oopif_frame_count(&self, slot_id: ProcessSlotId) -> usize {
        self.slot_oopif_frames
            .get(&slot_id)
            .map_or(0, BTreeSet::len)
    }

    /// Release `tab_id` from the pool, clearing its BFCache and reclaiming its slot if unused.
    pub fn release_tab(&mut self, tab_id: u64) -> Option<ProcessSlotId> {
        self.bfcache.remove(&tab_id);
        let prev = self.tab_slot.remove(&tab_id)?;
        self.detach_tab_from_slot(tab_id, prev);
        Some(prev)
    }

    /// Forcefully reclaim `slot_id`, clearing any remaining key, tab, and OOPIF mappings
    /// pointing to it. Returns the removed [`SiteInstanceKey`] if the slot existed.
    pub fn reclaim_slot(&mut self, slot_id: ProcessSlotId) -> Option<SiteInstanceKey> {
        if let Some(tabs) = self.slot_tabs.remove(&slot_id) {
            for tab_id in tabs {
                self.tab_slot.remove(&tab_id);
                self.bfcache.remove(&tab_id);
            }
        }
        self.tab_slot.retain(|_, &mut s| s != slot_id);
        if let Some(frames) = self.slot_oopif_frames.remove(&slot_id) {
            for frame_id in frames {
                self.oopif_frame_slot.remove(&frame_id);
            }
        }
        self.oopif_frame_slot.retain(|_, &mut s| s != slot_id);
        let key = self.slot_to_key.remove(&slot_id)?;
        self.key_to_slot.remove(&key);
        Some(key)
    }

    fn has_oopif_frames(&self, slot_id: ProcessSlotId) -> bool {
        self.slot_oopif_frames
            .get(&slot_id)
            .is_some_and(|frames| !frames.is_empty())
    }

    fn maybe_reclaim_slot(&mut self, slot_id: ProcessSlotId) {
        let no_tabs = self.slot_tabs.get(&slot_id).is_none_or(BTreeSet::is_empty);
        let no_oopifs = !self.has_oopif_frames(slot_id);
        if no_tabs && no_oopifs {
            self.slot_tabs.remove(&slot_id);
            self.slot_oopif_frames.remove(&slot_id);
            if let Some(key) = self.slot_to_key.remove(&slot_id) {
                self.key_to_slot.remove(&key);
            }
        }
    }

    fn detach_tab_from_slot(&mut self, tab_id: u64, slot_id: ProcessSlotId) {
        if let Some(tabs) = self.slot_tabs.get_mut(&slot_id) {
            tabs.remove(&tab_id);
        }
        self.maybe_reclaim_slot(slot_id);
    }
}

/// Derive the schemeful site (`<scheme>://<eTLD+1>`) used to partition
/// storage and site-isolated renderer processes.
pub(crate) fn schemeful_site(raw: &str) -> String {
    let Ok(parsed) = url::Url::parse(raw) else {
        return "null".to_owned();
    };
    let Some(host_str) = parsed.host_str() else {
        return "null".to_owned();
    };
    let scheme = parsed.scheme().to_ascii_lowercase();
    let host = host_str.trim_end_matches('.').to_ascii_lowercase();
    let is_ip = matches!(parsed.host(), Some(url::Host::Ipv4(_) | url::Host::Ipv6(_)));
    if is_ip || host == "localhost" || !host.contains('.') {
        return format!("{scheme}://{host}");
    }
    let labels: Vec<&str> = host.split('.').collect();
    if labels.len() <= 2 {
        return format!("{scheme}://{host}");
    }
    let mut suffix_start = labels.len() - 1;
    for idx in (1..labels.len()).rev() {
        let candidate = labels[idx..].join(".");
        if axp_browser_net::is_public_suffix(&candidate) {
            suffix_start = idx;
        } else {
            break;
        }
    }
    let start = suffix_start.saturating_sub(1);
    format!("{scheme}://{}", labels[start..].join("."))
}

/// Extract a canonical serialized origin (`scheme://host[:port]`) from `url`,
/// stripping userinfo, lowercasing scheme/host, normalizing IPv6, and dropping default ports.
pub(crate) fn origin_from_url(url: &str) -> String {
    let trimmed = url.trim();
    if let Some((scheme_raw, rest)) = trimmed.split_once("://") {
        let scheme = scheme_raw.to_ascii_lowercase();
        let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
        if !scheme.is_empty() && !authority.is_empty() {
            if let Some(normalized) = normalize_origin_authority(&scheme, authority) {
                return normalized;
            }
            return format!("{scheme}://{}", authority.to_ascii_lowercase());
        }
    }
    if trimmed.is_empty() {
        "about:blank".to_owned()
    } else {
        trimmed.to_owned()
    }
}

fn normalize_origin_authority(scheme: &str, authority: &str) -> Option<String> {
    let host_port = match authority.rsplit_once('@') {
        Some((_, rest)) => rest,
        None => authority,
    };
    if host_port.is_empty() {
        return None;
    }
    let default_port = match scheme {
        "http" => Some(80u16),
        "https" => Some(443u16),
        _ => None,
    };
    let (host_raw, port, is_ipv6) = if let Some(after_open) = host_port.strip_prefix('[') {
        let close = after_open.find(']')?;
        let host = &after_open[..close];
        let tail = &after_open[close + 1..];
        let port = if tail.is_empty() {
            None
        } else {
            Some(tail.strip_prefix(':')?.parse::<u16>().ok()?)
        };
        (host, port, true)
    } else if let Some((h, p)) = host_port.rsplit_once(':') {
        (h, Some(p.parse::<u16>().ok()?), false)
    } else {
        (host_port, None, false)
    };
    if host_raw.is_empty() {
        return None;
    }
    let host = host_raw.to_ascii_lowercase();
    let formatted_host = if is_ipv6 || host.contains(':') {
        format!("[{host}]")
    } else {
        host
    };
    match port {
        Some(p) if default_port != Some(p) => Some(format!("{scheme}://{formatted_host}:{p}")),
        _ => Some(format!("{scheme}://{formatted_host}")),
    }
}
