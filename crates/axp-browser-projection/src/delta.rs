//! Projected semantic tree, LCA reparenting, bounded journal, and delta application.

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};

use crate::error::ProjectionError;

/// Sentinel parent slot representing a root node in a [`ProjectedTree`].
pub const NO_PARENT_SLOT: u32 = u32::MAX;

/// Default bounded capacity for the structural journal ring.
pub const STRUCTURAL_RING_CAPACITY: usize = 65_536;

/// Canonical semantic node snapshot stored in a [`ProjectedTree`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectedNode {
    /// Flat slab slot index inside the renderer document.
    pub slot: u32,
    /// Monotonic generation counter for slot-reuse detection.
    pub generation: u32,
    /// Parent slot index, or [`NO_PARENT_SLOT`] (`u32::MAX`) for roots.
    pub parent: u32,
    /// Semantic ARIA or HTML role name.
    pub role: String,
    /// Accessible name or label string.
    pub name: String,
    /// Optional control value or live-region text.
    pub value: Option<String>,
    /// True when the node represents an `aria-live` region.
    pub live_region: bool,
}

/// Ordered map of live [`ProjectedNode`] entries keyed by slot index.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ProjectedTree {
    nodes: BTreeMap<u32, ProjectedNode>,
}

impl ProjectedTree {
    /// Create an empty projected tree.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Number of live nodes currently stored.
    #[must_use]
    pub fn len(&self) -> usize {
        self.nodes.len()
    }

    /// Return true when the tree holds no nodes.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.nodes.is_empty()
    }

    /// Look up a node by slot index.
    #[must_use]
    pub fn get(&self, slot: u32) -> Option<&ProjectedNode> {
        self.nodes.get(&slot)
    }

    /// Look up a mutable node by slot index.
    #[must_use]
    pub fn get_mut(&mut self, slot: u32) -> Option<&mut ProjectedNode> {
        self.nodes.get_mut(&slot)
    }

    /// Insert or replace a node snapshot, returning the previous entry if present.
    pub fn insert(&mut self, node: ProjectedNode) -> Option<ProjectedNode> {
        self.nodes.insert(node.slot, node)
    }

    /// Remove a node by slot index, returning it if present.
    pub fn remove(&mut self, slot: u32) -> Option<ProjectedNode> {
        self.nodes.remove(&slot)
    }

    /// Return the parent slot of `slot`, or `None` for missing or root nodes.
    #[must_use]
    pub fn parent_of(&self, slot: u32) -> Option<u32> {
        let parent = self.nodes.get(&slot)?.parent;
        (parent != NO_PARENT_SLOT).then_some(parent)
    }

    /// Iterate over all live nodes in ascending slot order.
    pub fn iter(&self) -> impl Iterator<Item = (&u32, &ProjectedNode)> {
        self.nodes.iter()
    }
}

/// Atomic operation emitted inside a [`ProjectionDelta`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DeltaOp {
    /// Insert a new node or overwrite an existing node snapshot.
    Upsert(ProjectedNode),
    /// Remove the node at `slot`.
    Remove {
        /// Slot index to remove.
        slot: u32,
    },
    /// Reparent an existing node under `new_parent` with precomputed LCA.
    Reparent {
        /// Node slot index being moved.
        slot: u32,
        /// Target parent slot index, or [`NO_PARENT_SLOT`].
        new_parent: u32,
        /// Lowest common ancestor of old and new parent, or [`NO_PARENT_SLOT`].
        lca_slot: u32,
    },
    /// Coalesced text update for an `aria-live` region.
    LiveText {
        /// Live-region slot index.
        slot: u32,
        /// Latest coalesced text value.
        text: String,
    },
}

/// Incremental delta advancing a [`ProjectedTree`] between two cursors.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectionDelta {
    /// Cursor position before applying `ops`.
    pub from_cursor: u64,
    /// Cursor position after applying `ops`.
    pub to_cursor: u64,
    /// Ordered sequence of delta operations.
    pub ops: Vec<DeltaOp>,
}

/// Compute the lowest common ancestor slot of `old_parent` and `new_parent`.
///
/// Returns [`NO_PARENT_SLOT`] (`u32::MAX`) when either slot is root or they
/// share no common ancestor in `tree`.
#[must_use]
pub fn compute_reparenting_lca(tree: &ProjectedTree, old_parent: u32, new_parent: u32) -> u32 {
    if old_parent == NO_PARENT_SLOT || new_parent == NO_PARENT_SLOT {
        return NO_PARENT_SLOT;
    }

    let mut ancestors: HashSet<u32> = HashSet::new();
    let mut current = Some(old_parent);
    while let Some(slot) = current {
        if !ancestors.insert(slot) {
            break;
        }
        current = tree.parent_of(slot);
    }

    let mut visited: HashSet<u32> = HashSet::new();
    let mut candidate = Some(new_parent);
    while let Some(slot) = candidate {
        if ancestors.contains(&slot) {
            return slot;
        }
        if !visited.insert(slot) {
            break;
        }
        candidate = tree.parent_of(slot);
    }

    NO_PARENT_SLOT
}

