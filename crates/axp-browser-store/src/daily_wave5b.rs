//! Durable extension, PDF document, and capture recording storage for [`BrowserStore`].

use redb::ReadableTable;
use serde::{Deserialize, Serialize};

use crate::error::StoreError;
use crate::store::BrowserStore;
use crate::tables::{EXTENSIONS_TABLE, PDF_DOCS_TABLE, RECORDINGS_TABLE};

/// Durable installed browser extension record.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ExtensionRecord {
    /// Unique extension identifier.
    pub id: String,
    /// Display name of the extension.
    pub name: String,
    /// Installed semantic version string.
    pub version: String,
    /// Whether the extension is currently enabled.
    pub enabled: bool,
    /// Granted extension permission strings.
    pub permissions: Vec<String>,
    /// Free-form extension configuration JSON value.
    pub config: serde_json::Value,
    /// Unix timestamp in milliseconds when the extension was installed.
    pub installed_at_ms: u64,
}

impl Default for ExtensionRecord {
    fn default() -> Self {
        Self {
            id: String::new(),
            name: String::new(),
            version: String::new(),
            enabled: true,
            permissions: Vec::new(),
            config: serde_json::json!({}),
            installed_at_ms: 0,
        }
    }
}

/// Durable open PDF document state and edits record.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct PdfDocRecord {
    /// Unique PDF document identifier.
    pub id: String,
    /// Source URL or local path for the PDF document.
    pub source: String,
    /// Document title.
    pub title: String,
    /// Total number of pages in the document.
    pub page_count: u32,
    /// Currently selected 1-based page number.
    pub current_page: u32,
    /// Viewer zoom multiplier (for example `1.0` for 100%).
    pub zoom: f64,
    /// Page rotation in degrees (typically `0`, `90`, `180`, or `270`).
    pub rotation: u32,
    /// Ordered list of annotations added to the document.
    pub annotations: Vec<serde_json::Value>,
    /// Filled form field values keyed by field name.
    pub form_fields: serde_json::Value,
    /// Unix timestamp in milliseconds of the last update.
    pub updated_at_ms: u64,
}

impl Default for PdfDocRecord {
    fn default() -> Self {
        Self {
            id: String::new(),
            source: String::new(),
            title: String::new(),
            page_count: 0,
            current_page: 1,
            zoom: 1.0,
            rotation: 0,
            annotations: Vec::new(),
            form_fields: serde_json::json!({}),
            updated_at_ms: 0,
        }
    }
}

/// Durable capture recording session record.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct RecordingRecord {
    /// Unique recording session identifier.
    pub id: String,
    /// Tab identifier being recorded.
    pub tab_id: String,
    /// Recording state (`"recording"`, `"paused"`, or `"stopped"`).
    pub status: String,
    /// Total number of captured frames.
    pub frame_count: u64,
    /// Exported artifact URI, if exported.
    pub artifact_uri: Option<String>,
    /// Unix timestamp in milliseconds when recording started.
    pub started_at_ms: u64,
    /// Unix timestamp in milliseconds of the last update.
    pub updated_at_ms: u64,
}

impl BrowserStore {
    /// Atomically insert or update an extension record.
    pub fn put_extension(&self, record: &ExtensionRecord) -> Result<(), StoreError> {
        let payload = serde_json::to_vec(record)?;
        let write_txn = self.db.begin_write()?;
        {
            let mut table = write_txn.open_table(EXTENSIONS_TABLE)?;
            table.insert(record.id.as_str(), payload.as_slice())?;
        }
        write_txn.commit()?;
        Ok(())
    }

    /// Read an extension record by `id`.
    pub fn get_extension(&self, id: &str) -> Result<Option<ExtensionRecord>, StoreError> {
        let read_txn = self.db.begin_read()?;
        let table = read_txn.open_table(EXTENSIONS_TABLE)?;
        let Some(guard) = table.get(id)? else {
            return Ok(None);
        };
        Ok(Some(serde_json::from_slice(guard.value())?))
    }

    /// List all extension records in ascending `id` order.
    pub fn list_extensions(&self) -> Result<Vec<ExtensionRecord>, StoreError> {
        let read_txn = self.db.begin_read()?;
        let table = read_txn.open_table(EXTENSIONS_TABLE)?;
        let mut out = Vec::new();
        for entry in table.iter()? {
            let (_, value) = entry?;
            out.push(serde_json::from_slice(value.value())?);
        }
        Ok(out)
    }

