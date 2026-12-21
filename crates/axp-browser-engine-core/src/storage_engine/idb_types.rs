//! Shared types, total WHATWG key ordering, and key ranges for `IndexedDB` v3 and OPFS.

use std::cmp::Ordering;
use std::hash::{Hash, Hasher};

use serde::{Deserialize, Serialize};
use thiserror::Error;

/// Errors returned by [`super::IndexedDbEngine`] and OPFS handles.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum StorageError {
    /// Requested database version is lower than the existing version.
    #[error("version error: requested {requested}, existing {existing}")]
    VersionError {
        /// Version supplied by the caller.
        requested: u64,
        /// Existing database version.
        existing: u64,
    },
    /// Named database, object store, index, or file entry does not exist.
    #[error("not found: {0}")]
    NotFound(String),
    /// Primary key or unique index constraint was violated.
    #[error("constraint error: {0}")]
    ConstraintError(String),
    /// Caller supplied an invalid key, key range, version, or record shape.
    #[error("data error: {0}")]
    DataError(String),
    /// Storage operation would exceed the configured quota.
    #[error("quota exceeded: used {used} bytes, requested {requested} bytes, limit {limit} bytes")]
    QuotaExceeded {
        /// Currently allocated bytes.
        used: usize,
        /// Additional bytes requested by the operation.
        requested: usize,
        /// Configured quota ceiling.
        limit: usize,
    },
    /// Operation is invalid in the current database or transaction state.
    #[error("invalid state: {0}")]
    InvalidState(String),
    /// Transaction identifier does not refer to an active transaction.
    #[error("transaction inactive")]
    TransactionInactive,
    /// OPFS path attempted directory traversal or used disallowed characters.
    #[error("path traversal rejected: {0}")]
    PathTraversal(String),
    /// Filesystem persistence error.
    #[error("storage I/O error: {0}")]
    Io(String),
    /// Snapshot serialization or deserialization error.
    #[error("storage serialization error: {0}")]
    Serialization(String),
}

/// `IndexedDB` key implementing the WHATWG total ordering:
/// `Number < Date < String < Binary < Array`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum IdbKey {
    /// Finite or infinite IEEE-754 number (never `NaN`).
    Number(f64),
    /// Milliseconds since Unix epoch (never `NaN`).
    Date(f64),
    /// UTF-16 code-unit ordered string.
    String(String),
    /// Unsigned byte-ordered binary key.
    Binary(Vec<u8>),
    /// Lexicographically ordered array of nested keys.
    Array(Vec<IdbKey>),
}

impl IdbKey {
    /// Construct a numeric key, rejecting `NaN`.
    pub fn number(value: f64) -> Result<Self, StorageError> {
        if value.is_nan() {
            return Err(StorageError::DataError(
                "NaN is not a valid IndexedDB key".to_owned(),
            ));
        }
        Ok(Self::Number(if value == 0.0 { 0.0 } else { value }))
    }

    /// Construct a date key from Unix epoch milliseconds, rejecting `NaN`.
    pub fn date(epoch_ms: f64) -> Result<Self, StorageError> {
        if epoch_ms.is_nan() {
            return Err(StorageError::DataError(
                "NaN date is not a valid IndexedDB key".to_owned(),
            ));
        }
        Ok(Self::Date(if epoch_ms == 0.0 { 0.0 } else { epoch_ms }))
    }

    /// Convert a JSON value into an [`IdbKey`] if it is a valid key type.
    pub fn from_json(value: &serde_json::Value) -> Result<Self, StorageError> {
        match value {
            serde_json::Value::Number(n) => {
                let f = n
                    .as_f64()
                    .ok_or_else(|| StorageError::DataError("invalid numeric key".to_owned()))?;
                Self::number(f)
            }
            serde_json::Value::String(s) => Ok(Self::String(s.clone())),
            serde_json::Value::Array(items) => {
                let mut keys = Vec::with_capacity(items.len());
                for item in items {
                    keys.push(Self::from_json(item)?);
                }
                Ok(Self::Array(keys))
            }
            _ => Err(StorageError::DataError(
                "value is not a valid IndexedDB key".to_owned(),
            )),
        }
    }

    /// Type rank according to the WHATWG `IndexedDB` key comparison specification.
    fn type_rank(&self) -> u8 {
        match self {
            Self::Number(_) => 0,
            Self::Date(_) => 1,
            Self::String(_) => 2,
            Self::Binary(_) => 3,
            Self::Array(_) => 4,
        }
    }
}

fn normalize_zero(v: f64) -> f64 {
    if v == 0.0 { 0.0 } else { v }
}

impl PartialEq for IdbKey {
    fn eq(&self, other: &Self) -> bool {
        self.cmp(other) == Ordering::Equal
    }
}

impl Eq for IdbKey {}

impl PartialOrd for IdbKey {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for IdbKey {
    fn cmp(&self, other: &Self) -> Ordering {
        let rank_cmp = self.type_rank().cmp(&other.type_rank());
        if rank_cmp != Ordering::Equal {
            return rank_cmp;
        }
        match (self, other) {
            (Self::Number(a), Self::Number(b)) | (Self::Date(a), Self::Date(b)) => {
                normalize_zero(*a).total_cmp(&normalize_zero(*b))
            }
            (Self::String(a), Self::String(b)) => a.encode_utf16().cmp(b.encode_utf16()),
            (Self::Binary(a), Self::Binary(b)) => a.cmp(b),
            (Self::Array(a), Self::Array(b)) => a.cmp(b),
            _ => Ordering::Equal,
        }
    }
}

impl Hash for IdbKey {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.type_rank().hash(state);
        match self {
            Self::Number(v) | Self::Date(v) => normalize_zero(*v).to_bits().hash(state),
            Self::String(s) => s.hash(state),
            Self::Binary(b) => b.hash(state),
            Self::Array(items) => items.hash(state),
        }
    }
}

