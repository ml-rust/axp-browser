//! Authoritative host security policy validating renderer IPC requests against
//! bound [`SiteInstanceKey`] identities.

use std::collections::{BTreeMap, BTreeSet};

use crate::error::HostError;
use crate::process_pool::{ProcessSlotId, SiteInstanceKey, normalize_site_origin};

/// Renderer-submitted `postMessage` request awaiting host validation and origin stamping.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PostMessageRequest<'a> {
    /// Process slot that sent the IPC message.
    pub source_slot: ProcessSlotId,
    /// Frame identifier claimed as the sender within `source_slot`.
    pub source_frame_id: u64,
    /// Target frame identifier receiving the message.
    pub target_frame_id: u64,
    /// Target origin filter (`"*"` or an exact serialized origin).
    pub target_origin: &'a str,
    /// Optional origin string claimed by the untrusted renderer (never trusted by the host).
    pub claimed_origin: Option<&'a str>,
    /// Message payload string to forward.
    pub payload: &'a str,
}

/// Host-validated `postMessage` envelope carrying an authoritative `event.origin`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StampedPostMessage {
    /// Verified sending process slot.
    pub source_slot: ProcessSlotId,
    /// Verified sending frame identifier.
    pub source_frame_id: u64,
    /// Verified target frame identifier.
    pub target_frame_id: u64,
    /// Authoritative process slot hosting `target_frame_id`.
    pub target_slot: ProcessSlotId,
    /// Authoritative `event.origin` stamped from the sender's [`SiteInstanceKey`].
    pub event_origin: String,
    /// Forwarded message payload.
    pub payload: String,
}

/// Host-side security policy binding each [`ProcessSlotId`] to its authoritative
/// [`SiteInstanceKey`] and frame ownership table.
#[derive(Debug, Default)]
pub struct ChildProcessSecurityPolicy {
    slot_bindings: BTreeMap<ProcessSlotId, SiteInstanceKey>,
    frame_owners: BTreeMap<u64, ProcessSlotId>,
    slot_frames: BTreeMap<ProcessSlotId, BTreeSet<u64>>,
}

impl ChildProcessSecurityPolicy {
    /// Create an empty child process security policy.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Bind `slot_id` to its authoritative [`SiteInstanceKey`].
    ///
    /// Clears any previously associated frame ownership entries for `slot_id` so stale frames
    /// cannot inherit the new security principal.
    pub fn bind_process(&mut self, slot_id: ProcessSlotId, key: SiteInstanceKey) {
        if let Some(old_frames) = self.slot_frames.remove(&slot_id) {
            for frame_id in old_frames {
                self.frame_owners.remove(&frame_id);
            }
        }
        self.slot_bindings.insert(slot_id, key);
        self.slot_frames.insert(slot_id, BTreeSet::new());
    }

    /// Remove `slot_id` and all frame ownership entries associated with it.
    pub fn unbind_process(&mut self, slot_id: ProcessSlotId) -> Option<SiteInstanceKey> {
        if let Some(frames) = self.slot_frames.remove(&slot_id) {
            for frame_id in frames {
                self.frame_owners.remove(&frame_id);
            }
        }
        self.slot_bindings.remove(&slot_id)
    }

    /// Return the authoritative [`SiteInstanceKey`] bound to `slot_id`.
    #[must_use]
    pub fn site_instance(&self, slot_id: ProcessSlotId) -> Option<&SiteInstanceKey> {
        self.slot_bindings.get(&slot_id)
    }

    /// Bind `frame_id` to `slot_id`.
    ///
    /// Rejects unbound process slots and attempts to hijack a frame already owned by
    /// a different process slot.
    pub fn bind_frame(&mut self, slot_id: ProcessSlotId, frame_id: u64) -> Result<(), HostError> {
        if !self.slot_bindings.contains_key(&slot_id) {
            return Err(HostError::SiteIsolationViolation(format!(
                "cannot bind frame {frame_id} to unbound process {slot_id}"
            )));
        }
        if let Some(&existing_owner) = self.frame_owners.get(&frame_id)
            && existing_owner != slot_id
        {
            return Err(HostError::SiteIsolationViolation(format!(
                "frame {frame_id} is already owned by {existing_owner}, not {slot_id}"
            )));
        }
        self.frame_owners.insert(frame_id, slot_id);
        self.slot_frames
            .entry(slot_id)
            .or_default()
            .insert(frame_id);
        Ok(())
    }

    /// Transfer ownership of `frame_id` from `old_slot` to `new_slot`.
    ///
    /// Rejects unbound target slots and frames not currently owned by `old_slot`.
    pub fn rebind_frame(
        &mut self,
        old_slot: ProcessSlotId,
        new_slot: ProcessSlotId,
        frame_id: u64,
    ) -> Result<(), HostError> {
        if !self.slot_bindings.contains_key(&new_slot) {
            return Err(HostError::SiteIsolationViolation(format!(
                "cannot rebind frame {frame_id} to unbound process {new_slot}"
            )));
        }
        match self.frame_owners.get(&frame_id).copied() {
            Some(owner) if owner == old_slot => {}
            Some(owner) => {
                return Err(HostError::SiteIsolationViolation(format!(
                    "cannot rebind frame {frame_id} from {old_slot}: owned by {owner}"
                )));
            }
            None => {
                return Err(HostError::SiteIsolationViolation(format!(
                    "cannot rebind unbound frame {frame_id} from {old_slot}"
                )));
            }
        }
        if old_slot == new_slot {
            return Ok(());
        }
        if let Some(frames) = self.slot_frames.get_mut(&old_slot) {
            frames.remove(&frame_id);
        }
        self.frame_owners.insert(frame_id, new_slot);
        self.slot_frames
            .entry(new_slot)
            .or_default()
            .insert(frame_id);
        Ok(())
    }

