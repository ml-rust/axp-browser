//! Durable `redb`-backed action receipt ledger with bounded hot cache (`B12`).

use std::collections::{HashMap, VecDeque};
use std::path::Path;
use std::sync::Mutex;

use axp_browser_proto::{ActionReceipt, ActionStatus};
use redb::{Database, ReadableTable, TableDefinition, backends::InMemoryBackend};

use crate::error::HostError;

/// Maximum number of receipts held in the in-memory hot cache.
pub const HOT_RECEIPT_CAPACITY: usize = 4_096;

const RECEIPTS_TABLE: TableDefinition<&str, &[u8]> = TableDefinition::new("action_receipts");
const META_TABLE: TableDefinition<&str, u64> = TableDefinition::new("receipt_meta");
const EVICTED_WATERMARK_KEY: &str = "evicted_watermark";

/// Outcome of persisting a terminal receipt via [`ReceiptLedger::record_outcome`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OutcomeWrite {
    /// Receipt was persisted because no terminal outcome existed for `op_id`.
    Applied,
    /// Existing terminal receipt was preserved without overwriting `redb`.
    AlreadyTerminal(ActionReceipt),
}

/// Decision returned by [`ReceiptLedger::begin_dispatch`] before calling a renderer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DispatchDecision {
    /// Fresh `op_id` persisted as `Dispatched`; caller may send the action once.
    Proceed,
    /// Previously persisted receipt found; caller must return it without re-dispatch.
    Existing(ActionReceipt),
    /// Unknown `op_id` with `op_seq <= evicted_watermark`; caller must reject it.
    RejectedExpired {
        /// Sequence number supplied by the caller.
        op_seq: u64,
        /// Persisted highest evicted sequence number.
        watermark: u64,
    },
}

struct HotCache {
    entries: HashMap<String, ActionReceipt>,
    order: VecDeque<String>,
    evicted_watermark: u64,
}

impl HotCache {
    fn new(evicted_watermark: u64) -> Self {
        Self {
            entries: HashMap::new(),
            order: VecDeque::new(),
            evicted_watermark,
        }
    }

    fn insert(&mut self, receipt: ActionReceipt) {
        let key = receipt.op_id.clone();
        if let Some(existing) = self.entries.get_mut(&key) {
            *existing = receipt;
            return;
        }
        if self.entries.len() >= HOT_RECEIPT_CAPACITY {
            while let Some(oldest) = self.order.pop_front() {
                if self.entries.remove(&oldest).is_some() {
                    break;
                }
            }
        }
        self.order.push_back(key.clone());
        self.entries.insert(key, receipt);
    }

    fn insert_pending(&mut self, receipt: ActionReceipt) {
        if let Some(existing) = self.entries.get(&receipt.op_id)
            && existing.status != ActionStatus::Dispatched
        {
            return;
        }
        self.insert(receipt);
    }

    fn remove(&mut self, op_id: &str) {
        self.entries.remove(op_id);
    }
}

/// Durable action receipt ledger enforcing at-most-once dispatch and no-auto-retry.
///
/// Every `op_id` is persisted to `redb` before the renderer receives the action.
/// On host startup, [`Self::recover_in_flight`] transitions surviving `Dispatched`
/// entries to `OutcomeUnknown` so replays never re-execute ambiguous side effects.
pub struct ReceiptLedger {
    db: Database,
    cache: Mutex<HotCache>,
}

impl ReceiptLedger {
    /// Open or create a file-backed `redb` receipt ledger at `path`.
    pub fn open(path: impl AsRef<Path>) -> Result<Self, HostError> {
        let db = Database::create(path).map_err(storage_err)?;
        Self::init(db)
    }

    /// Create an in-memory `redb` receipt ledger for unit tests or ephemeral sessions.
    pub fn in_memory() -> Result<Self, HostError> {
        let db = Database::builder()
            .create_with_backend(InMemoryBackend::new())
            .map_err(storage_err)?;
        Self::init(db)
    }

