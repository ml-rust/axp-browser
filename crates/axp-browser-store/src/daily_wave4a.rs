//! Durable media state, reading list, and frames state storage for [`BrowserStore`].

use redb::ReadableTable;
use serde::{Deserialize, Serialize};

use crate::error::StoreError;
use crate::store::BrowserStore;
use crate::tables::{FRAMES_STATE_TABLE, MEDIA_STATE_TABLE, READING_LIST_TABLE};

/// Durable per-tab media playback and device selection state.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct MediaStateRecord {
    /// Tab identifier owning this media state.
    pub tab_id: String,
    /// Whether tab media playback is muted.
    pub muted: bool,
    /// Normalized volume level in `[0.0, 1.0]`.
    pub volume: f64,
    /// Playback speed multiplier.
    pub playback_rate: f64,
    /// Whether closed captions are enabled.
    pub captions_enabled: bool,
    /// Selected caption track identifier, if any.
    pub caption_track: Option<String>,
    /// Whether picture-in-picture mode is active.
    pub pip_active: bool,
    /// Whether fullscreen video playback is active.
    pub fullscreen: bool,
    /// Selected audio output device identifier, if any.
    pub audio_output_device: Option<String>,
    /// Selected camera device identifier, if any.
    pub camera_device: Option<String>,
    /// Selected microphone device identifier, if any.
    pub microphone_device: Option<String>,
    /// Active Cast/AirPlay target identifier, if any.
    pub cast_target: Option<String>,
    /// Whether display media sharing is active.
    pub display_sharing: bool,
    /// Unix timestamp in milliseconds of the last update.
    pub updated_at_ms: u64,
}

impl Default for MediaStateRecord {
    fn default() -> Self {
        Self {
            tab_id: String::new(),
            muted: false,
            volume: 1.0,
            playback_rate: 1.0,
            captions_enabled: false,
            caption_track: None,
            pip_active: false,
            fullscreen: false,
            audio_output_device: None,
            camera_device: None,
            microphone_device: None,
            cast_target: None,
            display_sharing: false,
            updated_at_ms: 0,
        }
    }
}

/// Durable reading list entry record.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct ReadingListRecord {
    /// Stable reading list entry identifier.
    pub id: String,
    /// Saved page URL.
    pub url: String,
    /// Saved page title.
    pub title: String,
    /// Whether the entry has been marked as read.
    pub read: bool,
    /// Unix timestamp in milliseconds when the entry was added.
    pub added_at_ms: u64,
    /// Unix timestamp in milliseconds of the last update.
    pub updated_at_ms: u64,
}

/// Durable per-tab frames, shadow DOM, popup policy, and worker state.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct FramesStateRecord {
    /// Tab identifier owning this frames state.
    pub tab_id: String,
    /// Currently focused iframe identifier, if any.
    pub active_iframe_id: Option<String>,
    /// Currently focused shadow root identifier, if any.
    pub active_shadow_root_id: Option<String>,
    /// Origins allowed to open popups.
    pub allowed_popup_origins: Vec<String>,
    /// Origins explicitly blocked from opening popups.
    pub blocked_popup_origins: Vec<String>,
    /// Whether Service Worker requests bypass to network.
    pub bypass_service_worker: bool,
    /// Unix timestamp in milliseconds of the last update.
    pub updated_at_ms: u64,
}

impl BrowserStore {
    /// Read the media state record for `tab_id`.
    pub fn get_media_state(&self, tab_id: &str) -> Result<Option<MediaStateRecord>, StoreError> {
        let read_txn = self.db.begin_read()?;
        let table = read_txn.open_table(MEDIA_STATE_TABLE)?;
        let Some(guard) = table.get(tab_id)? else {
            return Ok(None);
        };
        let rec: MediaStateRecord = serde_json::from_slice(guard.value())?;
        Ok(Some(rec))
    }

    /// Atomically insert or update a media state record keyed by `rec.tab_id`.
    pub fn put_media_state(&self, rec: &MediaStateRecord) -> Result<(), StoreError> {
        let payload = serde_json::to_vec(rec)?;
        let write_txn = self.db.begin_write()?;
        {
            let mut table = write_txn.open_table(MEDIA_STATE_TABLE)?;
            table.insert(rec.tab_id.as_str(), payload.as_slice())?;
        }
        write_txn.commit()?;
        Ok(())
    }

