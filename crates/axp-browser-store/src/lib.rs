//! Durable `redb`-backed session, tab, and undo storage for `axp-browser`.

mod error;
mod store;
mod tables;

pub use error::StoreError;
pub use store::BrowserStore;
pub use tables::{SESSIONS_TABLE, StoredTabRecord, TABS_TABLE, UNDO_TABLE, UndoEntry};
