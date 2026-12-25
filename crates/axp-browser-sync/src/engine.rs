//! Opt-in encrypted delta log sync engine.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use zeroize::Zeroizing;

use crate::backend::SyncBackend;
use crate::crdt::{HlcClock, SyncDelta};
use crate::crypto::{
    EncryptedSegment, MasterSyncKey, ProfileSyncKey, decrypt_segment, encrypt_segment,
    validate_device_id, validate_profile_id,
};
use crate::error::SyncError;

/// Current wire schema version for serialized [`SyncDelta`] payloads.
pub const SYNC_SCHEMA_VERSION: u16 = 1;

/// Opt-in sync activation mode. Defaults to [`SyncMode::Disabled`].
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub enum SyncMode {
    /// Sync is disabled and push/pull/mutation calls return [`SyncError::Disabled`].
    #[default]
    Disabled,
    /// Sync is enabled for this non-ephemeral profile.
    Enabled,
}

/// Persisted cursor and sequence state for restart-safe sync engines.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SyncCheckpoint {
    /// Highest local segment sequence emitted by this device.
    pub local_seq: u64,
    /// Highest `OrSet` tag counter emitted by this device.
    pub tag_counter: u64,
    /// Per-device highest pulled segment sequence numbers.
    pub pulled_by_device: BTreeMap<String, u64>,
}

/// Manages local CRDT state, encryption, and delta log exchange over a [`SyncBackend`].
pub struct SyncEngine<B: SyncBackend> {
    mode: SyncMode,
    profile_id: String,
    device_id: String,
    key: ProfileSyncKey,
    backend: B,
    clock: HlcClock,
    tag_counter: u64,
    local_seq: u64,
    pulled_by_device: BTreeMap<String, u64>,
    state: SyncDelta,
}

impl<B: SyncBackend> SyncEngine<B> {
    /// Creates a new sync engine for `profile_id` and `device_id`.
    ///
    /// Rejects `ephemeral:*` profiles and invalid identifiers regardless of `mode`.
    pub fn new(
        mode: SyncMode,
        master_key: &MasterSyncKey,
        profile_id: impl Into<String>,
        device_id: impl Into<String>,
        backend: B,
    ) -> Result<Self, SyncError> {
        let profile_id = profile_id.into();
        let device_id = device_id.into();
        validate_profile_id(&profile_id)?;
        validate_device_id(&device_id)?;
        let key = master_key.derive_profile_key(&profile_id)?;
        let clock = HlcClock::new(device_id.clone());
        let state = SyncDelta::new(clock.last().clone());
        Ok(Self {
            mode,
            profile_id,
            device_id,
            key,
            backend,
            clock,
            tag_counter: 0,
            local_seq: 0,
            pulled_by_device: BTreeMap::new(),
            state,
        })
    }

    /// Returns the current [`SyncMode`].
    pub fn mode(&self) -> SyncMode {
        self.mode
    }

    /// Updates the opt-in [`SyncMode`].
    pub fn set_mode(&mut self, mode: SyncMode) {
        self.mode = mode;
    }

    /// Returns the profile identifier bound to this engine.
    pub fn profile_id(&self) -> &str {
        &self.profile_id
    }

    /// Returns the device identifier bound to this engine.
    pub fn device_id(&self) -> &str {
        &self.device_id
    }

    /// Returns the current merged CRDT state.
    pub fn state(&self) -> &SyncDelta {
        &self.state
    }

    /// Returns a shared reference to the underlying storage backend.
    pub fn backend(&self) -> &B {
        &self.backend
    }

    /// Exports monotonic sequence numbers and per-device cursors for persistence.
    pub fn checkpoint(&self) -> SyncCheckpoint {
        SyncCheckpoint {
            local_seq: self.local_seq,
            tag_counter: self.tag_counter,
            pulled_by_device: self.pulled_by_device.clone(),
        }
    }

    /// Restores a previously saved checkpoint without regressing monotonic state.
    pub fn restore_checkpoint(&mut self, cp: SyncCheckpoint) {
        self.local_seq = self.local_seq.max(cp.local_seq);
        self.tag_counter = self.tag_counter.max(cp.tag_counter);
        for (device_id, seq) in cp.pulled_by_device {
            let entry = self.pulled_by_device.entry(device_id).or_insert(0);
            *entry = (*entry).max(seq);
        }
    }

