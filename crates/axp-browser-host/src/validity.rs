//! Compact host-side `NodeValidityTable` checking renderer projection patches.

use std::collections::{HashMap, HashSet};

use axp_browser_ipc::{MAX_NODES_PER_PATCH, MAX_TREE_DEPTH, WireNodeEntry, WireProjectionPatch};

use crate::error::HostError;

/// Maximum live semantic nodes permitted per frame in the host validity table.
pub const MAX_VALIDITY_NODES: usize = 65_536;

/// Maximum slot generation history entries retained per frame.
const MAX_HIGH_WATER_GENS: usize = MAX_VALIDITY_NODES * 2;

/// Sentinel `parent_slot` value denoting a root node with no parent.
pub use axp_browser_ipc::NO_PARENT_SLOT as NO_PARENT;

/// Compact 12-byte host validity entry containing zero strings or attributes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ValidityEntry {
    /// Dense slot index within the frame.
    pub slot_index: u32,
    /// Monotonic slot generation preventing stale reference reuse.
    pub slot_generation: u32,
    /// Parent slot index, or `NO_PARENT` (`u32::MAX`) for roots.
    pub parent_slot: u32,
}

#[derive(Debug, Default, Clone)]
struct FrameValidity {
    origin_id: u64,
    document_epoch: u64,
    last_cursor: u64,
    initialized: bool,
    entries: HashMap<u32, ValidityEntry>,
    high_water_gen: HashMap<u32, u32>,
}

/// Host-side table checking patch identity, monotonicity, generations, and tree invariants.
#[derive(Debug, Default, Clone)]
pub struct NodeValidityTable {
    frames: HashMap<u64, FrameValidity>,
}

impl NodeValidityTable {
    /// Create an empty validity table.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Return the number of live entries tracked for `frame_id`.
    #[must_use]
    pub fn frame_len(&self, frame_id: u64) -> usize {
        self.frames
            .get(&frame_id)
            .map_or(0, |frame| frame.entries.len())
    }

    /// Return the last committed patch cursor for `frame_id`, if initialized.
    #[must_use]
    pub fn frame_cursor(&self, frame_id: u64) -> Option<u64> {
        self.frames
            .get(&frame_id)
            .filter(|frame| frame.initialized)
            .map(|frame| frame.last_cursor)
    }

    /// Look up a compact `ValidityEntry` by `(frame_id, slot_index)`.
    #[must_use]
    pub fn get(&self, frame_id: u64, slot_index: u32) -> Option<ValidityEntry> {
        self.frames
            .get(&frame_id)
            .and_then(|frame| frame.entries.get(&slot_index).copied())
    }

    /// Remove all tracked validity state for `frame_id`.
    pub fn remove_frame(&mut self, frame_id: u64) -> bool {
        self.frames.remove(&frame_id).is_some()
    }

    /// Check `patch` against expected frame identity and commit atomically on success.
    pub fn apply_and_check_patch(
        &mut self,
        expected_frame_id: u64,
        expected_origin_id: u64,
        expected_document_epoch: u64,
        patch: &WireProjectionPatch,
    ) -> Result<(), HostError> {
        check_patch_identity(
            expected_frame_id,
            expected_origin_id,
            expected_document_epoch,
            patch,
        )?;
        if patch.nodes.len() > MAX_NODES_PER_PATCH {
            return Err(HostError::InvalidPatch(format!(
                "patch node count {} exceeds MAX_NODES_PER_PATCH {MAX_NODES_PER_PATCH}",
                patch.nodes.len()
            )));
        }

        let default_frame = FrameValidity::default();
        let current = self
            .frames
            .get(&expected_frame_id)
            .unwrap_or(&default_frame);
        check_cursor(current, patch, expected_origin_id, expected_document_epoch)?;

        let staged = build_staged_entries(current, patch)?;
        check_live_count(&staged.entries)?;
        check_parent_links_and_depth(&staged.entries, &patch.removed_slots)?;

        self.frames.insert(
            expected_frame_id,
            FrameValidity {
                origin_id: expected_origin_id,
                document_epoch: expected_document_epoch,
                last_cursor: patch.cursor,
                initialized: true,
                entries: staged.entries,
                high_water_gen: staged.high_water_gen,
            },
        );
        Ok(())
    }
}

fn check_patch_identity(
    expected_frame_id: u64,
    expected_origin_id: u64,
    expected_document_epoch: u64,
    patch: &WireProjectionPatch,
) -> Result<(), HostError> {
    if patch.frame_id != expected_frame_id {
        return Err(HostError::InvalidPatch(format!(
            "frame_id mismatch: expected {expected_frame_id}, got {}",
            patch.frame_id
        )));
    }
    if patch.origin_id != expected_origin_id {
        return Err(HostError::InvalidPatch(format!(
            "origin_id mismatch: expected {expected_origin_id}, got {}",
            patch.origin_id
        )));
    }
    if patch.document_epoch != expected_document_epoch {
        return Err(HostError::InvalidPatch(format!(
            "document_epoch mismatch: expected {expected_document_epoch}, got {}",
            patch.document_epoch
        )));
    }
    Ok(())
}

fn check_cursor(
    current: &FrameValidity,
    patch: &WireProjectionPatch,
    expected_origin_id: u64,
    expected_document_epoch: u64,
) -> Result<(), HostError> {
    let same_document = current.initialized
        && current.origin_id == expected_origin_id
        && current.document_epoch == expected_document_epoch;
    if same_document && !patch.is_snapshot && patch.cursor <= current.last_cursor {
        return Err(HostError::InvalidPatch(format!(
            "non-monotonic cursor: previous {}, got {}",
            current.last_cursor, patch.cursor
        )));
    }
    Ok(())
}