    fn init(db: Database) -> Result<Self, HostError> {
        let write_txn = db.begin_write().map_err(storage_err)?;
        let watermark = {
            let _receipts = write_txn.open_table(RECEIPTS_TABLE).map_err(storage_err)?;
            let meta = write_txn.open_table(META_TABLE).map_err(storage_err)?;
            meta.get(EVICTED_WATERMARK_KEY)
                .map_err(storage_err)?
                .map_or(0, |guard| guard.value())
        };
        write_txn.commit().map_err(storage_err)?;
        Ok(Self {
            db,
            cache: Mutex::new(HotCache::new(watermark)),
        })
    }

    /// Return the current persisted evicted `op_seq` watermark.
    #[must_use]
    pub fn evicted_watermark(&self) -> u64 {
        self.cache.lock().map_or(0, |cache| cache.evicted_watermark)
    }

    /// Return the number of receipts currently held in the bounded hot cache.
    #[must_use]
    pub fn hot_cache_len(&self) -> usize {
        self.cache.lock().map_or(0, |cache| cache.entries.len())
    }

    /// Read all durable receipts sorted newest-first by `op_seq`, then `op_id`.
    pub fn list_all(&self) -> Result<Vec<ActionReceipt>, HostError> {
        let read_txn = self.db.begin_read().map_err(storage_err)?;
        let receipts = read_txn.open_table(RECEIPTS_TABLE).map_err(storage_err)?;
        let mut out = Vec::new();
        for entry in receipts.iter().map_err(storage_err)? {
            let (_key, val) = entry.map_err(storage_err)?;
            let decoded: ActionReceipt =
                serde_json::from_slice(val.value()).map_err(storage_err)?;
            out.push(decoded);
        }
        out.sort_by(|a, b| b.op_seq.cmp(&a.op_seq).then_with(|| b.op_id.cmp(&a.op_id)));
        Ok(out)
    }

    /// Check `op_id` and atomically persist `Dispatched` before calling the renderer.
    pub fn begin_dispatch(&self, op_id: &str, op_seq: u64) -> Result<DispatchDecision, HostError> {
        if let Ok(cache) = self.cache.lock()
            && let Some(existing) = cache.entries.get(op_id)
        {
            return Ok(DispatchDecision::Existing(existing.clone()));
        }

        let write_txn = self.db.begin_write().map_err(storage_err)?;
        let (decision, watermark_opt) = {
            let mut receipts = write_txn.open_table(RECEIPTS_TABLE).map_err(storage_err)?;
            let meta = write_txn.open_table(META_TABLE).map_err(storage_err)?;
            let stored_watermark = meta
                .get(EVICTED_WATERMARK_KEY)
                .map_err(storage_err)?
                .map_or(0, |guard| guard.value());

            if let Some(raw) = receipts.get(op_id).map_err(storage_err)? {
                let decoded: ActionReceipt =
                    serde_json::from_slice(raw.value()).map_err(storage_err)?;
                (DispatchDecision::Existing(decoded), Some(stored_watermark))
            } else if op_seq > 0 && op_seq <= stored_watermark {
                (
                    DispatchDecision::RejectedExpired {
                        op_seq,
                        watermark: stored_watermark,
                    },
                    Some(stored_watermark),
                )
            } else {
                let pending = ActionReceipt {
                    op_id: op_id.to_owned(),
                    op_seq,
                    status: ActionStatus::Dispatched,
                    reason: None,
                    document_epoch: 0,
                };
                let encoded = serde_json::to_vec(&pending).map_err(storage_err)?;
                receipts
                    .insert(op_id, encoded.as_slice())
                    .map_err(storage_err)?;
                drop(receipts);
                drop(meta);
                (DispatchDecision::Proceed, Some(stored_watermark))
            }
        };

        if matches!(decision, DispatchDecision::Proceed) {
            write_txn.commit().map_err(storage_err)?;
        }

        if let Ok(mut cache) = self.cache.lock() {
            if let Some(wm) = watermark_opt {
                cache.evicted_watermark = cache.evicted_watermark.max(wm);
            }
            match &decision {
                DispatchDecision::Existing(receipt) => cache.insert(receipt.clone()),
                DispatchDecision::Proceed => cache.insert_pending(ActionReceipt {
                    op_id: op_id.to_owned(),
                    op_seq,
                    status: ActionStatus::Dispatched,
                    reason: None,
                    document_epoch: 0,
                }),
                DispatchDecision::RejectedExpired { .. } => {}
            }
        }
        Ok(decision)
    }