/// Bounded structural mutation journal with pre-emit compaction and live-region coalescing.
///
/// Structural operations share a ring capped at [`Self::CAPACITY`] entries.
/// `aria-live` updates bypass the ring and coalesce into a latest-value map
/// keyed by slot so alternating high-frequency storms cannot trigger overflow.
#[derive(Debug)]
pub struct StructuralJournal {
    ring: VecDeque<DeltaOp>,
    live_regions: HashMap<u32, String>,
    inserted_slots: HashSet<u32>,
    cursor: u64,
    emitted_cursor: u64,
    reset_required: bool,
}

impl Default for StructuralJournal {
    fn default() -> Self {
        Self::new()
    }
}

impl StructuralJournal {
    /// Maximum number of structural operations held before compaction or reset.
    pub const CAPACITY: usize = STRUCTURAL_RING_CAPACITY;

    /// Create an empty journal starting at cursor `0`.
    #[must_use]
    pub fn new() -> Self {
        Self {
            ring: VecDeque::new(),
            live_regions: HashMap::new(),
            inserted_slots: HashSet::new(),
            cursor: 0,
            emitted_cursor: 0,
            reset_required: false,
        }
    }

    /// Current monotonic journal cursor.
    #[must_use]
    pub const fn cursor(&self) -> u64 {
        self.cursor
    }

    /// Cursor last emitted by [`Self::drain_delta`].
    #[must_use]
    pub const fn emitted_cursor(&self) -> u64 {
        self.emitted_cursor
    }

    /// Number of queued structural operations.
    #[must_use]
    pub fn structural_len(&self) -> usize {
        self.ring.len()
    }

    /// Number of distinct live-region slots currently coalesced.
    #[must_use]
    pub fn live_region_len(&self) -> usize {
        self.live_regions.len()
    }

    /// True when the bounded structural ring overflowed and requires a full snapshot reset.
    #[must_use]
    pub const fn reset_required(&self) -> bool {
        self.reset_required
    }

    /// Record a freshly inserted node so a paired remove cancels before emit.
    pub fn record_insert(&mut self, node: ProjectedNode) -> Result<(), ProjectionError> {
        let slot = node.slot;
        let had_remove = self
            .ring
            .iter()
            .any(|op| matches!(op, DeltaOp::Remove { slot: s } if *s == slot));
        self.push_structural(DeltaOp::Upsert(node))?;
        if !had_remove {
            self.inserted_slots.insert(slot);
        }
        Ok(())
    }

    /// Record a node removal, cancelling a paired un-emitted insert when possible.
    pub fn record_remove(&mut self, slot: u32) -> Result<(), ProjectionError> {
        self.live_regions.remove(&slot);
        let had_remove = self
            .ring
            .iter()
            .any(|op| matches!(op, DeltaOp::Remove { slot: s } if *s == slot));
        if self.inserted_slots.remove(&slot) && !had_remove {
            self.ring.retain(|op| op_slot(op) != slot);
            self.cursor = self.cursor.saturating_add(1);
            return Ok(());
        }
        self.ring.retain(|op| op_slot(op) != slot);
        if self.ring.len() >= Self::CAPACITY {
            self.compact();
        }
        if self.ring.len() >= Self::CAPACITY {
            self.reset_required = true;
            return Err(ProjectionError::JournalOverflow {
                capacity: Self::CAPACITY,
            });
        }
        self.cursor = self.cursor.saturating_add(1);
        self.ring.push_back(DeltaOp::Remove { slot });
        Ok(())
    }

    /// Record a coalesced `aria-live` text update without consuming ring capacity.
    pub fn record_live_text(&mut self, slot: u32, text: String) {
        self.cursor = self.cursor.saturating_add(1);
        self.live_regions.insert(slot, text);
    }

    /// Push a [`DeltaOp`], routing live-region updates into the coalesced map.
    pub fn push(&mut self, op: DeltaOp) -> Result<(), ProjectionError> {
        match op {
            DeltaOp::LiveText { slot, text } => {
                self.record_live_text(slot, text);
                Ok(())
            }
            DeltaOp::Remove { slot } => self.record_remove(slot),
            other => self.push_structural(other),
        }
    }