/// Inclusive/exclusive key range matching WHATWG `IDBKeyRange`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IdbKeyRange {
    /// Optional lower bound key.
    pub lower: Option<IdbKey>,
    /// Optional upper bound key.
    pub upper: Option<IdbKey>,
    /// When `true`, keys equal to `lower` are excluded.
    pub lower_open: bool,
    /// When `true`, keys equal to `upper` are excluded.
    pub upper_open: bool,
}

impl IdbKeyRange {
    /// Range matching only `key`.
    pub fn only(key: IdbKey) -> Self {
        Self {
            lower: Some(key.clone()),
            upper: Some(key),
            lower_open: false,
            upper_open: false,
        }
    }

    /// Range matching keys greater than (or equal to, when `!open`) `lower`.
    pub fn lower_bound(lower: IdbKey, open: bool) -> Self {
        Self {
            lower: Some(lower),
            upper: None,
            lower_open: open,
            upper_open: false,
        }
    }

    /// Range matching keys less than (or equal to, when `!open`) `upper`.
    pub fn upper_bound(upper: IdbKey, open: bool) -> Self {
        Self {
            lower: None,
            upper: Some(upper),
            lower_open: false,
            upper_open: open,
        }
    }

    /// Range bounded by both `lower` and `upper`.
    pub fn bound(
        lower: IdbKey,
        upper: IdbKey,
        lower_open: bool,
        upper_open: bool,
    ) -> Result<Self, StorageError> {
        match lower.cmp(&upper) {
            Ordering::Greater => Err(StorageError::DataError(
                "lower bound is greater than upper bound".to_owned(),
            )),
            Ordering::Equal if lower_open || upper_open => Err(StorageError::DataError(
                "equal bounds cannot be open".to_owned(),
            )),
            _ => Ok(Self {
                lower: Some(lower),
                upper: Some(upper),
                lower_open,
                upper_open,
            }),
        }
    }

    /// Return `true` when `key` falls inside this range.
    pub fn includes(&self, key: &IdbKey) -> bool {
        if let Some(lower) = &self.lower {
            match key.cmp(lower) {
                Ordering::Less => return false,
                Ordering::Equal if self.lower_open => return false,
                _ => {}
            }
        }
        if let Some(upper) = &self.upper {
            match key.cmp(upper) {
                Ordering::Greater => return false,
                Ordering::Equal if self.upper_open => return false,
                _ => {}
            }
        }
        true
    }
}

/// Secondary index specification on an object store.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IdbIndexSpec {
    /// Index name unique within the object store.
    pub name: String,
    /// Dot-separated property path extracted from JSON record values.
    pub key_path: String,
    /// When `true`, duplicate index keys are rejected with `ConstraintError`.
    pub unique: bool,
    /// When `true`, array values at `key_path` emit one index entry per element.
    pub multi_entry: bool,
}

/// Traversal direction for object-store and index cursors.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum IdbCursorDirection {
    /// Ascending order including duplicate index keys.
    Next,
    /// Ascending order yielding only the first record per distinct key.
    NextUnique,
    /// Descending order including duplicate index keys.
    Prev,
    /// Descending order yielding the lowest primary key per distinct key.
    PrevUnique,
}

/// Stored record pairing a primary key with its JSON value.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct IdbRecord {
    /// Primary key inside the object store.
    pub key: IdbKey,
    /// Stored JSON payload.
    pub value: serde_json::Value,
}

/// Entry yielded by an object-store or secondary-index cursor query.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct IdbCursorEntry {
    /// Index key for index cursors, or primary key for store cursors.
    pub key: IdbKey,
    /// Primary key of the referenced record.
    pub primary_key: IdbKey,
    /// Stored JSON payload.
    pub value: serde_json::Value,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn whatwg_key_total_ordering() {
        let keys = vec![
            IdbKey::number(-10.0).unwrap(),
            IdbKey::number(-0.0).unwrap(),
            IdbKey::number(42.5).unwrap(),
            IdbKey::date(1_000.0).unwrap(),
            IdbKey::date(2_000.0).unwrap(),
            IdbKey::String("a".to_owned()),
            IdbKey::String("b".to_owned()),
            IdbKey::Binary(vec![0, 1]),
            IdbKey::Binary(vec![0, 2]),
            IdbKey::Array(vec![IdbKey::number(1.0).unwrap()]),
            IdbKey::Array(vec![IdbKey::String("x".to_owned())]),
        ];
        for pair in keys.windows(2) {
            assert!(pair[0] < pair[1], "expected {:?} < {:?}", pair[0], pair[1]);
        }
        assert_eq!(IdbKey::number(-0.0).unwrap(), IdbKey::number(0.0).unwrap());
        assert!(IdbKey::number(f64::NAN).is_err());
    }

    #[test]
    fn key_range_bounds_and_inclusion() {
        let k1 = IdbKey::number(1.0).unwrap();
        let k2 = IdbKey::number(2.0).unwrap();
        let k3 = IdbKey::number(3.0).unwrap();

        let only = IdbKeyRange::only(k2.clone());
        assert!(!only.includes(&k1));
        assert!(only.includes(&k2));
        assert!(!only.includes(&k3));

        let range = IdbKeyRange::bound(k1.clone(), k3.clone(), true, false).unwrap();
        assert!(!range.includes(&k1));
        assert!(range.includes(&k2));
        assert!(range.includes(&k3));

        assert!(IdbKeyRange::bound(k3, k1, false, false).is_err());
        assert!(IdbKeyRange::bound(k2.clone(), k2, true, false).is_err());
    }
}