    /// Persist a terminal receipt outcome (`Verified`, `Failed`, `Rejected`, or `OutcomeUnknown`).
    ///
    /// Existing non-`Dispatched` rows are write-once and are never overwritten.
    pub fn record_outcome(&self, receipt: ActionReceipt) -> Result<OutcomeWrite, HostError> {
        if receipt.status == ActionStatus::Dispatched {
            return Err(HostError::InvalidParams(format!(
                "record_outcome requires a terminal status for op_id `{}`",
                receipt.op_id
            )));
        }
        let encoded = serde_json::to_vec(&receipt).map_err(storage_err)?;
        let write_txn = self.db.begin_write().map_err(storage_err)?;
        let existing_terminal = {
            let mut receipts = write_txn.open_table(RECEIPTS_TABLE).map_err(storage_err)?;
            let existing =
                if let Some(raw) = receipts.get(receipt.op_id.as_str()).map_err(storage_err)? {
                    let decoded: ActionReceipt =
                        serde_json::from_slice(raw.value()).map_err(storage_err)?;
                    (decoded.status != ActionStatus::Dispatched).then_some(decoded)
                } else {
                    None
                };
            if existing.is_none() {
                receipts
                    .insert(receipt.op_id.as_str(), encoded.as_slice())
                    .map_err(storage_err)?;
            }
            existing
        };

        if let Some(existing) = existing_terminal {
            if let Ok(mut cache) = self.cache.lock() {
                cache.insert(existing.clone());
            }
            return Ok(OutcomeWrite::AlreadyTerminal(existing));
        }

        write_txn.commit().map_err(storage_err)?;
        if let Ok(mut cache) = self.cache.lock() {
            cache.insert(receipt);
        }
        Ok(OutcomeWrite::Applied)
    }

    /// Look up a receipt by `op_id`, checking the hot cache before `redb`.
    pub fn get(&self, op_id: &str) -> Result<Option<ActionReceipt>, HostError> {
        if let Ok(cache) = self.cache.lock()
            && let Some(existing) = cache.entries.get(op_id)
        {
            return Ok(Some(existing.clone()));
        }
        let read_txn = self.db.begin_read().map_err(storage_err)?;
        let receipts = read_txn.open_table(RECEIPTS_TABLE).map_err(storage_err)?;
        let Some(raw) = receipts.get(op_id).map_err(storage_err)? else {
            return Ok(None);
        };
        let decoded: ActionReceipt = serde_json::from_slice(raw.value()).map_err(storage_err)?;
        if let Ok(mut cache) = self.cache.lock() {
            cache.insert_pending(decoded.clone());
        }
        Ok(Some(decoded))
    }

