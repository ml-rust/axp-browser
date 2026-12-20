//! Account-free end-to-end encrypted CRDT delta log sync for `axp-browser`.

mod backend;
mod crdt;
mod crypto;
mod engine;
mod error;
mod http_backend;
mod http_client;
mod lan_pair_backend;
mod scheduler;
mod webdav_backend;

pub use backend::{InMemorySyncBackend, LocalDirBackend, SyncBackend};
pub use crdt::{HlcClock, HlcTimestamp, LwwEntry, LwwMap, OrSet, OrTag, SyncDelta};
pub use crypto::{
    EncryptedSegment, HKDF_SALT, MasterSyncKey, ProfileSyncKey, SYNC_KEY_LEN, SYNC_NONCE_LEN,
    decrypt_segment, encrypt_segment,
};
pub use engine::{SYNC_SCHEMA_VERSION, SyncCheckpoint, SyncEngine, SyncMode};
pub use error::SyncError;
pub use http_backend::SelfHostedHttpBackend;
pub use http_client::{HttpResponse, HttpSyncConfig};
pub use lan_pair_backend::{
    LAN_PAIR_HKDF_SALT, LanPairBackend, LanPairEnvelope, LanPairServer, PAIRING_CODE_LEN,
    PairingCode,
};
pub use scheduler::{SyncCycleReport, SyncScheduler, SyncSchedulerConfig};
pub use webdav_backend::WebDavBackend;