    /// Adds a bookmark URL to the local CRDT state.
    pub fn add_bookmark(&mut self, url: impl Into<String>, now_ms: u64) -> Result<(), SyncError> {
        self.ensure_enabled()?;
        let ts = self.clock.tick(now_ms);
        self.tag_counter = self.tag_counter.saturating_add(1);
        self.state.hlc = ts;
        self.state
            .bookmarks
            .insert(url.into(), self.device_id.clone(), self.tag_counter);
        Ok(())
    }

    /// Removes a bookmark URL from the local CRDT state.
    pub fn remove_bookmark(&mut self, url: &str, now_ms: u64) -> Result<(), SyncError> {
        self.ensure_enabled()?;
        self.state.hlc = self.clock.tick(now_ms);
        self.state.bookmarks.remove(&url.to_owned());
        Ok(())
    }

    /// Sets a profile setting key/value pair in the local CRDT state.
    pub fn set_setting(
        &mut self,
        key: impl Into<String>,
        value: impl Into<String>,
        now_ms: u64,
    ) -> Result<(), SyncError> {
        self.ensure_enabled()?;
        let ts = self.clock.tick(now_ms);
        self.state.hlc = ts.clone();
        self.state.settings.set(key.into(), value.into(), ts);
        Ok(())
    }

    /// Removes a profile setting key in the local CRDT state.
    pub fn remove_setting(&mut self, key: impl Into<String>, now_ms: u64) -> Result<(), SyncError> {
        self.ensure_enabled()?;
        let ts = self.clock.tick(now_ms);
        self.state.hlc = ts.clone();
        self.state.settings.remove(key.into(), ts);
        Ok(())
    }

    /// Encrypts the current CRDT state and pushes a new segment to the backend.
    pub fn push_delta(&mut self, now_ms: u64) -> Result<EncryptedSegment, SyncError> {
        self.ensure_enabled()?;
        self.state.hlc = self.clock.tick(now_ms);
        self.local_seq = self.local_seq.saturating_add(1);

        let plaintext = Zeroizing::new(serde_json::to_vec(&self.state)?);
        let segment = encrypt_segment(
            &self.key,
            SYNC_SCHEMA_VERSION,
            &self.profile_id,
            &self.device_id,
            self.local_seq,
            &plaintext,
        )?;
        self.backend.push_segment(&segment)?;
        Ok(segment)
    }

    /// Pulls unseen segments from the backend, decrypts them, and merges CRDT state.
    ///
    /// Returns the number of segments merged.
    pub fn pull_and_merge(&mut self, now_ms: u64) -> Result<usize, SyncError> {
        self.ensure_enabled()?;
        let segments = self
            .backend
            .pull_segments_since(&self.profile_id, &self.pulled_by_device)?;

        let mut merged = 0usize;
        for segment in segments {
            if segment.profile_id != self.profile_id {
                return Err(SyncError::CorruptSegment {
                    reason: format!(
                        "unexpected profile `{}` in pulled segment",
                        segment.profile_id
                    ),
                });
            }
            if segment.schema_ver != SYNC_SCHEMA_VERSION {
                return Err(SyncError::CorruptSegment {
                    reason: format!(
                        "unsupported schema version {} (expected {})",
                        segment.schema_ver, SYNC_SCHEMA_VERSION
                    ),
                });
            }
            let plaintext = decrypt_segment(&self.key, &segment)?;
            let delta: SyncDelta = serde_json::from_slice(&plaintext)?;
            let _ = self.clock.receive(now_ms, &delta.hlc);
            if segment.device_id == self.device_id {
                self.local_seq = self.local_seq.max(segment.segment_seq);
            }
            self.tag_counter = self
                .tag_counter
                .max(delta.bookmarks.max_counter_for(&self.device_id));
            self.state.merge(&delta);
            let cursor = self.pulled_by_device.entry(segment.device_id).or_insert(0);
            *cursor = (*cursor).max(segment.segment_seq);
            merged += 1;
        }
        Ok(merged)
    }

    fn ensure_enabled(&self) -> Result<(), SyncError> {
        match self.mode {
            SyncMode::Disabled => Err(SyncError::Disabled),
            SyncMode::Enabled => Ok(()),
        }
    }
}
