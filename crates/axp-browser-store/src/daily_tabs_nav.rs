//! Durable tab metadata, closed-tab, search-engine, and find-bar storage for [`BrowserStore`].

use redb::ReadableTable;
use serde::{Deserialize, Serialize};

use crate::error::StoreError;
use crate::store::BrowserStore;
use crate::tables::{CLOSED_TABS_TABLE, FIND_BAR_TABLE, SEARCH_ENGINES_TABLE, TAB_META_TABLE};

/// Durable metadata for an open browser tab.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct TabMetaRecord {
    /// Stable tab identifier.
    pub tab_id: u64,
    /// Owning window identifier.
    pub window_id: String,
    /// Last committed URL.
    pub url: String,
    /// Current document title.
    pub title: String,
    /// Whether the tab is pinned.
    pub pinned: bool,
    /// Whether audio output is muted.
    pub muted: bool,
    /// Whether the tab is currently emitting audio.
    pub audible: bool,
    /// Whether the tab's renderer state has been discarded.
    pub discarded: bool,
    /// Current zoom level as a percentage (100 = default).
    pub zoom_pct: u32,
    /// Position index within the owning window's tab strip.
    pub order_index: u32,
    /// Whether the tab is currently active.
    pub active: bool,
    /// Unix timestamp in milliseconds of the last update.
    pub updated_at_ms: u64,
}

/// Durable record of a recently closed tab eligible for restoration.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ClosedTabRecord {
    /// Unique closed-tab entry identifier.
    pub id: String,
    /// Original tab identifier before closing.
    pub tab_id: u64,
    /// Window identifier the tab belonged to when closed.
    pub window_id: String,
    /// Last committed URL before closing.
    pub url: String,
    /// Document title before closing.
    pub title: String,
    /// Unix timestamp in milliseconds when the tab was closed.
    pub closed_at_ms: u64,
}

/// Durable configuration for a custom or built-in search engine.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SearchEngineRecord {
    /// Stable search engine identifier.
    pub id: String,
    /// Human-readable engine name.
    pub name: String,
    /// Omnibox keyword shortcut.
    pub keyword: String,
    /// URL template containing the query placeholder.
    pub url_template: String,
    /// Whether this engine is the default for omnibox searches.
    pub is_default: bool,
}

/// Durable state for a tab's interactive in-page find bar.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct FindBarStateRecord {
    /// Tab identifier owning this find bar state.
    pub tab_id: u64,
    /// Whether the find bar is currently open.
    pub open: bool,
    /// Current search query string.
    pub query: String,
    /// Whether matching is case-sensitive.
    pub match_case: bool,
    /// Whether matching is restricted to whole words.
    pub whole_word: bool,
    /// Total number of matches for the current query.
    pub match_count: usize,
    /// Zero-based index of the active match.
    pub active_index: usize,
}

impl BrowserStore {
    /// Atomically insert or update a tab metadata record.
    pub fn put_tab_meta(&self, record: &TabMetaRecord) -> Result<(), StoreError> {
        let key = record.tab_id.to_string();
        let payload = serde_json::to_string(record)?;
        let write_txn = self.db.begin_write()?;
        {
            let mut table = write_txn.open_table(TAB_META_TABLE)?;
            table.insert(key.as_str(), payload.as_str())?;
        }
        write_txn.commit()?;
        Ok(())
    }

    /// Fetch a tab metadata record by `tab_id`, returning `Ok(None)` if absent.
    pub fn get_tab_meta(&self, tab_id: u64) -> Result<Option<TabMetaRecord>, StoreError> {
        let key = tab_id.to_string();
        let read_txn = self.db.begin_read()?;
        let table = read_txn.open_table(TAB_META_TABLE)?;
        let Some(value) = table.get(key.as_str())? else {
            return Ok(None);
        };
        Ok(Some(serde_json::from_str(value.value())?))
    }

    /// List all stored tab metadata records ordered by `(window_id, order_index, tab_id)`.
    pub fn list_tab_meta(&self) -> Result<Vec<TabMetaRecord>, StoreError> {
        let read_txn = self.db.begin_read()?;
        let table = read_txn.open_table(TAB_META_TABLE)?;
        let mut records = Vec::new();
        for entry in table.iter()? {
            let (_, value) = entry?;
            records.push(serde_json::from_str::<TabMetaRecord>(value.value())?);
        }
        records.sort_by(|a, b| {
            a.window_id
                .cmp(&b.window_id)
                .then(a.order_index.cmp(&b.order_index))
                .then(a.tab_id.cmp(&b.tab_id))
        });
        Ok(records)
    }

    /// Atomically remove a tab metadata record by `tab_id`, returning it if present.
    pub fn delete_tab_meta(&self, tab_id: u64) -> Result<Option<TabMetaRecord>, StoreError> {
        let key = tab_id.to_string();
        let write_txn = self.db.begin_write()?;
        let removed = {
            let mut table = write_txn.open_table(TAB_META_TABLE)?;
            table
                .remove(key.as_str())?
                .map(|v| serde_json::from_str::<TabMetaRecord>(v.value()))
                .transpose()?
        };
        write_txn.commit()?;
        Ok(removed)
    }

    /// Atomically insert or update a closed-tab record.
    pub fn put_closed_tab(&self, record: &ClosedTabRecord) -> Result<(), StoreError> {
        let payload = serde_json::to_string(record)?;
        let write_txn = self.db.begin_write()?;
        {
            let mut table = write_txn.open_table(CLOSED_TABS_TABLE)?;
            table.insert(record.id.as_str(), payload.as_str())?;
        }
        write_txn.commit()?;
        Ok(())
    }

