//! Durable download record storage and accessors for [`BrowserStore`].

use redb::ReadableTable;
use serde::{Deserialize, Serialize};

use crate::error::StoreError;
use crate::store::BrowserStore;
use crate::tables::DOWNLOADS_TABLE;

/// Durable representation of a browser download entry.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct DownloadRecord {
    /// Stable download identifier.
    pub id: String,
    /// Source URL of the download.
    pub url: String,
    /// Suggested or resolved filename.
    pub filename: String,
    /// Local filesystem destination path.
    pub save_path: String,
    /// Reported MIME type.
    pub mime_type: String,
    /// Current lifecycle status (e.g. `"in_progress"`, `"paused"`, `"completed"`, `"canceled"`, `"failed"`).
    pub status: String,
    /// Number of bytes received so far.
    pub bytes_received: u64,
    /// Expected total byte count, if known.
    pub total_bytes: Option<u64>,
    /// Optional SHA-256 digest hex string.
    pub sha256: Option<String>,
    /// Optional referrer URL.
    pub referrer: Option<String>,
    /// Whether the download was flagged as dangerous or unverified.
    pub dangerous: bool,
    /// Optional safety decision (`"keep"`, `"discard"`).
    pub dangerous_decision: Option<String>,
    /// Unix timestamp in milliseconds when the download was created.
    pub created_at_ms: u64,
    /// Unix timestamp in milliseconds when the download was last updated.
    pub updated_at_ms: u64,
}

impl BrowserStore {
    /// Atomically insert or update a download record.
    pub fn put_download(&self, record: &DownloadRecord) -> Result<(), StoreError> {
        let payload = serde_json::to_string(record)?;
        let write_txn = self.db.begin_write()?;
        {
            let mut table = write_txn.open_table(DOWNLOADS_TABLE)?;
            table.insert(record.id.as_str(), payload.as_str())?;
        }
        write_txn.commit()?;
        Ok(())
    }

    /// Fetch a download record by `id`, returning `Ok(None)` if absent.
    pub fn get_download(&self, id: &str) -> Result<Option<DownloadRecord>, StoreError> {
        let read_txn = self.db.begin_read()?;
        let table = read_txn.open_table(DOWNLOADS_TABLE)?;
        let Some(value) = table.get(id)? else {
            return Ok(None);
        };
        Ok(Some(serde_json::from_str(value.value())?))
    }

    /// List all stored download records ordered by `(created_at_ms, id)`.
    pub fn list_downloads(&self) -> Result<Vec<DownloadRecord>, StoreError> {
        let read_txn = self.db.begin_read()?;
        let table = read_txn.open_table(DOWNLOADS_TABLE)?;
        let mut out = Vec::new();
        for entry in table.iter()? {
            let (_key, value) = entry?;
            out.push(serde_json::from_str::<DownloadRecord>(value.value())?);
        }
        out.sort_by(|a, b| {
            a.created_at_ms
                .cmp(&b.created_at_ms)
                .then_with(|| a.id.cmp(&b.id))
        });
        Ok(out)
    }

    /// Atomically remove a download record by `id`, returning the removed record if present.
    pub fn delete_download(&self, id: &str) -> Result<Option<DownloadRecord>, StoreError> {
        let write_txn = self.db.begin_write()?;
        let removed_json = {
            let mut table = write_txn.open_table(DOWNLOADS_TABLE)?;
            table.remove(id)?.map(|v| v.value().to_owned())
        };
        write_txn.commit()?;
        match removed_json {
            Some(raw) => Ok(Some(serde_json::from_str(&raw)?)),
            None => Ok(None),
        }
    }

    /// Atomically remove all completed download records and return the number removed.
    pub fn clear_completed_downloads(&self) -> Result<usize, StoreError> {
        let write_txn = self.db.begin_write()?;
        let mut to_remove = Vec::new();
        {
            let table = write_txn.open_table(DOWNLOADS_TABLE)?;
            for entry in table.iter()? {
                let (key, value) = entry?;
                let rec: DownloadRecord = serde_json::from_str(value.value())?;
                if rec.status == "completed" {
                    to_remove.push(key.value().to_owned());
                }
            }
        }
        let removed = to_remove.len();
        {
            let mut table = write_txn.open_table(DOWNLOADS_TABLE)?;
            for id in to_remove {
                let _ = table.remove(id.as_str())?;
            }
        }
        write_txn.commit()?;
        Ok(removed)
    }
}
