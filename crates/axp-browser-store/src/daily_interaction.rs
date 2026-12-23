//! Durable clipboard, dialog, and interaction-state storage for [`BrowserStore`].

use redb::ReadableTable;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::error::StoreError;
use crate::store::BrowserStore;
use crate::tables::{CLIPBOARD_TABLE, DIALOGS_TABLE, INTERACTION_STATE_TABLE};

/// Durable clipboard snapshot record.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ClipboardRecord {
    /// Clipboard slot identifier (for example `"default"`).
    pub id: String,
    /// Plain-text clipboard payload, if present.
    pub text: Option<String>,
    /// HTML markup clipboard payload, if present.
    pub html: Option<String>,
    /// MIME type of the clipboard image payload, if present.
    pub image_mime: Option<String>,
    /// Byte length of the clipboard image payload.
    pub image_bytes_len: usize,
    /// File paths stored in the clipboard.
    pub files: Vec<String>,
    /// Advertised MIME format names.
    pub formats: Vec<String>,
    /// Unix timestamp in milliseconds of the last update.
    pub updated_at_ms: u64,
}

/// Durable browser dialog state record for a tab.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct DialogRecord {
    /// Tab identifier owning this dialog state.
    pub tab_id: u64,
    /// Whether a dialog is currently open.
    pub open: bool,
    /// Dialog kind (`"alert"`, `"confirm"`, `"prompt"`, etc.).
    pub kind: String,
    /// Dialog message text.
    pub message: String,
    /// Default prompt input text, if any.
    pub default_prompt: Option<String>,
    /// Last action applied to the dialog (`"accept"`, `"cancel"`, etc.).
    pub last_action: Option<String>,
    /// Last prompt response text submitted, if any.
    pub last_response: Option<String>,
    /// Unix timestamp in milliseconds of the last update.
    pub updated_at_ms: u64,
}

/// Durable per-tab interaction state record.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct InteractionStateRecord {
    /// Tab identifier owning this interaction state.
    pub tab_id: u64,
    /// Currently focused target identifier or selector, if any.
    pub focused_target: Option<String>,
    /// Currently selected text on the page.
    pub selection_text: String,
    /// Whether the context menu is currently open.
    pub context_menu_open: bool,
    /// Items currently exposed in the context menu.
    pub context_menu_items: Vec<String>,
    /// Whether an IME composition session is active.
    pub ime_active: bool,
    /// Current IME preedit or committed text.
    pub ime_text: String,
    /// Serialized form field values as a JSON object.
    pub form_values: Value,
    /// Unix timestamp in milliseconds of the last update.
    pub updated_at_ms: u64,
}

impl BrowserStore {
    /// Atomically insert or update a clipboard record.
    pub fn put_clipboard(&self, record: &ClipboardRecord) -> Result<(), StoreError> {
        let payload = serde_json::to_string(record)?;
        let write_txn = self.db.begin_write()?;
        {
            let mut table = write_txn.open_table(CLIPBOARD_TABLE)?;
            table.insert(record.id.as_str(), payload.as_str())?;
        }
        write_txn.commit()?;
        Ok(())
    }

    /// Fetch a clipboard record by `id`.
    pub fn get_clipboard(&self, id: &str) -> Result<Option<ClipboardRecord>, StoreError> {
        let read_txn = self.db.begin_read()?;
        let table = read_txn.open_table(CLIPBOARD_TABLE)?;
        match table.get(id)? {
            Some(guard) => Ok(Some(serde_json::from_str(guard.value())?)),
            None => Ok(None),
        }
    }

    /// Atomically insert or update a tab's dialog record.
    pub fn put_dialog(&self, record: &DialogRecord) -> Result<(), StoreError> {
        let key = record.tab_id.to_string();
        let payload = serde_json::to_string(record)?;
        let write_txn = self.db.begin_write()?;
        {
            let mut table = write_txn.open_table(DIALOGS_TABLE)?;
            table.insert(key.as_str(), payload.as_str())?;
        }
        write_txn.commit()?;
        Ok(())
    }

    /// Fetch a tab's dialog record by `tab_id`.
    pub fn get_dialog(&self, tab_id: u64) -> Result<Option<DialogRecord>, StoreError> {
        let key = tab_id.to_string();
        let read_txn = self.db.begin_read()?;
        let table = read_txn.open_table(DIALOGS_TABLE)?;
        match table.get(key.as_str())? {
            Some(guard) => Ok(Some(serde_json::from_str(guard.value())?)),
            None => Ok(None),
        }
    }

    /// List all stored dialog records ordered by `tab_id`.
    pub fn list_dialogs(&self) -> Result<Vec<DialogRecord>, StoreError> {
        let read_txn = self.db.begin_read()?;
        let table = read_txn.open_table(DIALOGS_TABLE)?;
        let mut rows = Vec::new();
        for entry in table.iter()? {
            let (_, value) = entry?;
            rows.push(serde_json::from_str::<DialogRecord>(value.value())?);
        }
        rows.sort_by_key(|row| row.tab_id);
        Ok(rows)
    }

    /// Atomically insert or update a tab's interaction state record.
    pub fn put_interaction_state(&self, record: &InteractionStateRecord) -> Result<(), StoreError> {
        let key = record.tab_id.to_string();
        let payload = serde_json::to_string(record)?;
        let write_txn = self.db.begin_write()?;
        {
            let mut table = write_txn.open_table(INTERACTION_STATE_TABLE)?;
            table.insert(key.as_str(), payload.as_str())?;
        }
        write_txn.commit()?;
        Ok(())
    }

    /// Fetch a tab's interaction state record by `tab_id`.
    pub fn get_interaction_state(
        &self,
        tab_id: u64,
    ) -> Result<Option<InteractionStateRecord>, StoreError> {
        let key = tab_id.to_string();
        let read_txn = self.db.begin_read()?;
        let table = read_txn.open_table(INTERACTION_STATE_TABLE)?;
        match table.get(key.as_str())? {
            Some(guard) => Ok(Some(serde_json::from_str(guard.value())?)),
            None => Ok(None),
        }
    }

    /// List all stored interaction state records ordered by `tab_id`.
    pub fn list_interaction_states(&self) -> Result<Vec<InteractionStateRecord>, StoreError> {
        let read_txn = self.db.begin_read()?;
        let table = read_txn.open_table(INTERACTION_STATE_TABLE)?;
        let mut rows = Vec::new();
        for entry in table.iter()? {
            let (_, value) = entry?;
            rows.push(serde_json::from_str::<InteractionStateRecord>(
                value.value(),
            )?);
        }
        rows.sort_by_key(|row| row.tab_id);
        Ok(rows)
    }
}