    /// Remove frame ownership for `frame_id`.
    pub fn unbind_frame(&mut self, frame_id: u64) -> Option<ProcessSlotId> {
        let owner = self.frame_owners.remove(&frame_id)?;
        if let Some(frames) = self.slot_frames.get_mut(&owner) {
            frames.remove(&frame_id);
        }
        Some(owner)
    }

    /// Look up the process slot that owns `frame_id`.
    #[must_use]
    pub fn frame_owner(&self, frame_id: u64) -> Option<ProcessSlotId> {
        self.frame_owners.get(&frame_id).copied()
    }

    /// Check whether `slot_id` is authorized to read or write cookies for
    /// `(target_profile_id, target_origin)`.
    pub fn check_cookie_access(
        &self,
        slot_id: ProcessSlotId,
        target_profile_id: &str,
        target_origin: &str,
    ) -> Result<(), HostError> {
        self.check_origin_resource("cookie", slot_id, target_profile_id, target_origin)
    }

    /// Check whether `slot_id` is authorized to access web storage (`localStorage`,
    /// `sessionStorage`, `IndexedDB`) for `(target_profile_id, target_origin)`.
    pub fn check_storage_access(
        &self,
        slot_id: ProcessSlotId,
        target_profile_id: &str,
        target_origin: &str,
    ) -> Result<(), HostError> {
        self.check_origin_resource("storage", slot_id, target_profile_id, target_origin)
    }

    /// Check whether `slot_id` is the authoritative owner of `frame_id`.
    pub fn check_frame_access(
        &self,
        slot_id: ProcessSlotId,
        frame_id: u64,
    ) -> Result<(), HostError> {
        let _ = self.require_slot_key(slot_id)?;
        match self.frame_owners.get(&frame_id).copied() {
            Some(owner) if owner == slot_id => Ok(()),
            Some(owner) => Err(HostError::SiteIsolationViolation(format!(
                "process {slot_id} denied access to frame {frame_id} owned by {owner}"
            ))),
            None => Err(HostError::SiteIsolationViolation(format!(
                "process {slot_id} denied access to unbound frame {frame_id}"
            ))),
        }
    }

    /// Validate a renderer `postMessage` request and stamp its authoritative `event.origin`.
    ///
    /// Always derives `event_origin` from `source_slot`'s bound [`SiteInstanceKey`] and
    /// never trusts `request.claimed_origin`. Rejects cross-profile messages, spoofed
    /// source frame IDs, and `target_origin` mismatches with
    /// [`HostError::SiteIsolationViolation`].
    pub fn validate_post_message(
        &self,
        request: &PostMessageRequest<'_>,
    ) -> Result<StampedPostMessage, HostError> {
        let source_key = self.require_slot_key(request.source_slot)?;
        self.check_frame_access(request.source_slot, request.source_frame_id)?;

        let target_slot = self
            .frame_owners
            .get(&request.target_frame_id)
            .copied()
            .ok_or(HostError::UnknownFrame(request.target_frame_id))?;
        let target_key = self.require_slot_key(target_slot)?;

        if source_key.profile_id != target_key.profile_id {
            return Err(HostError::SiteIsolationViolation(format!(
                "cross-profile postMessage denied between profile `{}` and `{}`",
                source_key.profile_id, target_key.profile_id
            )));
        }

        if request.target_origin != "*"
            && normalize_site_origin(request.target_origin) != target_key.site_origin
        {
            return Err(HostError::SiteIsolationViolation(format!(
                "postMessage targetOrigin `{}` does not match target frame {} origin `{}`",
                request.target_origin, request.target_frame_id, target_key.site_origin
            )));
        }

        // Explicitly ignore untrusted renderer-claimed origin and stamp from SiteInstanceKey.
        let _ignored_claimed_origin = request.claimed_origin;

        Ok(StampedPostMessage {
            source_slot: request.source_slot,
            source_frame_id: request.source_frame_id,
            target_frame_id: request.target_frame_id,
            target_slot,
            event_origin: source_key.site_origin.clone(),
            payload: request.payload.to_owned(),
        })
    }

    fn require_slot_key(&self, slot_id: ProcessSlotId) -> Result<&SiteInstanceKey, HostError> {
        self.slot_bindings.get(&slot_id).ok_or_else(|| {
            HostError::SiteIsolationViolation(format!(
                "unbound renderer process {slot_id} denied request"
            ))
        })
    }

    fn check_origin_resource(
        &self,
        resource: &str,
        slot_id: ProcessSlotId,
        target_profile_id: &str,
        target_origin: &str,
    ) -> Result<(), HostError> {
        let key = self.require_slot_key(slot_id)?;
        let normalized_origin = normalize_site_origin(target_origin);
        if key.profile_id != target_profile_id || key.site_origin != normalized_origin {
            return Err(HostError::SiteIsolationViolation(format!(
                "process {slot_id} (profile `{}`, origin `{}`) denied {resource} access to (profile `{target_profile_id}`, origin `{target_origin}`)",
                key.profile_id, key.site_origin
            )));
        }
        Ok(())
    }
}
