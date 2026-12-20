//! Hybrid Logical Clock and conflict-free replicated data types for sync deltas.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

/// Totally ordered Hybrid Logical Clock timestamp.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct HlcTimestamp {
    /// Physical wall-clock milliseconds.
    pub physical_ms: u64,
    /// Logical tie-breaking counter within the same physical millisecond.
    pub logical: u32,
    /// Originating device identifier.
    pub device_id: String,
}

impl HlcTimestamp {
    /// Creates a new HLC timestamp at the given position.
    pub fn new(physical_ms: u64, logical: u32, device_id: impl Into<String>) -> Self {
        Self {
            physical_ms,
            logical,
            device_id: device_id.into(),
        }
    }
}

/// Stateful Hybrid Logical Clock advancing monotonically across local and remote events.
#[derive(Clone, Debug)]
pub struct HlcClock {
    device_id: String,
    last: HlcTimestamp,
}

impl HlcClock {
    /// Creates a clock initialized at zero for `device_id`.
    pub fn new(device_id: impl Into<String>) -> Self {
        let device_id = device_id.into();
        let last = HlcTimestamp::new(0, 0, device_id.clone());
        Self { device_id, last }
    }

    /// Returns the most recently emitted timestamp.
    pub fn last(&self) -> &HlcTimestamp {
        &self.last
    }

    /// Advances the clock for a local event at wall time `now_ms`.
    pub fn tick(&mut self, now_ms: u64) -> HlcTimestamp {
        if now_ms > self.last.physical_ms {
            self.last.physical_ms = now_ms;
            self.last.logical = 0;
        } else {
            self.last.logical = self.last.logical.saturating_add(1);
        }
        self.last.device_id.clone_from(&self.device_id);
        self.last.clone()
    }

    /// Advances the clock on receipt of a `remote` timestamp at wall time `now_ms`.
    pub fn receive(&mut self, now_ms: u64, remote: &HlcTimestamp) -> HlcTimestamp {
        let max_phys = now_ms.max(self.last.physical_ms).max(remote.physical_ms);
        let logical = if max_phys == self.last.physical_ms && max_phys == remote.physical_ms {
            self.last.logical.max(remote.logical).saturating_add(1)
        } else if max_phys == self.last.physical_ms {
            self.last.logical.saturating_add(1)
        } else if max_phys == remote.physical_ms {
            remote.logical.saturating_add(1)
        } else {
            0
        };
        self.last.physical_ms = max_phys;
        self.last.logical = logical;
        self.last.device_id.clone_from(&self.device_id);
        self.last.clone()
    }
}

/// Entry in an [`LwwMap`], representing either a live value or a tombstone (`None`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LwwEntry<V> {
    /// Stored value, or `None` when removed.
    pub value: Option<V>,
    /// Timestamp governing last-writer-wins conflict resolution.
    pub timestamp: HlcTimestamp,
}

/// Last-writer-wins map CRDT with tombstones for removals.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LwwMap<V> {
    entries: BTreeMap<String, LwwEntry<V>>,
}

impl<V> Default for LwwMap<V> {
    fn default() -> Self {
        Self::new()
    }
}

impl<V> LwwMap<V> {
    /// Creates an empty map.
    pub fn new() -> Self {
        Self {
            entries: BTreeMap::new(),
        }
    }

    /// Sets `key` to `value` if `timestamp` is newer than the existing entry.
    pub fn set(&mut self, key: String, value: V, timestamp: HlcTimestamp)
    where
        V: Ord,
    {
        self.apply_entry(key, Some(value), timestamp);
    }

    /// Records a removal tombstone for `key` if `timestamp` is newer than the existing entry.
    pub fn remove(&mut self, key: String, timestamp: HlcTimestamp)
    where
        V: Ord,
    {
        self.apply_entry(key, None, timestamp);
    }