    /// Atomically delete an extension record by `id`.
    ///
    /// Returns `true` if a record existed and was removed.
    pub fn delete_extension(&self, id: &str) -> Result<bool, StoreError> {
        let write_txn = self.db.begin_write()?;
        let removed = {
            let mut table = write_txn.open_table(EXTENSIONS_TABLE)?;
            table.remove(id)?.is_some()
        };
        write_txn.commit()?;
        Ok(removed)
    }

    /// Atomically insert or update a PDF document record.
    pub fn put_pdf_doc(&self, record: &PdfDocRecord) -> Result<(), StoreError> {
        let payload = serde_json::to_vec(record)?;
        let write_txn = self.db.begin_write()?;
        {
            let mut table = write_txn.open_table(PDF_DOCS_TABLE)?;
            table.insert(record.id.as_str(), payload.as_slice())?;
        }
        write_txn.commit()?;
        Ok(())
    }

    /// Read a PDF document record by `id`.
    pub fn get_pdf_doc(&self, id: &str) -> Result<Option<PdfDocRecord>, StoreError> {
        let read_txn = self.db.begin_read()?;
        let table = read_txn.open_table(PDF_DOCS_TABLE)?;
        let Some(guard) = table.get(id)? else {
            return Ok(None);
        };
        Ok(Some(serde_json::from_slice(guard.value())?))
    }

    /// List all PDF document records in ascending `id` order.
    pub fn list_pdf_docs(&self) -> Result<Vec<PdfDocRecord>, StoreError> {
        let read_txn = self.db.begin_read()?;
        let table = read_txn.open_table(PDF_DOCS_TABLE)?;
        let mut out = Vec::new();
        for entry in table.iter()? {
            let (_, value) = entry?;
            out.push(serde_json::from_slice(value.value())?);
        }
        Ok(out)
    }

    /// Atomically delete a PDF document record by `id`.
    ///
    /// Returns `true` if a record existed and was removed.
    pub fn delete_pdf_doc(&self, id: &str) -> Result<bool, StoreError> {
        let write_txn = self.db.begin_write()?;
        let removed = {
            let mut table = write_txn.open_table(PDF_DOCS_TABLE)?;
            table.remove(id)?.is_some()
        };
        write_txn.commit()?;
        Ok(removed)
    }

    /// Atomically insert or update a capture recording record.
    pub fn put_recording(&self, record: &RecordingRecord) -> Result<(), StoreError> {
        let payload = serde_json::to_vec(record)?;
        let write_txn = self.db.begin_write()?;
        {
            let mut table = write_txn.open_table(RECORDINGS_TABLE)?;
            table.insert(record.id.as_str(), payload.as_slice())?;
        }
        write_txn.commit()?;
        Ok(())
    }

    /// Read a capture recording record by `id`.
    pub fn get_recording(&self, id: &str) -> Result<Option<RecordingRecord>, StoreError> {
        let read_txn = self.db.begin_read()?;
        let table = read_txn.open_table(RECORDINGS_TABLE)?;
        let Some(guard) = table.get(id)? else {
            return Ok(None);
        };
        Ok(Some(serde_json::from_slice(guard.value())?))
    }

    /// List all capture recording records in ascending `id` order.
    pub fn list_recordings(&self) -> Result<Vec<RecordingRecord>, StoreError> {
        let read_txn = self.db.begin_read()?;
        let table = read_txn.open_table(RECORDINGS_TABLE)?;
        let mut out = Vec::new();
        for entry in table.iter()? {
            let (_, value) = entry?;
            out.push(serde_json::from_slice(value.value())?);
        }
        Ok(out)
    }

    /// Atomically delete a capture recording record by `id`.
    ///
    /// Returns `true` if a record existed and was removed.
    pub fn delete_recording(&self, id: &str) -> Result<bool, StoreError> {
        let write_txn = self.db.begin_write()?;
        let removed = {
            let mut table = write_txn.open_table(RECORDINGS_TABLE)?;
            table.remove(id)?.is_some()
        };
        write_txn.commit()?;
        Ok(removed)
    }
}
