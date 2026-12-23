//! Durable profile and window record storage and accessors for [`BrowserStore`].

use redb::ReadableTable;
use serde::{Deserialize, Serialize};

use crate::error::StoreError;
use crate::store::BrowserStore;
use crate::tables::{CLOSED_WINDOWS_TABLE, PROFILES_TABLE, WINDOWS_TABLE};

/// Durable representation of a browser profile.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ProfileRecord {
    /// Stable profile identifier.
    pub id: String,
    /// Display name of the profile.
    pub name: String,
    /// Whether this profile uses isolated storage.
    pub isolated: bool,
    /// Whether this profile is currently active.
    pub active: bool,
    /// Serialized profile-specific settings JSON.
    pub settings_json: String,
    /// Unix timestamp in milliseconds when the profile was created.
    pub created_at_ms: u64,
}

/// Durable representation of a browser window.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct WindowRecord {
    /// Stable window identifier.
    pub id: String,
    /// Owning profile identifier.
    pub profile_id: String,
    /// Whether this window is private/incognito.
    pub incognito: bool,
    /// Whether this window currently holds focus.
    pub focused: bool,
    /// Horizontal screen coordinate.
    pub x: i32,
    /// Vertical screen coordinate.
    pub y: i32,
    /// Window width in pixels.
    pub width: u32,
    /// Window height in pixels.
    pub height: u32,
    /// Window state: `"normal"`, `"minimized"`, `"maximized"`, or `"fullscreen"`.
    pub state: String,
    /// Whether always-on-top stacking is enabled.
    pub always_on_top: bool,
    /// Whether pointer lock is currently active.
    pub pointer_locked: bool,
    /// Optional split-view divider ratio as a percentage (0..=100).
    pub split_ratio_pct: Option<u8>,
    /// Tab identifiers currently shown in split view.
    pub split_tab_ids: Vec<u64>,
    /// Optional tiling layout descriptor.
    pub tile_layout: Option<String>,
    /// Ordered tab identifiers belonging to this window.
    pub tab_ids: Vec<u64>,
    /// Unix timestamp in milliseconds when the window was created.
    pub created_at_ms: u64,
}

impl BrowserStore {
    /// Atomically insert or update a profile record.
    pub fn put_profile(&self, record: &ProfileRecord) -> Result<(), StoreError> {
        let payload = serde_json::to_string(record)?;
        let write_txn = self.db.begin_write()?;
        {
            let mut table = write_txn.open_table(PROFILES_TABLE)?;
            table.insert(record.id.as_str(), payload.as_str())?;
        }
        write_txn.commit()?;
        Ok(())
    }

    /// Fetch a profile record by `id`, returning `Ok(None)` if absent.
    pub fn get_profile(&self, id: &str) -> Result<Option<ProfileRecord>, StoreError> {
        let read_txn = self.db.begin_read()?;
        let table = read_txn.open_table(PROFILES_TABLE)?;
        let Some(value) = table.get(id)? else {
            return Ok(None);
        };
        Ok(Some(serde_json::from_str(value.value())?))
    }

    /// List all stored profile records ordered by `(created_at_ms, id)`.
    pub fn list_profiles(&self) -> Result<Vec<ProfileRecord>, StoreError> {
        let read_txn = self.db.begin_read()?;
        let table = read_txn.open_table(PROFILES_TABLE)?;
        let mut out = Vec::new();
        for entry in table.iter()? {
            let (_key, value) = entry?;
            out.push(serde_json::from_str::<ProfileRecord>(value.value())?);
        }
        out.sort_by(|a, b| {
            a.created_at_ms
                .cmp(&b.created_at_ms)
                .then_with(|| a.id.cmp(&b.id))
        });
        Ok(out)
    }

    /// Atomically remove a profile record by `id`, returning the removed record if present.
    pub fn delete_profile(&self, id: &str) -> Result<Option<ProfileRecord>, StoreError> {
        let write_txn = self.db.begin_write()?;
        let removed_json = {
            let mut table = write_txn.open_table(PROFILES_TABLE)?;
            table.remove(id)?.map(|v| v.value().to_owned())
        };
        write_txn.commit()?;
        match removed_json {
            Some(raw) => Ok(Some(serde_json::from_str(&raw)?)),
            None => Ok(None),
        }
    }

