//! Error types for [`crate::BrowserStore`].

use thiserror::Error;

/// Errors returned by durable `redb`-backed browser store operations.
#[derive(Debug, Error)]
pub enum StoreError {
    /// Filesystem I/O failure while preparing or accessing the store path.
    #[error("store I/O error: {0}")]
    Io(#[from] std::io::Error),
    /// `redb` database open or creation failure.
    #[error("database error: {0}")]
    Database(Box<redb::DatabaseError>),
    /// `redb` transaction failure.
    #[error("transaction error: {0}")]
    Transaction(Box<redb::TransactionError>),
    /// `redb` table open or access failure.
    #[error("table error: {0}")]
    Table(#[from] redb::TableError),
    /// `redb` storage engine failure.
    #[error("storage error: {0}")]
    Storage(Box<redb::StorageError>),
    /// `redb` commit failure.
    #[error("commit error: {0}")]
    Commit(Box<redb::CommitError>),
    /// JSON serialization or deserialization failure.
    #[error("serialization error: {0}")]
    Json(#[from] serde_json::Error),
    /// Requested record was not found in the store.
    #[error("record not found: {0}")]
    NotFound(String),
}

impl From<redb::DatabaseError> for StoreError {
    fn from(err: redb::DatabaseError) -> Self {
        Self::Database(Box::new(err))
    }
}

impl From<redb::TransactionError> for StoreError {
    fn from(err: redb::TransactionError) -> Self {
        Self::Transaction(Box::new(err))
    }
}

impl From<redb::StorageError> for StoreError {
    fn from(err: redb::StorageError) -> Self {
        Self::Storage(Box::new(err))
    }
}

impl From<redb::CommitError> for StoreError {
    fn from(err: redb::CommitError) -> Self {
        Self::Commit(Box::new(err))
    }
}
