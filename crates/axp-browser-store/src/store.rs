//! Atomic single-writer [`BrowserStore`] backed by `redb`.

use std::path::Path;

use redb::{Database, ReadableTable, backends::InMemoryBackend};

use crate::daily_tables::{
    BOOKMARK_FOLDERS_TABLE, BOOKMARKS_TABLE, CLOSED_HISTORY_TABLE, HISTORY_TABLE, SETTINGS_TABLE,
    TAB_GROUPS_TABLE, WORKSPACES_TABLE,
};
use crate::error::StoreError;
use crate::tables::{
    ADDRESSES_TABLE, AUTH_CONTAINERS_TABLE, CLIPBOARD_TABLE, CLOSED_TABS_TABLE,
    CLOSED_WINDOWS_TABLE, COOKIES_TABLE, CREDENTIALS_META_TABLE, DEVTOOLS_BREAKPOINTS_TABLE,
    DEVTOOLS_NET_RULES_TABLE, DEVTOOLS_SESSIONS_TABLE, DIALOGS_TABLE, DOWNLOADS_TABLE,
    EXTENSIONS_TABLE, FIND_BAR_TABLE, FRAMES_STATE_TABLE, INTERACTION_STATE_TABLE,
    MEDIA_STATE_TABLE, PASSKEYS_TABLE, PDF_DOCS_TABLE, PERMISSIONS_TABLE, PRIVACY_CONFIG_TABLE,
    PROFILES_TABLE, PROMPTS_TABLE, READING_LIST_TABLE, RECORDINGS_TABLE, SEARCH_ENGINES_TABLE,
    SESSIONS_TABLE, StoredTabRecord, TAB_META_TABLE, TABS_TABLE, UNDO_TABLE, UndoEntry,
    WINDOWS_TABLE,
};

/// Durable `redb`-backed store for sessions, tabs, and single-use undo entries.
#[derive(Debug)]
pub struct BrowserStore {
    pub(crate) db: Database,
}

impl BrowserStore {
    /// Open or create a persistent store at `path` and initialize all tables.
    pub fn open(path: impl AsRef<Path>) -> Result<Self, StoreError> {
        let path = path.as_ref();
        if let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
        {
            std::fs::create_dir_all(parent)?;
        }
        let db = Database::create(path)?;
        let store = Self { db };
        store.init_tables()?;
        Ok(store)
    }

    /// Create an ephemeral in-memory store for tests and non-durable sessions.
    pub fn in_memory() -> Result<Self, StoreError> {
        let db = Database::builder().create_with_backend(InMemoryBackend::new())?;
        let store = Self { db };
        store.init_tables()?;
        Ok(store)
    }

    fn init_tables(&self) -> Result<(), StoreError> {
        let write_txn = self.db.begin_write()?;
        let _ = write_txn.open_table(SESSIONS_TABLE)?;
        let _ = write_txn.open_table(TABS_TABLE)?;
        let _ = write_txn.open_table(UNDO_TABLE)?;
        let _ = write_txn.open_table(BOOKMARKS_TABLE)?;
        let _ = write_txn.open_table(BOOKMARK_FOLDERS_TABLE)?;
        let _ = write_txn.open_table(HISTORY_TABLE)?;
        let _ = write_txn.open_table(CLOSED_HISTORY_TABLE)?;
        let _ = write_txn.open_table(TAB_GROUPS_TABLE)?;
        let _ = write_txn.open_table(WORKSPACES_TABLE)?;
        let _ = write_txn.open_table(SETTINGS_TABLE)?;
        let _ = write_txn.open_table(DOWNLOADS_TABLE)?;
        let _ = write_txn.open_table(PROFILES_TABLE)?;
        let _ = write_txn.open_table(WINDOWS_TABLE)?;
        let _ = write_txn.open_table(CLOSED_WINDOWS_TABLE)?;
        let _ = write_txn.open_table(TAB_META_TABLE)?;
        let _ = write_txn.open_table(CLOSED_TABS_TABLE)?;
        let _ = write_txn.open_table(SEARCH_ENGINES_TABLE)?;
        let _ = write_txn.open_table(FIND_BAR_TABLE)?;
        let _ = write_txn.open_table(DEVTOOLS_SESSIONS_TABLE)?;
        let _ = write_txn.open_table(DEVTOOLS_BREAKPOINTS_TABLE)?;
        let _ = write_txn.open_table(DEVTOOLS_NET_RULES_TABLE)?;
        let _ = write_txn.open_table(CLIPBOARD_TABLE)?;
        let _ = write_txn.open_table(DIALOGS_TABLE)?;
        let _ = write_txn.open_table(INTERACTION_STATE_TABLE)?;
        let _ = write_txn.open_table(MEDIA_STATE_TABLE)?;
        let _ = write_txn.open_table(READING_LIST_TABLE)?;
        let _ = write_txn.open_table(FRAMES_STATE_TABLE)?;
        let _ = write_txn.open_table(PRIVACY_CONFIG_TABLE)?;
        let _ = write_txn.open_table(COOKIES_TABLE)?;
        let _ = write_txn.open_table(AUTH_CONTAINERS_TABLE)?;
        let _ = write_txn.open_table(PASSKEYS_TABLE)?;
        let _ = write_txn.open_table(CREDENTIALS_META_TABLE)?;
        let _ = write_txn.open_table(ADDRESSES_TABLE)?;
        let _ = write_txn.open_table(PROMPTS_TABLE)?;
        let _ = write_txn.open_table(PERMISSIONS_TABLE)?;
        let _ = write_txn.open_table(EXTENSIONS_TABLE)?;
        let _ = write_txn.open_table(PDF_DOCS_TABLE)?;
        let _ = write_txn.open_table(RECORDINGS_TABLE)?;
        write_txn.commit()?;
        Ok(())
    }