    /// Returns the live value for `key`, or `None` if absent or tombstoned.
    pub fn get(&self, key: &str) -> Option<&V> {
        self.entries.get(key).and_then(|entry| entry.value.as_ref())
    }

    /// Iterates over all live `(key, value)` pairs in sorted key order.
    pub fn iter(&self) -> impl Iterator<Item = (&str, &V)> {
        self.entries
            .iter()
            .filter_map(|(k, entry)| entry.value.as_ref().map(|v| (k.as_str(), v)))
    }

    /// Merges `other` into `self` (associative, commutative, idempotent).
    pub fn merge(&mut self, other: &Self)
    where
        V: Clone + Ord,
    {
        for (key, remote) in &other.entries {
            let keep_local = self.entries.get(key).is_some_and(|local| {
                (&local.timestamp, &local.value) >= (&remote.timestamp, &remote.value)
            });
            if !keep_local {
                self.entries.insert(key.clone(), remote.clone());
            }
        }
    }

    fn apply_entry(&mut self, key: String, value: Option<V>, timestamp: HlcTimestamp)
    where
        V: Ord,
    {
        let keep_local = self
            .entries
            .get(&key)
            .is_some_and(|local| (&local.timestamp, &local.value) >= (&timestamp, &value));
        if !keep_local {
            self.entries.insert(key, LwwEntry { value, timestamp });
        }
    }
}

/// Unique add-instance tag for an [`OrSet`].
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct OrTag {
    /// Device that inserted the element.
    pub device_id: String,
    /// Per-device monotonic counter.
    pub counter: u64,
}

/// Observed-remove set CRDT with add-wins semantics.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct OrSet<T: Ord> {
    adds: BTreeMap<T, BTreeSet<OrTag>>,
    tombstones: BTreeSet<OrTag>,
}

impl<T: Ord> Default for OrSet<T> {
    fn default() -> Self {
        Self::new()
    }
}

impl<T: Ord> OrSet<T> {
    /// Creates an empty observed-remove set.
    pub fn new() -> Self {
        Self {
            adds: BTreeMap::new(),
            tombstones: BTreeSet::new(),
        }
    }

    /// Inserts `value` with a unique `(device_id, counter)` tag and returns the tag.
    pub fn insert(&mut self, value: T, device_id: impl Into<String>, counter: u64) -> OrTag {
        let tag = OrTag {
            device_id: device_id.into(),
            counter,
        };
        if !self.tombstones.contains(&tag) {
            self.adds.entry(value).or_default().insert(tag.clone());
        }
        tag
    }

    /// Removes all currently observed tags for `value`, preserving concurrent adds.
    pub fn remove(&mut self, value: &T) {
        if let Some(tags) = self.adds.remove(value) {
            self.tombstones.extend(tags);
        }
    }

    /// Returns `true` if `value` has at least one non-tombstoned tag.
    pub fn contains(&self, value: &T) -> bool {
        self.adds
            .get(value)
            .is_some_and(|tags| tags.iter().any(|t| !self.tombstones.contains(t)))
    }

    /// Returns all live values in sorted order.
    pub fn values(&self) -> Vec<&T> {
        self.adds
            .iter()
            .filter_map(|(value, tags)| {
                tags.iter()
                    .any(|t| !self.tombstones.contains(t))
                    .then_some(value)
            })
            .collect()
    }

    /// Merges `other` into `self` (add-wins, associative, commutative, idempotent).
    pub fn merge(&mut self, other: &Self)
    where
        T: Clone,
    {
        self.tombstones.extend(other.tombstones.iter().cloned());
        for (value, remote_tags) in &other.adds {
            let entry = self.adds.entry(value.clone()).or_default();
            for tag in remote_tags {
                if !self.tombstones.contains(tag) {
                    entry.insert(tag.clone());
                }
            }
        }
        self.adds.retain(|_, tags| {
            tags.retain(|t| !self.tombstones.contains(t));
            !tags.is_empty()
        });
    }

