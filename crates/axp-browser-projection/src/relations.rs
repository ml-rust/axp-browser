//! Reverse ARIA and label relation cache for targeted semantic invalidation.

use std::collections::{HashMap, HashSet};

use smallvec::SmallVec;

use crate::dirty::{CoalescingDirtyMap, DirtyMask, SlotIndex};

/// Semantic reference relation linking a source control to one or more target nodes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum RelationKind {
    /// HTML `<label for="...">` pointing from label to control.
    LabelFor,
    /// `aria-labelledby` referencing label node slots.
    AriaLabelledBy,
    /// `aria-describedby` referencing description node slots.
    AriaDescribedBy,
    /// `aria-owns` referencing owned descendant slots.
    AriaOwns,
}

/// Maps target node slots back to the source controls referencing them.
///
/// Updating a target's text or attributes can invalidate only its dependents
/// and their ancestor chain rather than rebuilding the full semantic tree.
#[derive(Debug, Default)]
pub struct ReverseRelationCache {
    by_target: HashMap<u32, SmallVec<[u32; 2]>>,
    by_source: HashMap<(u32, RelationKind), SmallVec<[u32; 2]>>,
}

impl ReverseRelationCache {
    /// Create an empty reverse relation cache.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Replace the target list for `(source_slot, kind)`.
    pub fn set_targets(
        &mut self,
        source_slot: u32,
        kind: RelationKind,
        targets: impl IntoIterator<Item = u32>,
    ) {
        let mut next: SmallVec<[u32; 2]> = SmallVec::new();
        for target in targets {
            if !next.contains(&target) {
                next.push(target);
            }
        }

        let old = if next.is_empty() {
            self.by_source.remove(&(source_slot, kind))
        } else {
            self.by_source.insert((source_slot, kind), next.clone())
        };

        if let Some(prev_targets) = old {
            for target in prev_targets {
                if !next.contains(&target) {
                    self.detach_if_unused(source_slot, target);
                }
            }
        }

        for target in next {
            let entry = self.by_target.entry(target).or_default();
            if !entry.contains(&source_slot) {
                entry.push(source_slot);
            }
        }
    }

    /// Remove all outgoing relations registered for `source_slot`.
    pub fn remove_source(&mut self, source_slot: u32) {
        let keys: SmallVec<[(u32, RelationKind); 4]> = self
            .by_source
            .keys()
            .copied()
            .filter(|(src, _)| *src == source_slot)
            .collect();
        let mut touched_targets: SmallVec<[u32; 4]> = SmallVec::new();
        for key in keys {
            if let Some(targets) = self.by_source.remove(&key) {
                for target in targets {
                    if !touched_targets.contains(&target) {
                        touched_targets.push(target);
                    }
                }
            }
        }
        for target in touched_targets {
            self.detach_if_unused(source_slot, target);
        }
    }

    /// Remove `target_slot` and detach it from every referencing source entry.
    ///
    /// Returns the source slots that previously referenced `target_slot`.
    pub fn remove_target(&mut self, target_slot: u32) -> SmallVec<[u32; 2]> {
        let Some(sources) = self.by_target.remove(&target_slot) else {
            return SmallVec::new();
        };
        let empty_keys: SmallVec<[(u32, RelationKind); 4]> = self
            .by_source
            .iter_mut()
            .filter_map(|(&key, targets)| {
                if !sources.contains(&key.0) {
                    return None;
                }
                targets.retain(|t| *t != target_slot);
                targets.is_empty().then_some(key)
            })
            .collect();
        for key in empty_keys {
            self.by_source.remove(&key);
        }
        sources
    }

    /// Return source slots currently referencing `target_slot`.
    #[must_use]
    pub fn dependents_of(&self, target_slot: u32) -> &[u32] {
        self.by_target
            .get(&target_slot)
            .map_or(&[], SmallVec::as_slice)
    }

    /// Return the number of distinct target slots tracked.
    #[must_use]
    pub fn target_count(&self) -> usize {
        self.by_target.len()
    }

    /// Dirty every control referencing `target_slot` along with its ancestor path.
    ///
    /// Returns the number of distinct referencing controls invalidated.
    pub fn invalidate_target<F>(
        &self,
        target_slot: u32,
        mut parent_lookup: F,
        dirty_map: &mut CoalescingDirtyMap,
    ) -> usize
    where
        F: FnMut(u32) -> Option<u32>,
    {
        let Some(sources) = self.by_target.get(&target_slot) else {
            return 0;
        };
        let mut visited_ancestors: HashSet<u32> = HashSet::new();
        for &source in sources {
            dirty_map.mark(SlotIndex(source), DirtyMask::ATTRIBUTES);
            let mut cursor = parent_lookup(source);
            while let Some(ancestor) = cursor {
                if !visited_ancestors.insert(ancestor) {
                    break;
                }
                dirty_map.mark(SlotIndex(ancestor), DirtyMask::ATTRIBUTES);
                cursor = parent_lookup(ancestor);
            }
        }
        sources.len()
    }

    fn detach_if_unused(&mut self, source_slot: u32, target_slot: u32) {
        let still_referenced = self
            .by_source
            .iter()
            .any(|(&(src, _), targets)| src == source_slot && targets.contains(&target_slot));
        if still_referenced {
            return;
        }
        let remove_key = if let Some(sources) = self.by_target.get_mut(&target_slot) {
            sources.retain(|src| *src != source_slot);
            sources.is_empty()
        } else {
            false
        };
        if remove_key {
            self.by_target.remove(&target_slot);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_target_link_until_last_relation_kind_is_removed() {
        let mut cache = ReverseRelationCache::new();
        cache.set_targets(10, RelationKind::AriaLabelledBy, [20, 21]);
        cache.set_targets(10, RelationKind::AriaDescribedBy, [20]);

        cache.set_targets(10, RelationKind::AriaLabelledBy, []);
        assert_eq!(cache.dependents_of(20), &[10]);
        assert!(cache.dependents_of(21).is_empty());

        cache.remove_source(10);
        assert!(cache.dependents_of(20).is_empty());
        assert_eq!(cache.target_count(), 0);
    }

    #[test]
    fn remove_target_prunes_both_directions() {
        let mut cache = ReverseRelationCache::new();
        cache.set_targets(1, RelationKind::LabelFor, [5]);
        cache.set_targets(2, RelationKind::AriaOwns, [5, 6]);

        let removed = cache.remove_target(5);
        assert_eq!(removed.as_slice(), &[1, 2]);
        assert!(cache.dependents_of(5).is_empty());
        assert_eq!(cache.dependents_of(6), &[2]);
    }
}
