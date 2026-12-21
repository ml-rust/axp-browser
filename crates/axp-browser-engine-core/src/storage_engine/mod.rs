//! Durable pure-Rust `IndexedDB` v3 and Origin Private File System (OPFS) storage engines.

mod idb_helpers;
mod idb_store;
mod idb_types;
mod opfs;

pub use idb_store::{DEFAULT_IDB_QUOTA_BYTES, IndexedDbEngine};
pub use idb_types::{
    IdbCursorDirection, IdbCursorEntry, IdbIndexSpec, IdbKey, IdbKeyRange, IdbRecord, StorageError,
};
pub use opfs::{DEFAULT_OPFS_QUOTA_BYTES, OpfsDirectory, OpfsRoot, OpfsSyncAccessHandle};
