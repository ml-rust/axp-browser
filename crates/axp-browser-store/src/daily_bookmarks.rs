//! Durable bookmark and bookmark-folder accessors for [`BrowserStore`].

use redb::ReadableTable;

use crate::daily_tables::{
    BOOKMARK_FOLDERS_TABLE, BOOKMARKS_TABLE, StoredBookmark, StoredBookmarkFolder,
};
use crate::error::StoreError;
use crate::store::BrowserStore;

impl BrowserStore {
    /// Atomically insert or update a bookmark record.
    pub fn save_bookmark(&self, bookmark: &StoredBookmark) -> Result<(), StoreError> {
        let payload = serde_json::to_string(bookmark)?;
        let write_txn = self.db.begin_write()?;
        {
            let mut table = write_txn.open_table(BOOKMARKS_TABLE)?;
            table.insert(bookmark.id.as_str(), payload.as_str())?;
        }
        write_txn.commit()?;
        Ok(())
    }

    /// Fetch a bookmark by `id`, returning `Ok(None)` if absent.
    pub fn get_bookmark(&self, id: &str) -> Result<Option<StoredBookmark>, StoreError> {
        let read_txn = self.db.begin_read()?;
        let table = read_txn.open_table(BOOKMARKS_TABLE)?;
        let Some(value) = table.get(id)? else {
            return Ok(None);
        };
        Ok(Some(serde_json::from_str(value.value())?))
    }

    /// Atomically remove a bookmark by `id`, returning the removed record if present.
    pub fn remove_bookmark(&self, id: &str) -> Result<Option<StoredBookmark>, StoreError> {
        let write_txn = self.db.begin_write()?;
        let removed_json = {
            let mut table = write_txn.open_table(BOOKMARKS_TABLE)?;
            table.remove(id)?.map(|v| v.value().to_owned())
        };
        write_txn.commit()?;
        match removed_json {
            Some(raw) => Ok(Some(serde_json::from_str(&raw)?)),
            None => Ok(None),
        }
    }

    /// List all stored bookmarks ordered by `(order, id)`.
    pub fn list_bookmarks(&self) -> Result<Vec<StoredBookmark>, StoreError> {
        let read_txn = self.db.begin_read()?;
        let table = read_txn.open_table(BOOKMARKS_TABLE)?;
        let mut out = Vec::new();
        for entry in table.iter()? {
            let (_key, value) = entry?;
            out.push(serde_json::from_str::<StoredBookmark>(value.value())?);
        }
        out.sort_by(|a, b| a.order.cmp(&b.order).then_with(|| a.id.cmp(&b.id)));
        Ok(out)
    }

    /// Search bookmarks using a case-insensitive substring match on title or URL.
    pub fn search_bookmarks(&self, query: &str) -> Result<Vec<StoredBookmark>, StoreError> {
        let needle = query.to_ascii_lowercase();
        let all = self.list_bookmarks()?;
        if needle.is_empty() {
            return Ok(all);
        }
        Ok(all
            .into_iter()
            .filter(|b| {
                b.title.to_ascii_lowercase().contains(&needle)
                    || b.url.to_ascii_lowercase().contains(&needle)
            })
            .collect())
    }

    /// Atomically insert or update a bookmark folder record.
    pub fn save_bookmark_folder(&self, folder: &StoredBookmarkFolder) -> Result<(), StoreError> {
        let payload = serde_json::to_string(folder)?;
        let write_txn = self.db.begin_write()?;
        {
            let mut table = write_txn.open_table(BOOKMARK_FOLDERS_TABLE)?;
            table.insert(folder.id.as_str(), payload.as_str())?;
        }
        write_txn.commit()?;
        Ok(())
    }

    /// Fetch a bookmark folder by `id`, returning `Ok(None)` if absent.
    pub fn get_bookmark_folder(
        &self,
        id: &str,
    ) -> Result<Option<StoredBookmarkFolder>, StoreError> {
        let read_txn = self.db.begin_read()?;
        let table = read_txn.open_table(BOOKMARK_FOLDERS_TABLE)?;
        let Some(value) = table.get(id)? else {
            return Ok(None);
        };
        Ok(Some(serde_json::from_str(value.value())?))
    }

