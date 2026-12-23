//! Durable `redb`-backed session, tab, and undo storage for `axp-browser`.

mod daily_bookmarks;
mod daily_downloads;
mod daily_history;
mod daily_profiles_windows;
mod daily_settings;
mod daily_tables;
mod daily_tabs_ws;
mod error;
mod store;
mod tables;

pub use daily_downloads::DownloadRecord;
pub use daily_profiles_windows::{ProfileRecord, WindowRecord};
pub use daily_tables::{
    BOOKMARK_FOLDERS_TABLE, BOOKMARKS_TABLE, CLOSED_HISTORY_TABLE, HISTORY_TABLE, SETTINGS_TABLE,
    StoredBookmark, StoredBookmarkFolder, StoredHistoryEntry, StoredSetting, StoredTabGroup,
    StoredWorkspace, TAB_GROUPS_TABLE, WORKSPACES_TABLE,
};
pub use error::StoreError;
pub use store::BrowserStore;
pub use tables::{
    CLOSED_WINDOWS_TABLE, DOWNLOADS_TABLE, PROFILES_TABLE, SESSIONS_TABLE, StoredTabRecord,
    TABS_TABLE, UNDO_TABLE, UndoEntry, WINDOWS_TABLE,
};
