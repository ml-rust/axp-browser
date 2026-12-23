//! Durable browsing-history and closed-history accessors for [`BrowserStore`].

use redb::ReadableTable;

use crate::daily_tables::{CLOSED_HISTORY_TABLE, HISTORY_TABLE, StoredHistoryEntry};
use crate::error::StoreError;
use crate::store::BrowserStore;

impl BrowserStore {
    /// Atomically insert or update a browsing history entry.
    pub fn append_history(&self, entry: &StoredHistoryEntry) -> Result<(), StoreError> {
        let payload = serde_json::to_string(entry)?;
        let write_txn = self.db.begin_write()?;
        {
            let mut table = write_txn.open_table(HISTORY_TABLE)?;
            table.insert(entry.id, payload.as_str())?;
        }
        write_txn.commit()?;
        Ok(())
    }

    /// Fetch a history entry by `id`, returning `Ok(None)` if absent.
    pub fn get_history(&self, id: u64) -> Result<Option<StoredHistoryEntry>, StoreError> {
        let read_txn = self.db.begin_read()?;
        let table = read_txn.open_table(HISTORY_TABLE)?;
        let Some(value) = table.get(id)? else {
            return Ok(None);
        };
        Ok(Some(serde_json::from_str(value.value())?))
    }

    /// List history entries ordered by most recent `visited_at_millis` first.
    pub fn list_history(
        &self,
        limit: Option<usize>,
    ) -> Result<Vec<StoredHistoryEntry>, StoreError> {
        let read_txn = self.db.begin_read()?;
        let table = read_txn.open_table(HISTORY_TABLE)?;
        let mut out = Vec::new();
        for entry in table.iter()? {
            let (_key, value) = entry?;
            out.push(serde_json::from_str::<StoredHistoryEntry>(value.value())?);
        }
        out.sort_by(|a, b| {
            b.visited_at_millis
                .cmp(&a.visited_at_millis)
                .then_with(|| b.id.cmp(&a.id))
        });
        if let Some(max) = limit {
            out.truncate(max);
        }
        Ok(out)
    }

    /// Search history entries using a case-insensitive substring match on title or URL.
    pub fn search_history(
        &self,
        query: &str,
        limit: Option<usize>,
    ) -> Result<Vec<StoredHistoryEntry>, StoreError> {
        let needle = query.to_ascii_lowercase();
        let all = self.list_history(None)?;
        let mut matched: Vec<StoredHistoryEntry> = if needle.is_empty() {
            all
        } else {
            all.into_iter()
                .filter(|e| {
                    e.title.to_ascii_lowercase().contains(&needle)
                        || e.url.to_ascii_lowercase().contains(&needle)
                })
                .collect()
        };
        if let Some(max) = limit {
            matched.truncate(max);
        }
        Ok(matched)
    }

    /// Record a closed history entry eligible for subsequent restore.
    pub fn record_closed_history(&self, entry: &StoredHistoryEntry) -> Result<(), StoreError> {
        let mut closed = entry.clone();
        closed.closed = true;
        let payload = serde_json::to_string(&closed)?;
        let write_txn = self.db.begin_write()?;
        {
            let mut table = write_txn.open_table(CLOSED_HISTORY_TABLE)?;
            table.insert(closed.id, payload.as_str())?;
        }
        write_txn.commit()?;
        Ok(())
    }

    /// Atomically pop the most recently closed history entry for restore.
    ///
    /// Returns `Ok(None)` if no closed entries are stored.
    pub fn take_closed_history(&self) -> Result<Option<StoredHistoryEntry>, StoreError> {
        let write_txn = self.db.begin_write()?;
        let popped = {
            let mut table = write_txn.open_table(CLOSED_HISTORY_TABLE)?;
            let last_key = table
                .iter()?
                .next_back()
                .transpose()?
                .map(|(k, _)| k.value());
            match last_key {
                Some(key) => table.remove(key)?.map(|v| v.value().to_owned()),
                None => None,
            }
        };
        write_txn.commit()?;
        match popped {
            Some(raw) => Ok(Some(serde_json::from_str(&raw)?)),
            None => Ok(None),
        }
    }

    /// Atomically delete a history entry by `id`, returning the removed entry if present.
    pub fn delete_history_entry(&self, id: u64) -> Result<Option<StoredHistoryEntry>, StoreError> {
        let write_txn = self.db.begin_write()?;
        let removed_json = {
            let mut table = write_txn.open_table(HISTORY_TABLE)?;
            table.remove(id)?.map(|v| v.value().to_owned())
        };
        write_txn.commit()?;
        match removed_json {
            Some(raw) => Ok(Some(serde_json::from_str(&raw)?)),
            None => Ok(None),
        }
    }

    /// Atomically clear all history and closed-history entries.
    pub fn clear_history(&self) -> Result<(), StoreError> {
        let write_txn = self.db.begin_write()?;
        {
            let mut history = write_txn.open_table(HISTORY_TABLE)?;
            let keys: Vec<u64> = history
                .iter()?
                .map(|r| r.map(|(k, _)| k.value()))
                .collect::<Result<Vec<_>, _>>()?;
            for key in keys {
                let _ = history.remove(key)?;
            }

            let mut closed = write_txn.open_table(CLOSED_HISTORY_TABLE)?;
            let closed_keys: Vec<u64> = closed
                .iter()?
                .map(|r| r.map(|(k, _)| k.value()))
                .collect::<Result<Vec<_>, _>>()?;
            for key in closed_keys {
                let _ = closed.remove(key)?;
            }
        }
        write_txn.commit()?;
        Ok(())
    }
}