    /// Returns the highest tag counter recorded for `device_id` across adds and tombstones.
    pub fn max_counter_for(&self, device_id: &str) -> u64 {
        let add_max = self
            .adds
            .values()
            .flat_map(|tags| tags.iter())
            .filter(|tag| tag.device_id == device_id)
            .map(|tag| tag.counter)
            .max()
            .unwrap_or(0);
        let tomb_max = self
            .tombstones
            .iter()
            .filter(|tag| tag.device_id == device_id)
            .map(|tag| tag.counter)
            .max()
            .unwrap_or(0);
        add_max.max(tomb_max)
    }
}

/// Replicated state payload serialized inside an encrypted sync segment.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SyncDelta {
    /// Highest HLC timestamp observed when this delta was produced.
    pub hlc: HlcTimestamp,
    /// Add-wins bookmark URL set.
    pub bookmarks: OrSet<String>,
    /// Last-writer-wins profile settings map.
    pub settings: LwwMap<String>,
}

impl SyncDelta {
    /// Creates an empty delta stamped with `hlc`.
    pub fn new(hlc: HlcTimestamp) -> Self {
        Self {
            hlc,
            bookmarks: OrSet::new(),
            settings: LwwMap::new(),
        }
    }

    /// Merges `other` into `self`.
    pub fn merge(&mut self, other: &Self) {
        if other.hlc > self.hlc {
            self.hlc = other.hlc.clone();
        }
        self.bookmarks.merge(&other.bookmarks);
        self.settings.merge(&other.settings);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hlc_clock_is_monotonic() {
        let mut clock = HlcClock::new("dev-a");
        let t1 = clock.tick(100);
        let t2 = clock.tick(100);
        let t3 = clock.tick(50);
        assert!(t1 < t2);
        assert!(t2 < t3);

        let remote = HlcTimestamp::new(500, 7, "dev-b");
        let t4 = clock.receive(100, &remote);
        assert!(t4 > t3);
        assert!(t4 > remote);
    }

    #[test]
    fn lww_map_is_commutative_associative_and_idempotent() {
        let mut a = LwwMap::new();
        a.set(
            "theme".into(),
            "dark".into(),
            HlcTimestamp::new(10, 0, "dev-a"),
        );

        let mut b = LwwMap::new();
        b.set(
            "theme".into(),
            "light".into(),
            HlcTimestamp::new(12, 0, "dev-b"),
        );

        let mut c = LwwMap::new();
        c.remove("theme".into(), HlcTimestamp::new(11, 0, "dev-c"));

        let mut ab = a.clone();
        ab.merge(&b);
        let mut ba = b.clone();
        ba.merge(&a);
        assert_eq!(ab, ba);
        assert_eq!(ab.get("theme"), Some(&"light".to_owned()));

        let mut ab_c = ab.clone();
        ab_c.merge(&c);
        let mut bc = b.clone();
        bc.merge(&c);
        let mut a_bc = a.clone();
        a_bc.merge(&bc);
        assert_eq!(ab_c, a_bc);

        let before_idem = ab_c.clone();
        ab_c.merge(&before_idem);
        assert_eq!(ab_c, before_idem);
    }

    #[test]
    fn or_set_add_wins_and_converges() {
        let mut a = OrSet::new();
        a.insert("https://example.com".to_owned(), "dev-a", 1);

        let mut b = a.clone();
        b.remove(&"https://example.com".to_owned());

        // Concurrent re-add on device A wins over B's removal of tag (dev-a, 1).
        a.insert("https://example.com".to_owned(), "dev-a", 2);

        let mut ab = a.clone();
        ab.merge(&b);
        let mut ba = b.clone();
        ba.merge(&a);

        assert_eq!(ab, ba);
        assert!(ab.contains(&"https://example.com".to_owned()));

        // Idempotency.
        let snapshot = ab.clone();
        ab.merge(&snapshot);
        assert_eq!(ab, snapshot);
    }
}