    /// Drain all pending compacted structural and live-region operations as a delta.
    pub fn drain_delta(&mut self) -> ProjectionDelta {
        self.compact();
        let mut ops: Vec<DeltaOp> = self.ring.drain(..).collect();

        let mut live_entries: Vec<(u32, String)> = self.live_regions.drain().collect();
        live_entries.sort_by_key(|(slot, _)| *slot);
        for (slot, text) in live_entries {
            ops.push(DeltaOp::LiveText { slot, text });
        }

        self.inserted_slots.clear();
        let from_cursor = self.emitted_cursor;
        self.emitted_cursor = self.cursor;
        ProjectionDelta {
            from_cursor,
            to_cursor: self.cursor,
            ops,
        }
    }

    /// Compact redundant operations in place before emit or overflow handling.
    pub fn compact(&mut self) {
        let mut prior_ops: HashMap<u32, Vec<usize>> = HashMap::new();
        let mut removed_slots: HashSet<u32> = HashSet::new();
        let mut kept: Vec<DeltaOp> = Vec::with_capacity(self.ring.len());
        let mut dead: Vec<bool> = Vec::with_capacity(self.ring.len());

        for op in self.ring.drain(..) {
            match op {
                DeltaOp::Upsert(node) => {
                    let slot = node.slot;
                    if let Some(indices) = prior_ops.get_mut(&slot) {
                        indices.retain(|&prev_idx| {
                            if !matches!(kept[prev_idx], DeltaOp::Remove { .. }) {
                                dead[prev_idx] = true;
                                false
                            } else {
                                true
                            }
                        });
                    }
                    prior_ops.entry(slot).or_default().push(kept.len());
                    kept.push(DeltaOp::Upsert(node));
                    dead.push(false);
                }
                DeltaOp::Remove { slot } => {
                    if let Some(indices) = prior_ops.remove(&slot) {
                        for prev_idx in indices {
                            dead[prev_idx] = true;
                        }
                    }
                    let was_ephemeral =
                        self.inserted_slots.remove(&slot) && !removed_slots.contains(&slot);
                    if !was_ephemeral {
                        removed_slots.insert(slot);
                        prior_ops.entry(slot).or_default().push(kept.len());
                        kept.push(DeltaOp::Remove { slot });
                        dead.push(false);
                    }
                }
                other => {
                    let slot = op_slot(&other);
                    prior_ops.entry(slot).or_default().push(kept.len());
                    kept.push(other);
                    dead.push(false);
                }
            }
        }

        for (op, is_dead) in kept.into_iter().zip(dead) {
            if !is_dead {
                self.ring.push_back(op);
            }
        }
    }

    fn push_structural(&mut self, op: DeltaOp) -> Result<(), ProjectionError> {
        if self.ring.len() >= Self::CAPACITY {
            self.compact();
        }
        if self.ring.len() >= Self::CAPACITY {
            self.reset_required = true;
            return Err(ProjectionError::JournalOverflow {
                capacity: Self::CAPACITY,
            });
        }
        self.cursor = self.cursor.saturating_add(1);
        self.ring.push_back(op);
        Ok(())
    }
}

/// Apply every operation in `delta` to `tree` in order.
pub fn apply_delta(
    tree: &mut ProjectedTree,
    delta: &ProjectionDelta,
) -> Result<(), ProjectionError> {
    for op in &delta.ops {
        match op {
            DeltaOp::Upsert(node) => {
                tree.insert(node.clone());
            }
            DeltaOp::Remove { slot } => {
                tree.remove(*slot);
            }
            DeltaOp::Reparent {
                slot,
                new_parent,
                lca_slot: _,
            } => apply_reparent(tree, *slot, *new_parent)?,
            DeltaOp::LiveText { slot, text } => {
                let node = tree
                    .get_mut(*slot)
                    .ok_or(ProjectionError::UnknownNode { slot: *slot })?;
                node.value = Some(text.clone());
            }
        }
    }
    Ok(())
}

fn apply_reparent(
    tree: &mut ProjectedTree,
    slot: u32,
    new_parent: u32,
) -> Result<(), ProjectionError> {
    if tree.get(slot).is_none() {
        return Err(ProjectionError::UnknownNode { slot });
    }
    if new_parent != NO_PARENT_SLOT {
        if tree.get(new_parent).is_none() {
            return Err(ProjectionError::MissingParent {
                slot,
                parent: new_parent,
            });
        }
        let mut cursor = Some(new_parent);
        let mut visited: HashSet<u32> = HashSet::new();
        while let Some(ancestor) = cursor {
            if ancestor == slot {
                return Err(ProjectionError::InvalidReparent { slot, new_parent });
            }
            if !visited.insert(ancestor) {
                break;
            }
            cursor = tree.parent_of(ancestor);
        }
    }
    if let Some(node) = tree.get_mut(slot) {
        node.parent = new_parent;
    }
    Ok(())
}