    /// List all stored media state records.
    pub fn list_media_states(&self) -> Result<Vec<MediaStateRecord>, StoreError> {
        let read_txn = self.db.begin_read()?;
        let table = read_txn.open_table(MEDIA_STATE_TABLE)?;
        let mut out = Vec::new();
        for row in table.iter()? {
            let (_, val) = row?;
            let rec: MediaStateRecord = serde_json::from_slice(val.value())?;
            out.push(rec);
        }
        Ok(out)
    }

    /// Atomically insert or update a reading list item keyed by `rec.id`.
    pub fn put_reading_list_item(&self, rec: &ReadingListRecord) -> Result<(), StoreError> {
        let payload = serde_json::to_vec(rec)?;
        let write_txn = self.db.begin_write()?;
        {
            let mut table = write_txn.open_table(READING_LIST_TABLE)?;
            table.insert(rec.id.as_str(), payload.as_slice())?;
        }
        write_txn.commit()?;
        Ok(())
    }

    /// Read a reading list item by `id`.
    pub fn get_reading_list_item(&self, id: &str) -> Result<Option<ReadingListRecord>, StoreError> {
        let read_txn = self.db.begin_read()?;
        let table = read_txn.open_table(READING_LIST_TABLE)?;
        let Some(guard) = table.get(id)? else {
            return Ok(None);
        };
        let rec: ReadingListRecord = serde_json::from_slice(guard.value())?;
        Ok(Some(rec))
    }

    /// List all stored reading list items.
    pub fn list_reading_list(&self) -> Result<Vec<ReadingListRecord>, StoreError> {
        let read_txn = self.db.begin_read()?;
        let table = read_txn.open_table(READING_LIST_TABLE)?;
        let mut out = Vec::new();
        for row in table.iter()? {
            let (_, val) = row?;
            let rec: ReadingListRecord = serde_json::from_slice(val.value())?;
            out.push(rec);
        }
        Ok(out)
    }

    /// Atomically delete a reading list item by `id`.
    ///
    /// Returns `true` if an entry existed and was removed.
    pub fn delete_reading_list_item(&self, id: &str) -> Result<bool, StoreError> {
        let write_txn = self.db.begin_write()?;
        let removed = {
            let mut table = write_txn.open_table(READING_LIST_TABLE)?;
            table.remove(id)?.is_some()
        };
        write_txn.commit()?;
        Ok(removed)
    }

    /// Read the frames state record for `tab_id`.
    pub fn get_frames_state(&self, tab_id: &str) -> Result<Option<FramesStateRecord>, StoreError> {
        let read_txn = self.db.begin_read()?;
        let table = read_txn.open_table(FRAMES_STATE_TABLE)?;
        let Some(guard) = table.get(tab_id)? else {
            return Ok(None);
        };
        let rec: FramesStateRecord = serde_json::from_slice(guard.value())?;
        Ok(Some(rec))
    }

    /// Atomically insert or update a frames state record keyed by `rec.tab_id`.
    pub fn put_frames_state(&self, rec: &FramesStateRecord) -> Result<(), StoreError> {
        let payload = serde_json::to_vec(rec)?;
        let write_txn = self.db.begin_write()?;
        {
            let mut table = write_txn.open_table(FRAMES_STATE_TABLE)?;
            table.insert(rec.tab_id.as_str(), payload.as_slice())?;
        }
        write_txn.commit()?;
        Ok(())
    }

    /// List all stored frames state records.
    pub fn list_frames_states(&self) -> Result<Vec<FramesStateRecord>, StoreError> {
        let read_txn = self.db.begin_read()?;
        let table = read_txn.open_table(FRAMES_STATE_TABLE)?;
        let mut out = Vec::new();
        for row in table.iter()? {
            let (_, val) = row?;
            let rec: FramesStateRecord = serde_json::from_slice(val.value())?;
            out.push(rec);
        }
        Ok(out)
    }
}
