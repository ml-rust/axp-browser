//! Persistent `redb`-backed download history store with a hard 500-entry FIFO cap.

use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};

use axp_browser_proto::{DownloadProgressEvent, DownloadState};
use redb::{
    Database, ReadableTable, ReadableTableMetadata, TableDefinition, backends::InMemoryBackend,
};
use serde::{Deserialize, Serialize};

use crate::error::HostError;

/// Maximum number of download records retained in persistent storage (FIFO eviction).
pub const MAX_DOWNLOAD_HISTORY_ENTRIES: usize = 500;

const DOWNLOADS_TABLE: TableDefinition<u64, &[u8]> = TableDefinition::new("downloads");
const META_TABLE: TableDefinition<&str, u64> = TableDefinition::new("downloads_meta");
const NEXT_ID_KEY: &str = "next_id";

/// Persisted record for a single browser-managed download.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoredDownload {
    /// Stable monotonic identifier assigned by [`DownloadStore::allocate_id`].
    pub id: u64,
    /// Original download URL requested by the caller.
    pub url: String,
    /// Final resolved URL after HTTP redirects, once known.
    pub final_url: Option<String>,
    /// Display filename for the download.
    pub filename: String,
    /// Destination path for the completed file.
    pub dest_path: String,
    /// Staging `.part` path used while streaming bytes.
    pub part_path: String,
    /// Bytes written to disk so far.
    pub bytes_received: u64,
    /// Expected total byte length, when reported by the server.
    pub total_bytes: Option<u64>,
    /// `ETag` validator captured from the server for `If-Range` resumes.
    pub etag: Option<String>,
    /// `Last-Modified` validator captured from the server for `If-Range` resumes.
    pub last_modified: Option<String>,
    /// Current lifecycle state of the download.
    pub state: DownloadState,
    /// Creation timestamp in Unix epoch milliseconds.
    pub created_at_ms: u64,
    /// Last update timestamp in Unix epoch milliseconds.
    pub updated_at_ms: u64,
}

impl StoredDownload {
    /// Convert this persisted record into a [`DownloadProgressEvent`] snapshot.
    #[must_use]
    pub fn to_progress_event(&self, speed_bps: u64) -> DownloadProgressEvent {
        DownloadProgressEvent {
            id: self.id,
            filename: self.filename.clone(),
            dest_path: self.dest_path.clone(),
            url: self.url.clone(),
            bytes_received: self.bytes_received,
            total_bytes: self.total_bytes,
            speed_bps,
            state: self.state.clone(),
        }
    }

    /// Return `true` if this download is in a terminal state.
    #[must_use]
    pub const fn is_terminal(&self) -> bool {
        matches!(
            self.state,
            DownloadState::Completed | DownloadState::Canceled | DownloadState::Failed { .. }
        )
    }
}

/// Durable `redb`-backed store for download records, capped at [`MAX_DOWNLOAD_HISTORY_ENTRIES`].
pub struct DownloadStore {
    db: Database,
    write_count: AtomicU64,
}

impl DownloadStore {
    /// Open or create a file-backed `redb` download store at `path`.
    pub fn open(path: &Path) -> Result<Self, HostError> {
        let db = Database::create(path).map_err(storage_err)?;
        Self::init(db)
    }

    /// Create an in-memory `redb` download store for tests or ephemeral sessions.
    pub fn in_memory() -> Result<Self, HostError> {
        let db = Database::builder()
            .create_with_backend(InMemoryBackend::new())
            .map_err(storage_err)?;
        Self::init(db)
    }

    fn init(db: Database) -> Result<Self, HostError> {
        let write_txn = db.begin_write().map_err(storage_err)?;
        {
            let _downloads = write_txn.open_table(DOWNLOADS_TABLE).map_err(storage_err)?;
            let _meta = write_txn.open_table(META_TABLE).map_err(storage_err)?;
        }
        write_txn.commit().map_err(storage_err)?;
        Ok(Self {
            db,
            write_count: AtomicU64::new(0),
        })
    }

    /// Allocate the next unique monotonic download identifier.
    pub fn allocate_id(&self) -> Result<u64, HostError> {
        let write_txn = self.db.begin_write().map_err(storage_err)?;
        let next_id = {
            let mut meta = write_txn.open_table(META_TABLE).map_err(storage_err)?;
            let current = meta
                .get(NEXT_ID_KEY)
                .map_err(storage_err)?
                .map_or(0, |guard| guard.value());
            let allocated = current.saturating_add(1);
            meta.insert(NEXT_ID_KEY, allocated).map_err(storage_err)?;
            allocated
        };
        write_txn.commit().map_err(storage_err)?;
        Ok(next_id)
    }

