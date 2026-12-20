//! Account-free end-to-end encrypted CRDT delta log sync for `axp-browser`.

mod backend;
mod crdt;
mod crypto;
mod engine;
mod error;

pub use backend::{InMemorySyncBackend, LocalDirBackend, SyncBackend};
pub use crdt::{HlcClock, HlcTimestamp, LwwEntry, LwwMap, OrSet, OrTag, SyncDelta};
pub use crypto::{
    EncryptedSegment, HKDF_SALT, MasterSyncKey, ProfileSyncKey, SYNC_KEY_LEN, SYNC_NONCE_LEN,
    decrypt_segment, encrypt_segment,
};
pub use engine::{SYNC_SCHEMA_VERSION, SyncCheckpoint, SyncEngine, SyncMode};
pub use error::SyncError;