    /// Atomically insert or update an open window record.
    pub fn put_window(&self, record: &WindowRecord) -> Result<(), StoreError> {
        let payload = serde_json::to_string(record)?;
        let write_txn = self.db.begin_write()?;
        {
            let mut table = write_txn.open_table(WINDOWS_TABLE)?;
            table.insert(record.id.as_str(), payload.as_str())?;
        }
        write_txn.commit()?;
        Ok(())
    }

    /// Fetch an open window record by `id`, returning `Ok(None)` if absent.
    pub fn get_window(&self, id: &str) -> Result<Option<WindowRecord>, StoreError> {
        let read_txn = self.db.begin_read()?;
        let table = read_txn.open_table(WINDOWS_TABLE)?;
        let Some(value) = table.get(id)? else {
            return Ok(None);
        };
        Ok(Some(serde_json::from_str(value.value())?))
    }

    /// List all open window records ordered by `(created_at_ms, id)`.
    pub fn list_windows(&self) -> Result<Vec<WindowRecord>, StoreError> {
        let read_txn = self.db.begin_read()?;
        let table = read_txn.open_table(WINDOWS_TABLE)?;
        let mut out = Vec::new();
        for entry in table.iter()? {
            let (_key, value) = entry?;
            out.push(serde_json::from_str::<WindowRecord>(value.value())?);
        }
        out.sort_by(|a, b| {
            a.created_at_ms
                .cmp(&b.created_at_ms)
                .then_with(|| a.id.cmp(&b.id))
        });
        Ok(out)
    }

    /// Atomically remove an open window record by `id`, returning the removed record if present.
    pub fn delete_window(&self, id: &str) -> Result<Option<WindowRecord>, StoreError> {
        let write_txn = self.db.begin_write()?;
        let removed_json = {
            let mut table = write_txn.open_table(WINDOWS_TABLE)?;
            table.remove(id)?.map(|v| v.value().to_owned())
        };
        write_txn.commit()?;
        match removed_json {
            Some(raw) => Ok(Some(serde_json::from_str(&raw)?)),
            None => Ok(None),
        }
    }

    /// Atomically record a recently closed window for potential restoration.
    pub fn put_closed_window(&self, record: &WindowRecord) -> Result<(), StoreError> {
        let payload = serde_json::to_string(record)?;
        let write_txn = self.db.begin_write()?;
        {
            let mut table = write_txn.open_table(CLOSED_WINDOWS_TABLE)?;
            table.insert(record.id.as_str(), payload.as_str())?;
        }
        write_txn.commit()?;
        Ok(())
    }

    /// List all recently closed window records ordered by `(created_at_ms, id)` descending.
    pub fn list_closed_windows(&self) -> Result<Vec<WindowRecord>, StoreError> {
        let read_txn = self.db.begin_read()?;
        let table = read_txn.open_table(CLOSED_WINDOWS_TABLE)?;
        let mut out = Vec::new();
        for entry in table.iter()? {
            let (_key, value) = entry?;
            out.push(serde_json::from_str::<WindowRecord>(value.value())?);
        }
        out.sort_by(|a, b| {
            b.created_at_ms
                .cmp(&a.created_at_ms)
                .then_with(|| b.id.cmp(&a.id))
        });
        Ok(out)
    }

    /// Atomically pop and return the most recently closed window, if any.
    pub fn take_latest_closed_window(&self) -> Result<Option<WindowRecord>, StoreError> {
        let write_txn = self.db.begin_write()?;
        let latest = {
            let table = write_txn.open_table(CLOSED_WINDOWS_TABLE)?;
            let mut best: Option<WindowRecord> = None;
            for entry in table.iter()? {
                let (_key, value) = entry?;
                let rec: WindowRecord = serde_json::from_str(value.value())?;
                let replace = best.as_ref().is_none_or(|cur| {
                    rec.created_at_ms > cur.created_at_ms
                        || (rec.created_at_ms == cur.created_at_ms && rec.id > cur.id)
                });
                if replace {
                    best = Some(rec);
                }
            }
            best
        };
        if let Some(rec) = &latest {
            let mut table = write_txn.open_table(CLOSED_WINDOWS_TABLE)?;
            let _ = table.remove(rec.id.as_str())?;
        }
        write_txn.commit()?;
        Ok(latest)
    }
}
