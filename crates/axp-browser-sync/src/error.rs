//! Error types for encrypted CRDT sync operations.

use thiserror::Error;

/// Errors returned by key derivation, segment crypto, CRDT sync, and backends.
#[derive(Debug, Error)]
pub enum SyncError {
    /// Cryptographic operation failed (key derivation, seal, open, or RNG).
    #[error("sync crypto error: {0}")]
    Crypto(String),

    /// Provided key material is invalid.
    #[error("invalid sync key: {0}")]
    InvalidKey(String),

    /// Sync is forbidden for ephemeral profiles.
    #[error("sync is forbidden for ephemeral profile `{profile_id}`")]
    EphemeralProfileForbidden {
        /// The rejected ephemeral profile identifier.
        profile_id: String,
    },

    /// Sync operation was attempted while sync mode is disabled.
    #[error("sync is disabled")]
    Disabled,

    /// Profile identifier is empty or contains disallowed characters.
    #[error("invalid profile id `{profile_id}`")]
    InvalidProfileId {
        /// The rejected profile identifier.
        profile_id: String,
    },

    /// Device identifier is empty or contains disallowed characters.
    #[error("invalid device id `{device_id}`")]
    InvalidDeviceId {
        /// The rejected device identifier.
        device_id: String,
    },

    /// Filesystem I/O error.
    #[error("sync I/O error: {0}")]
    Io(#[from] std::io::Error),

    /// JSON serialization or deserialization error.
    #[error("sync serialization error: {0}")]
    Serialization(#[from] serde_json::Error),

    /// Segment envelope or storage entry failed integrity checks.
    #[error("corrupt sync segment: {reason}")]
    CorruptSegment {
        /// Description of the integrity error.
        reason: String,
    },

    /// Backend storage or transport error.
    #[error("sync backend error: {message}")]
    Backend {
        /// Description of the backend error.
        message: String,
    },
}
