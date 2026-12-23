//! Durable `redb`-backed session, tab, and undo storage for `axp-browser`.

mod daily_bookmarks;
mod daily_history;
mod daily_settings;
mod daily_tables;
mod daily_tabs_ws;
mod error;
mod store;
mod tables;

pub use daily_tables::{
    BOOKMARK_FOLDERS_TABLE, BOOKMARKS_TABLE, CLOSED_HISTORY_TABLE, HISTORY_TABLE, SETTINGS_TABLE,
    StoredBookmark, StoredBookmarkFolder, StoredHistoryEntry, StoredSetting, StoredTabGroup,
    StoredWorkspace, TAB_GROUPS_TABLE, WORKSPACES_TABLE,
};
pub use error::StoreError;
pub use store::BrowserStore;
pub use tables::{SESSIONS_TABLE, StoredTabRecord, TABS_TABLE, UNDO_TABLE, UndoEntry};