    /// List all closed-tab records ordered by most recent `closed_at_ms` first.
    pub fn list_closed_tabs(&self) -> Result<Vec<ClosedTabRecord>, StoreError> {
        let read_txn = self.db.begin_read()?;
        let table = read_txn.open_table(CLOSED_TABS_TABLE)?;
        let mut records = Vec::new();
        for entry in table.iter()? {
            let (_, value) = entry?;
            records.push(serde_json::from_str::<ClosedTabRecord>(value.value())?);
        }
        records.sort_by(|a, b| b.closed_at_ms.cmp(&a.closed_at_ms).then(a.id.cmp(&b.id)));
        Ok(records)
    }

    /// Atomically remove and return the most recently closed tab record, if any.
    pub fn take_latest_closed_tab(&self) -> Result<Option<ClosedTabRecord>, StoreError> {
        let write_txn = self.db.begin_write()?;
        let removed = {
            let mut table = write_txn.open_table(CLOSED_TABS_TABLE)?;
            let mut best: Option<(String, u64)> = None;
            for entry in table.iter()? {
                let (key, value) = entry?;
                let record: ClosedTabRecord = serde_json::from_str(value.value())?;
                if best
                    .as_ref()
                    .is_none_or(|(_, best_ts)| record.closed_at_ms > *best_ts)
                {
                    best = Some((key.value().to_owned(), record.closed_at_ms));
                }
            }
            if let Some((best_key, _)) = best {
                table
                    .remove(best_key.as_str())?
                    .map(|v| serde_json::from_str::<ClosedTabRecord>(v.value()))
                    .transpose()?
            } else {
                None
            }
        };
        write_txn.commit()?;
        Ok(removed)
    }

    /// Atomically insert or update a search engine record.
    pub fn put_search_engine(&self, record: &SearchEngineRecord) -> Result<(), StoreError> {
        let payload = serde_json::to_string(record)?;
        let write_txn = self.db.begin_write()?;
        {
            let mut table = write_txn.open_table(SEARCH_ENGINES_TABLE)?;
            table.insert(record.id.as_str(), payload.as_str())?;
        }
        write_txn.commit()?;
        Ok(())
    }

    /// Fetch a search engine record by `id`, returning `Ok(None)` if absent.
    pub fn get_search_engine(&self, id: &str) -> Result<Option<SearchEngineRecord>, StoreError> {
        let read_txn = self.db.begin_read()?;
        let table = read_txn.open_table(SEARCH_ENGINES_TABLE)?;
        let Some(value) = table.get(id)? else {
            return Ok(None);
        };
        Ok(Some(serde_json::from_str(value.value())?))
    }

    /// List all stored search engine records in ascending `id` order.
    pub fn list_search_engines(&self) -> Result<Vec<SearchEngineRecord>, StoreError> {
        let read_txn = self.db.begin_read()?;
        let table = read_txn.open_table(SEARCH_ENGINES_TABLE)?;
        let mut records = Vec::new();
        for entry in table.iter()? {
            let (_, value) = entry?;
            records.push(serde_json::from_str::<SearchEngineRecord>(value.value())?);
        }
        Ok(records)
    }

    /// Atomically remove a search engine record by `id`, returning it if present.
    pub fn delete_search_engine(&self, id: &str) -> Result<Option<SearchEngineRecord>, StoreError> {
        let write_txn = self.db.begin_write()?;
        let removed = {
            let mut table = write_txn.open_table(SEARCH_ENGINES_TABLE)?;
            table
                .remove(id)?
                .map(|v| serde_json::from_str::<SearchEngineRecord>(v.value()))
                .transpose()?
        };
        write_txn.commit()?;
        Ok(removed)
    }

    /// Atomically insert or update a tab's find-bar state record.
    pub fn put_find_bar(&self, record: &FindBarStateRecord) -> Result<(), StoreError> {
        let key = record.tab_id.to_string();
        let payload = serde_json::to_string(record)?;
        let write_txn = self.db.begin_write()?;
        {
            let mut table = write_txn.open_table(FIND_BAR_TABLE)?;
            table.insert(key.as_str(), payload.as_str())?;
        }
        write_txn.commit()?;
        Ok(())
    }

    /// Fetch a tab's find-bar state record by `tab_id`, returning `Ok(None)` if absent.
    pub fn get_find_bar(&self, tab_id: u64) -> Result<Option<FindBarStateRecord>, StoreError> {
        let key = tab_id.to_string();
        let read_txn = self.db.begin_read()?;
        let table = read_txn.open_table(FIND_BAR_TABLE)?;
        let Some(value) = table.get(key.as_str())? else {
            return Ok(None);
        };
        Ok(Some(serde_json::from_str(value.value())?))
    }

    /// Atomically remove a tab's find-bar state record by `tab_id`, returning it if present.
    pub fn delete_find_bar(&self, tab_id: u64) -> Result<Option<FindBarStateRecord>, StoreError> {
        let key = tab_id.to_string();
        let write_txn = self.db.begin_write()?;
        let removed = {
            let mut table = write_txn.open_table(FIND_BAR_TABLE)?;
            table
                .remove(key.as_str())?
                .map(|v| serde_json::from_str::<FindBarStateRecord>(v.value()))
                .transpose()?
        };
        write_txn.commit()?;
        Ok(removed)
    }
}