    /// Allocate the next unique monotonic download identifier and insert `record`
    /// in a single `redb` write transaction while enforcing the 500-entry FIFO cap.
    pub fn insert_new(&self, record: &mut StoredDownload) -> Result<u64, HostError> {
        let write_txn = self.db.begin_write().map_err(storage_err)?;
        let allocated = {
            let next = {
                let mut meta = write_txn.open_table(META_TABLE).map_err(storage_err)?;
                let current = meta
                    .get(NEXT_ID_KEY)
                    .map_err(storage_err)?
                    .map_or(0, |guard| guard.value());
                let next = current.saturating_add(1);
                meta.insert(NEXT_ID_KEY, next).map_err(storage_err)?;
                next
            };
            record.id = next;
            let encoded = serde_json::to_vec(record).map_err(storage_err)?;
            let mut table = write_txn.open_table(DOWNLOADS_TABLE).map_err(storage_err)?;
            table
                .insert(next, encoded.as_slice())
                .map_err(storage_err)?;
            evict_excess_entries(&mut table)?;
            next
        };
        write_txn.commit().map_err(storage_err)?;
        self.write_count.fetch_add(1, Ordering::Relaxed);
        Ok(allocated)
    }

    /// Insert or update a download record and enforce the 500-entry FIFO cap.
    pub fn upsert(&self, record: &StoredDownload) -> Result<(), HostError> {
        let encoded = serde_json::to_vec(record).map_err(storage_err)?;
        let write_txn = self.db.begin_write().map_err(storage_err)?;
        {
            let mut table = write_txn.open_table(DOWNLOADS_TABLE).map_err(storage_err)?;
            table
                .insert(record.id, encoded.as_slice())
                .map_err(storage_err)?;
            evict_excess_entries(&mut table)?;
        }
        write_txn.commit().map_err(storage_err)?;
        self.write_count.fetch_add(1, Ordering::Relaxed);
        Ok(())
    }

    /// Fetch a single download record by identifier.
    pub fn get(&self, id: u64) -> Result<Option<StoredDownload>, HostError> {
        let read_txn = self.db.begin_read().map_err(storage_err)?;
        let table = read_txn.open_table(DOWNLOADS_TABLE).map_err(storage_err)?;
        let Some(guard) = table.get(id).map_err(storage_err)? else {
            return Ok(None);
        };
        let record: StoredDownload = serde_json::from_slice(guard.value()).map_err(storage_err)?;
        Ok(Some(record))
    }

    /// Remove a single download record by identifier.
    pub fn remove(&self, id: u64) -> Result<bool, HostError> {
        let write_txn = self.db.begin_write().map_err(storage_err)?;
        let removed = {
            let mut table = write_txn.open_table(DOWNLOADS_TABLE).map_err(storage_err)?;
            table.remove(id).map_err(storage_err)?.is_some()
        };
        write_txn.commit().map_err(storage_err)?;
        Ok(removed)
    }

    /// Remove all records in terminal states (`Completed`, `Canceled`, `Failed`).
    pub fn clear_finished(&self) -> Result<usize, HostError> {
        let write_txn = self.db.begin_write().map_err(storage_err)?;
        let removed_count = {
            let mut table = write_txn.open_table(DOWNLOADS_TABLE).map_err(storage_err)?;
            let mut to_remove = Vec::new();
            for entry in table.iter().map_err(storage_err)? {
                let (key, val) = entry.map_err(storage_err)?;
                let record: StoredDownload =
                    serde_json::from_slice(val.value()).map_err(storage_err)?;
                if record.is_terminal() {
                    to_remove.push(key.value());
                }
            }
            let count = to_remove.len();
            for id in to_remove {
                let _ = table.remove(id).map_err(storage_err)?;
            }
            count
        };
        write_txn.commit().map_err(storage_err)?;
        Ok(removed_count)
    }