const fn op_slot(op: &DeltaOp) -> u32 {
    match op {
        DeltaOp::Upsert(node) => node.slot,
        DeltaOp::Remove { slot }
        | DeltaOp::Reparent { slot, .. }
        | DeltaOp::LiveText { slot, .. } => *slot,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn node(slot: u32, parent: u32, name: &str) -> ProjectedNode {
        ProjectedNode {
            slot,
            generation: 1,
            parent,
            role: "group".to_owned(),
            name: name.to_owned(),
            value: None,
            live_region: false,
        }
    }

    #[test]
    fn computes_reparenting_lca_for_nested_and_root_paths() {
        let mut tree = ProjectedTree::new();
        tree.insert(node(0, NO_PARENT_SLOT, "root"));
        tree.insert(node(1, 0, "left"));
        tree.insert(node(2, 0, "right"));
        tree.insert(node(3, 1, "left-child"));
        tree.insert(node(4, 2, "right-child"));

        assert_eq!(compute_reparenting_lca(&tree, 3, 4), 0);
        assert_eq!(compute_reparenting_lca(&tree, 3, 1), 1);
        assert_eq!(
            compute_reparenting_lca(&tree, 3, NO_PARENT_SLOT),
            NO_PARENT_SLOT
        );
    }

    #[test]
    fn paired_insert_and_remove_cancels_before_emit() -> Result<(), ProjectionError> {
        let mut journal = StructuralJournal::new();
        journal.record_insert(node(42, 0, "ephemeral"))?;
        journal.record_remove(42)?;

        let delta = journal.drain_delta();
        assert!(delta.ops.is_empty());
        assert_eq!(delta.from_cursor, 0);
        assert_eq!(delta.to_cursor, 2);
        Ok(())
    }

    #[test]
    fn apply_delta_rejects_cyclic_reparent() {
        let mut tree = ProjectedTree::new();
        tree.insert(node(1, NO_PARENT_SLOT, "parent"));
        tree.insert(node(2, 1, "child"));

        let delta = ProjectionDelta {
            from_cursor: 0,
            to_cursor: 1,
            ops: vec![DeltaOp::Reparent {
                slot: 1,
                new_parent: 2,
                lca_slot: NO_PARENT_SLOT,
            }],
        };
        let err = apply_delta(&mut tree, &delta);
        assert_eq!(
            err,
            Err(ProjectionError::InvalidReparent {
                slot: 1,
                new_parent: 2,
            })
        );
    }

    #[test]
    fn remove_drops_pending_live_text_for_same_slot() -> Result<(), ProjectionError> {
        let mut tree = ProjectedTree::new();
        tree.insert(node(0, NO_PARENT_SLOT, "root"));
        tree.insert(node(7, 0, "status"));

        let mut journal = StructuralJournal::new();
        journal.record_live_text(7, "updated".to_owned());
        journal.record_remove(7)?;

        let delta = journal.drain_delta();
        assert_eq!(delta.ops, vec![DeltaOp::Remove { slot: 7 }]);
        apply_delta(&mut tree, &delta)?;
        assert!(tree.get(7).is_none());
        Ok(())
    }

    #[test]
    fn remove_insert_remove_retains_removal() -> Result<(), ProjectionError> {
        let mut tree = ProjectedTree::new();
        tree.insert(node(0, NO_PARENT_SLOT, "root"));
        tree.insert(node(5, 0, "existing"));

        let mut journal = StructuralJournal::new();
        journal.record_remove(5)?;
        journal.record_insert(node(5, 0, "reinserted"))?;
        journal.record_remove(5)?;

        let delta = journal.drain_delta();
        assert_eq!(delta.ops, vec![DeltaOp::Remove { slot: 5 }]);
        apply_delta(&mut tree, &delta)?;
        assert!(tree.get(5).is_none());
        Ok(())
    }

    #[test]
    fn later_upsert_drops_earlier_reparent_for_same_slot() -> Result<(), ProjectionError> {
        let mut tree = ProjectedTree::new();
        tree.insert(node(0, NO_PARENT_SLOT, "root"));
        tree.insert(node(1, 0, "a"));
        tree.insert(node(2, 0, "b"));
        tree.insert(node(3, 1, "child"));

        let mut journal = StructuralJournal::new();
        journal.push(DeltaOp::Upsert(node(3, 1, "v1")))?;
        journal.push(DeltaOp::Reparent {
            slot: 3,
            new_parent: 2,
            lca_slot: 0,
        })?;
        let final_node = node(3, 2, "v2");
        journal.push(DeltaOp::Upsert(final_node.clone()))?;

        let delta = journal.drain_delta();
        assert_eq!(delta.ops, vec![DeltaOp::Upsert(final_node.clone())]);
        apply_delta(&mut tree, &delta)?;
        assert_eq!(tree.get(3), Some(&final_node));
        Ok(())
    }
}
