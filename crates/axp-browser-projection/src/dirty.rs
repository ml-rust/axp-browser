//! Hash-indexed coalescing dirty map resistant to alternating mutation storms.

use std::collections::HashMap;

/// Flat DOM slab index inside a renderer document.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct SlotIndex(pub u32);

/// Bitmask describing which semantic aspects of a node changed since the last observation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct DirtyMask(u8);

impl DirtyMask {
    /// No semantic fields changed.
    pub const NONE: Self = Self(0);
    /// Attributes, ARIA roles, or label relations changed.
    pub const ATTRIBUTES: Self = Self(1 << 0);
    /// Text content changed.
    pub const TEXT: Self = Self(1 << 1);
    /// Child list or parent structure changed.
    pub const STRUCTURE: Self = Self(1 << 2);
    /// Bounds or scroll geometry changed.
    pub const GEOMETRY: Self = Self(1 << 3);
    /// `aria-live` region text updated.
    pub const LIVE_REGION: Self = Self(1 << 4);

    /// Combine two dirty masks with bitwise OR.
    #[must_use]
    pub const fn union(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }

    /// Return true when every bit in `other` is set in `self`.
    #[must_use]
    pub const fn contains(self, other: Self) -> bool {
        (self.0 & other.0) == other.0
    }
}

/// Hash-indexed coalescing dirty map keyed by `SlotIndex`.
///
/// Alternating mutations across a fixed set of nodes coalesce in place so
/// live-region churn cannot overflow the dirty map.
#[derive(Debug, Default)]
pub struct CoalescingDirtyMap {
    entries: HashMap<SlotIndex, DirtyMask>,
}

impl CoalescingDirtyMap {
    /// Record `mask` for `slot`, coalescing with any pending mask for the same slot.
    pub fn mark(&mut self, slot: SlotIndex, mask: DirtyMask) {
        let entry = self.entries.entry(slot).or_default();
        *entry = entry.union(mask);
    }

    /// Number of distinct dirty slots currently tracked.
    #[must_use]
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Return true when no dirty slots are queued.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Drain all dirty slots in canonical `SlotIndex` order.
    pub fn drain_sorted(&mut self) -> Vec<(SlotIndex, DirtyMask)> {
        let mut drained: Vec<(SlotIndex, DirtyMask)> = self.entries.drain().collect();
        drained.sort_by_key(|(slot, _)| *slot);
        drained
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn alternating_storm_coalesces_to_two_slots() {
        let mut map = CoalescingDirtyMap::default();
        let a = SlotIndex(10);
        let b = SlotIndex(20);

        for _ in 0..10_000 {
            map.mark(a, DirtyMask::LIVE_REGION);
            map.mark(b, DirtyMask::TEXT);
        }

        assert_eq!(map.len(), 2);
        let drained = map.drain_sorted();
        assert!(map.is_empty());
        assert_eq!(
            drained,
            vec![(a, DirtyMask::LIVE_REGION), (b, DirtyMask::TEXT)]
        );
    }
}