    /// List all persisted download records ordered by ascending `id`.
    pub fn list(&self) -> Result<Vec<StoredDownload>, HostError> {
        let read_txn = self.db.begin_read().map_err(storage_err)?;
        let table = read_txn.open_table(DOWNLOADS_TABLE).map_err(storage_err)?;
        let mut records = Vec::new();
        for entry in table.iter().map_err(storage_err)? {
            let (_key, val) = entry.map_err(storage_err)?;
            let record: StoredDownload =
                serde_json::from_slice(val.value()).map_err(storage_err)?;
            records.push(record);
        }
        Ok(records)
    }

    /// Return the total number of `upsert` commits performed by this store handle.
    #[must_use]
    pub fn write_count(&self) -> u64 {
        self.write_count.load(Ordering::Relaxed)
    }
}

fn evict_excess_entries(table: &mut redb::Table<'_, u64, &[u8]>) -> Result<(), HostError> {
    let len = table.len().map_err(storage_err)?;
    let cap = MAX_DOWNLOAD_HISTORY_ENTRIES as u64;
    if len > cap {
        let excess = usize::try_from(len - cap).unwrap_or(usize::MAX);
        let mut evict_ids = Vec::with_capacity(excess);
        for entry in table.iter().map_err(storage_err)?.take(excess) {
            let (key, _val) = entry.map_err(storage_err)?;
            evict_ids.push(key.value());
        }
        for id in evict_ids {
            let _ = table.remove(id).map_err(storage_err)?;
        }
    }
    Ok(())
}

fn storage_err(err: impl std::fmt::Display) -> HostError {
    HostError::Storage(format!("download store error: {err}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_record(id: u64, state: DownloadState) -> StoredDownload {
        StoredDownload {
            id,
            url: format!("https://example.com/file-{id}.bin"),
            final_url: None,
            filename: format!("file-{id}.bin"),
            dest_path: format!("/tmp/file-{id}.bin"),
            part_path: format!("/tmp/file-{id}.bin.part"),
            bytes_received: id * 10,
            total_bytes: Some(id * 20),
            etag: Some(format!("\"etag-{id}\"")),
            last_modified: None,
            state,
            created_at_ms: id,
            updated_at_ms: id,
        }
    }

    #[test]
    fn enforces_500_entry_fifo_cap() {
        let store = DownloadStore::in_memory().expect("store");
        for i in 1..=525_u64 {
            store
                .upsert(&sample_record(i, DownloadState::Completed))
                .expect("upsert");
        }
        let all = store.list().expect("list");
        assert_eq!(all.len(), MAX_DOWNLOAD_HISTORY_ENTRIES);
        assert_eq!(all.first().map(|r| r.id), Some(26));
        assert_eq!(all.last().map(|r| r.id), Some(525));
        assert!(store.get(1).expect("get 1").is_none());
        assert!(store.get(25).expect("get 25").is_none());
        assert!(store.get(26).expect("get 26").is_some());
        assert_eq!(store.write_count(), 525);
    }

    #[test]
    fn clear_finished_keeps_active_entries() {
        let store = DownloadStore::in_memory().expect("store");
        store
            .upsert(&sample_record(1, DownloadState::Completed))
            .expect("upsert 1");
        store
            .upsert(&sample_record(2, DownloadState::InProgress))
            .expect("upsert 2");
        store
            .upsert(&sample_record(3, DownloadState::Paused))
            .expect("upsert 3");
        store
            .upsert(&sample_record(
                4,
                DownloadState::Failed {
                    reason: "boom".to_owned(),
                },
            ))
            .expect("upsert 4");
        store
            .upsert(&sample_record(5, DownloadState::Canceled))
            .expect("upsert 5");

        let removed = store.clear_finished().expect("clear");
        assert_eq!(removed, 3);
        let ids: Vec<u64> = store
            .list()
            .expect("list")
            .into_iter()
            .map(|r| r.id)
            .collect();
        assert_eq!(ids, vec![2, 3]);
    }

    #[test]
    fn insert_new_allocates_id_and_persists_in_one_write() {
        let store = DownloadStore::in_memory().expect("store");
        let mut first = sample_record(0, DownloadState::Queued);
        let id1 = store.insert_new(&mut first).expect("insert 1");
        assert_eq!(id1, 1);
        assert_eq!(first.id, 1);
        assert_eq!(store.write_count(), 1);
        assert_eq!(store.get(1).expect("get 1"), Some(first));

        let mut second = sample_record(0, DownloadState::Queued);
        let id2 = store.insert_new(&mut second).expect("insert 2");
        assert_eq!(id2, 2);
        assert_eq!(second.id, 2);
        assert_eq!(store.write_count(), 2);
    }
}