    /// Atomically remove a bookmark folder by `id`, returning the removed record if present.
    pub fn remove_bookmark_folder(
        &self,
        id: &str,
    ) -> Result<Option<StoredBookmarkFolder>, StoreError> {
        let write_txn = self.db.begin_write()?;
        let removed_json = {
            let mut table = write_txn.open_table(BOOKMARK_FOLDERS_TABLE)?;
            table.remove(id)?.map(|v| v.value().to_owned())
        };
        write_txn.commit()?;
        match removed_json {
            Some(raw) => Ok(Some(serde_json::from_str(&raw)?)),
            None => Ok(None),
        }
    }

    /// List all stored bookmark folders ordered by `(order, id)`.
    pub fn list_bookmark_folders(&self) -> Result<Vec<StoredBookmarkFolder>, StoreError> {
        let read_txn = self.db.begin_read()?;
        let table = read_txn.open_table(BOOKMARK_FOLDERS_TABLE)?;
        let mut out = Vec::new();
        for entry in table.iter()? {
            let (_key, value) = entry?;
            out.push(serde_json::from_str::<StoredBookmarkFolder>(value.value())?);
        }
        out.sort_by(|a, b| a.order.cmp(&b.order).then_with(|| a.id.cmp(&b.id)));
        Ok(out)
    }

    /// Atomically import bookmark folders and bookmarks in a single write transaction.
    pub fn import_bookmarks(
        &self,
        folders: &[StoredBookmarkFolder],
        bookmarks: &[StoredBookmark],
    ) -> Result<(), StoreError> {
        let encoded_folders: Vec<(&str, String)> = folders
            .iter()
            .map(|f| Ok((f.id.as_str(), serde_json::to_string(f)?)))
            .collect::<Result<Vec<_>, StoreError>>()?;
        let encoded_bookmarks: Vec<(&str, String)> = bookmarks
            .iter()
            .map(|b| Ok((b.id.as_str(), serde_json::to_string(b)?)))
            .collect::<Result<Vec<_>, StoreError>>()?;

        let write_txn = self.db.begin_write()?;
        {
            let mut folder_table = write_txn.open_table(BOOKMARK_FOLDERS_TABLE)?;
            for (id, payload) in &encoded_folders {
                folder_table.insert(*id, payload.as_str())?;
            }
            let mut bookmark_table = write_txn.open_table(BOOKMARKS_TABLE)?;
            for (id, payload) in &encoded_bookmarks {
                bookmark_table.insert(*id, payload.as_str())?;
            }
        }
        write_txn.commit()?;
        Ok(())
    }

    /// Export all bookmark folders and bookmarks as a single consistent snapshot.
    pub fn export_bookmarks(
        &self,
    ) -> Result<(Vec<StoredBookmarkFolder>, Vec<StoredBookmark>), StoreError> {
        let read_txn = self.db.begin_read()?;
        let mut folders = Vec::new();
        {
            let table = read_txn.open_table(BOOKMARK_FOLDERS_TABLE)?;
            for entry in table.iter()? {
                let (_key, value) = entry?;
                folders.push(serde_json::from_str::<StoredBookmarkFolder>(value.value())?);
            }
        }
        folders.sort_by(|a, b| a.order.cmp(&b.order).then_with(|| a.id.cmp(&b.id)));
        let mut bookmarks = Vec::new();
        {
            let table = read_txn.open_table(BOOKMARKS_TABLE)?;
            for entry in table.iter()? {
                let (_key, value) = entry?;
                bookmarks.push(serde_json::from_str::<StoredBookmark>(value.value())?);
            }
        }
        bookmarks.sort_by(|a, b| a.order.cmp(&b.order).then_with(|| a.id.cmp(&b.id)));
        Ok((folders, bookmarks))
    }
}