    /// Atomically insert or update a tab record.
    pub fn save_tab(&self, tab: &StoredTabRecord) -> Result<(), StoreError> {
        let payload = serde_json::to_string(tab)?;
        let write_txn = self.db.begin_write()?;
        {
            let mut table = write_txn.open_table(TABS_TABLE)?;
            table.insert(tab.tab_id, payload.as_str())?;
        }
        write_txn.commit()?;
        Ok(())
    }

    /// Atomically remove a tab record by `tab_id`.
    pub fn remove_tab(&self, tab_id: u64) -> Result<(), StoreError> {
        let write_txn = self.db.begin_write()?;
        {
            let mut table = write_txn.open_table(TABS_TABLE)?;
            let _ = table.remove(tab_id)?;
        }
        write_txn.commit()?;
        Ok(())
    }

    /// List all stored tab records in ascending `tab_id` order.
    pub fn list_tabs(&self) -> Result<Vec<StoredTabRecord>, StoreError> {
        let read_txn = self.db.begin_read()?;
        let table = read_txn.open_table(TABS_TABLE)?;
        let mut out = Vec::new();
        for entry in table.iter()? {
            let (_key, value) = entry?;
            let record: StoredTabRecord = serde_json::from_str(value.value())?;
            out.push(record);
        }
        Ok(out)
    }

    /// Atomically record an [`UndoEntry`] keyed by its `undo_token`.
    pub fn push_undo(&self, entry: &UndoEntry) -> Result<(), StoreError> {
        let payload = serde_json::to_string(entry)?;
        let write_txn = self.db.begin_write()?;
        {
            let mut table = write_txn.open_table(UNDO_TABLE)?;
            table.insert(entry.undo_token.as_str(), payload.as_str())?;
        }
        write_txn.commit()?;
        Ok(())
    }

    /// Read the [`UndoEntry`] for `undo_token` without consuming it.
    ///
    /// Returns `Ok(None)` if the token does not exist or has already been consumed.
    pub fn peek_undo(&self, undo_token: &str) -> Result<Option<UndoEntry>, StoreError> {
        let read_txn = self.db.begin_read()?;
        let table = read_txn.open_table(UNDO_TABLE)?;
        let Some(value) = table.get(undo_token)? else {
            return Ok(None);
        };
        Ok(Some(serde_json::from_str(value.value())?))
    }

    /// Atomically read and remove the [`UndoEntry`] for `undo_token`.
    ///
    /// Returns `Ok(None)` if the token does not exist or has already been consumed.
    pub fn take_undo(&self, undo_token: &str) -> Result<Option<UndoEntry>, StoreError> {
        let write_txn = self.db.begin_write()?;
        let removed_json = {
            let mut table = write_txn.open_table(UNDO_TABLE)?;
            table.remove(undo_token)?.map(|v| v.value().to_owned())
        };
        write_txn.commit()?;
        match removed_json {
            Some(raw) => Ok(Some(serde_json::from_str(&raw)?)),
            None => Ok(None),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::{SystemTime, UNIX_EPOCH};

    use super::*;

    fn temp_db_path(label: &str) -> std::path::PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        std::env::temp_dir().join(format!(
            "axp-browser-store-{label}-{}-{nanos}.redb",
            std::process::id()
        ))
    }

    #[test]
    fn reopen_persists_tabs_and_undo() -> Result<(), StoreError> {
        let path = temp_db_path("reopen");
        let tab = StoredTabRecord {
            tab_id: 7,
            url: "https://example.test/page".to_owned(),
            profile_id: "default".to_owned(),
            mutation_seq: 3,
        };
        let undo = UndoEntry {
            undo_token: "undo-7".to_owned(),
            tab_id: 7,
            kind: "navigate".to_owned(),
            previous_url: Some("https://example.test/start".to_owned()),
            created_at_millis: 1_700_000_000_000,
        };
        {
            let store = BrowserStore::open(&path)?;
            store.save_tab(&tab)?;
            store.push_undo(&undo)?;
        }
        {
            let store = BrowserStore::open(&path)?;
            assert_eq!(store.list_tabs()?, vec![tab]);
            assert_eq!(store.take_undo("undo-7")?, Some(undo));
            assert_eq!(store.take_undo("undo-7")?, None);
        }
        let _ = std::fs::remove_file(&path);
        Ok(())
    }

    #[test]
    fn take_undo_is_single_use_and_remove_tab_deletes() -> Result<(), StoreError> {
        let store = BrowserStore::in_memory()?;
        store.save_tab(&StoredTabRecord {
            tab_id: 1,
            url: "https://example.test/".to_owned(),
            profile_id: "default".to_owned(),
            mutation_seq: 1,
        })?;
        assert_eq!(store.list_tabs()?.len(), 1);
        store.remove_tab(1)?;
        assert!(store.list_tabs()?.is_empty());

        let entry = UndoEntry {
            undo_token: "tok-once".to_owned(),
            tab_id: 1,
            kind: "open".to_owned(),
            previous_url: None,
            created_at_millis: 42,
        };
        store.push_undo(&entry)?;
        assert_eq!(store.take_undo("tok-once")?, Some(entry));
        assert_eq!(store.take_undo("tok-once")?, None);
        Ok(())
    }
}