    /// Transition every surviving `Dispatched` receipt to `OutcomeUnknown` on startup.
    ///
    /// Returns the list of recovered `op_id` strings.
    pub fn recover_in_flight(&self) -> Result<Vec<String>, HostError> {
        let write_txn = self.db.begin_write().map_err(storage_err)?;
        let mut transitioned: Vec<ActionReceipt> = Vec::new();
        {
            let mut receipts = write_txn.open_table(RECEIPTS_TABLE).map_err(storage_err)?;
            for entry in receipts.iter().map_err(storage_err)? {
                let (_key, val) = entry.map_err(storage_err)?;
                let mut receipt: ActionReceipt =
                    serde_json::from_slice(val.value()).map_err(storage_err)?;
                if receipt.status == ActionStatus::Dispatched {
                    receipt.status = ActionStatus::OutcomeUnknown;
                    if receipt.reason.is_none() {
                        receipt.reason = Some("recovered in-flight after host restart".to_owned());
                    }
                    transitioned.push(receipt);
                }
            }
            for receipt in &transitioned {
                let encoded = serde_json::to_vec(receipt).map_err(storage_err)?;
                receipts
                    .insert(receipt.op_id.as_str(), encoded.as_slice())
                    .map_err(storage_err)?;
            }
        }
        write_txn.commit().map_err(storage_err)?;

        let mut ids = Vec::with_capacity(transitioned.len());
        if let Ok(mut cache) = self.cache.lock() {
            for receipt in transitioned {
                ids.push(receipt.op_id.clone());
                cache.insert(receipt);
            }
        } else {
            for receipt in transitioned {
                ids.push(receipt.op_id);
            }
        }
        Ok(ids)
    }

    /// Evict durable receipts with `0 < op_seq <= max_op_seq` and advance the watermark.
    ///
    /// Future unknown dispatches with `op_seq <= watermark` return
    /// [`DispatchDecision::RejectedExpired`].
    pub fn prune_through_seq(&self, max_op_seq: u64) -> Result<usize, HostError> {
        let write_txn = self.db.begin_write().map_err(storage_err)?;
        let mut pruned_ids: Vec<String> = Vec::new();
        let next_watermark = {
            let mut receipts = write_txn.open_table(RECEIPTS_TABLE).map_err(storage_err)?;
            let mut meta = write_txn.open_table(META_TABLE).map_err(storage_err)?;
            let current = meta
                .get(EVICTED_WATERMARK_KEY)
                .map_err(storage_err)?
                .map_or(0, |guard| guard.value());
            let next = current.max(max_op_seq);
            for entry in receipts.iter().map_err(storage_err)? {
                let (_key, val) = entry.map_err(storage_err)?;
                let receipt: ActionReceipt =
                    serde_json::from_slice(val.value()).map_err(storage_err)?;
                if receipt.op_seq > 0 && receipt.op_seq <= next {
                    pruned_ids.push(receipt.op_id);
                }
            }
            for op_id in &pruned_ids {
                receipts.remove(op_id.as_str()).map_err(storage_err)?;
            }
            meta.insert(EVICTED_WATERMARK_KEY, next)
                .map_err(storage_err)?;
            next
        };
        write_txn.commit().map_err(storage_err)?;

        if let Ok(mut cache) = self.cache.lock() {
            cache.evicted_watermark = cache.evicted_watermark.max(next_watermark);
            for op_id in &pruned_ids {
                cache.remove(op_id);
            }
        }
        Ok(pruned_ids.len())
    }
}

fn storage_err(err: impl std::fmt::Display) -> HostError {
    HostError::Storage(err.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hot_cache_stays_bounded_while_redb_preserves_older_receipts() -> Result<(), HostError> {
        let ledger = ReceiptLedger::in_memory()?;
        for seq in 1..=(HOT_RECEIPT_CAPACITY as u64 + 5) {
            let op_id = format!("op-{seq}");
            assert_eq!(
                ledger.begin_dispatch(&op_id, seq)?,
                DispatchDecision::Proceed
            );
        }
        assert_eq!(ledger.hot_cache_len(), HOT_RECEIPT_CAPACITY);

        let replay = ledger.begin_dispatch("op-1", 1)?;
        assert!(matches!(replay, DispatchDecision::Existing(r) if r.op_id == "op-1"));
        Ok(())
    }
}