struct StagedValidity {
    entries: HashMap<u32, ValidityEntry>,
    high_water_gen: HashMap<u32, u32>,
}

fn build_staged_entries(
    current: &FrameValidity,
    patch: &WireProjectionPatch,
) -> Result<StagedValidity, HostError> {
    let epoch_changed = current.initialized
        && (current.document_epoch != patch.document_epoch || current.origin_id != patch.origin_id);
    let mut staged = if patch.is_snapshot || epoch_changed {
        HashMap::with_capacity(patch.nodes.len())
    } else {
        current.entries.clone()
    };
    let mut high_water = if epoch_changed {
        HashMap::with_capacity(patch.nodes.len())
    } else {
        current.high_water_gen.clone()
    };

    for &removed in &patch.removed_slots {
        staged.remove(&removed);
    }
    for node in &patch.nodes {
        apply_node_entry(node, &mut staged, &mut high_water)?;
    }
    Ok(StagedValidity {
        entries: staged,
        high_water_gen: high_water,
    })
}

fn apply_node_entry(
    node: &WireNodeEntry,
    staged: &mut HashMap<u32, ValidityEntry>,
    high_water: &mut HashMap<u32, u32>,
) -> Result<(), HostError> {
    if node.parent_slot == node.slot_index {
        return Err(HostError::InvalidPatch(format!(
            "self-parent cycle on slot {}",
            node.slot_index
        )));
    }
    if let Some(&prev_gen) = high_water.get(&node.slot_index)
        && node.slot_generation < prev_gen
    {
        return Err(HostError::InvalidPatch(format!(
            "slot {} generation regressed: previous {prev_gen}, got {}",
            node.slot_index, node.slot_generation
        )));
    }
    if !high_water.contains_key(&node.slot_index) && high_water.len() >= MAX_HIGH_WATER_GENS {
        return Err(HostError::InvalidPatch(
            "generation history cap exceeded".to_string(),
        ));
    }
    high_water.insert(node.slot_index, node.slot_generation);
    staged.insert(
        node.slot_index,
        ValidityEntry {
            slot_index: node.slot_index,
            slot_generation: node.slot_generation,
            parent_slot: node.parent_slot,
        },
    );
    Ok(())
}

fn check_live_count(staged: &HashMap<u32, ValidityEntry>) -> Result<(), HostError> {
    if staged.len() > MAX_VALIDITY_NODES {
        return Err(HostError::InvalidPatch(format!(
            "live node count {} exceeds MAX_VALIDITY_NODES {MAX_VALIDITY_NODES}",
            staged.len()
        )));
    }
    Ok(())
}

fn check_parent_links_and_depth(
    staged: &HashMap<u32, ValidityEntry>,
    removed_slots: &[u32],
) -> Result<(), HostError> {
    let removed_set: HashSet<u32> = removed_slots.iter().copied().collect();
    let mut depths: HashMap<u32, usize> = HashMap::with_capacity(staged.len());
    for (&slot, &entry) in staged {
        if entry.parent_slot != NO_PARENT {
            if removed_set.contains(&entry.parent_slot) && !staged.contains_key(&entry.parent_slot)
            {
                return Err(HostError::InvalidPatch(format!(
                    "dangling child slot {slot} references removed parent {}",
                    entry.parent_slot
                )));
            }
            if !staged.contains_key(&entry.parent_slot) {
                return Err(HostError::InvalidPatch(format!(
                    "slot {slot} references missing parent {}",
                    entry.parent_slot
                )));
            }
        }
        let depth = walk_depth(slot, staged, &mut depths)?;
        if depth > MAX_TREE_DEPTH {
            return Err(HostError::InvalidPatch(format!(
                "tree depth {depth} exceeds MAX_TREE_DEPTH {MAX_TREE_DEPTH}"
            )));
        }
    }
    Ok(())
}

fn walk_depth(
    start_slot: u32,
    staged: &HashMap<u32, ValidityEntry>,
    depths: &mut HashMap<u32, usize>,
) -> Result<usize, HostError> {
    if let Some(&cached) = depths.get(&start_slot) {
        return Ok(cached);
    }
    let mut chain: Vec<u32> = Vec::new();
    let mut seen: HashSet<u32> = HashSet::new();
    let mut current = start_slot;
    let mut base_depth: usize = 0;

    loop {
        if let Some(&cached) = depths.get(&current) {
            base_depth = cached;
            break;
        }
        let entry = staged
            .get(&current)
            .ok_or_else(|| HostError::InvalidPatch(format!("missing parent slot {current}")))?;
        if !seen.insert(current) {
            return Err(HostError::InvalidPatch(format!(
                "cyclic parent_slot chain involving slot {current}"
            )));
        }
        chain.push(current);
        if chain.len() > MAX_TREE_DEPTH {
            return Err(HostError::InvalidPatch(format!(
                "tree depth exceeds MAX_TREE_DEPTH {MAX_TREE_DEPTH}"
            )));
        }
        if entry.parent_slot == NO_PARENT {
            break;
        }
        current = entry.parent_slot;
    }

    let mut depth = base_depth;
    for slot in chain.into_iter().rev() {
        depth = depth.saturating_add(1);
        depths.insert(slot, depth);
    }
    Ok(depth)
}
