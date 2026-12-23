//! Durable `redb`-backed session, tab, and undo storage for `axp-browser`.

mod daily_bookmarks;
mod daily_devtools;
mod daily_downloads;
mod daily_history;
mod daily_interaction;
mod daily_profiles_windows;
mod daily_settings;
mod daily_tables;
mod daily_tabs_nav;
mod daily_tabs_ws;
mod daily_wave4a;
mod daily_wave4b;
mod daily_wave5a;
mod daily_wave5b;
mod error;
mod store;
mod tables;

pub use daily_devtools::{DevToolsBreakpointRecord, DevToolsNetRuleRecord, DevToolsSessionRecord};
pub use daily_downloads::DownloadRecord;
pub use daily_interaction::{ClipboardRecord, DialogRecord, InteractionStateRecord};
pub use daily_profiles_windows::{ProfileRecord, WindowRecord};
pub use daily_tables::{
    BOOKMARK_FOLDERS_TABLE, BOOKMARKS_TABLE, CLOSED_HISTORY_TABLE, HISTORY_TABLE, SETTINGS_TABLE,
    StoredBookmark, StoredBookmarkFolder, StoredHistoryEntry, StoredSetting, StoredTabGroup,
    StoredWorkspace, TAB_GROUPS_TABLE, WORKSPACES_TABLE,
};
pub use daily_tabs_nav::{ClosedTabRecord, FindBarStateRecord, SearchEngineRecord, TabMetaRecord};
pub use daily_wave4a::{FramesStateRecord, MediaStateRecord, ReadingListRecord};
pub use daily_wave4b::{ContainerRecord, PasskeyRecord, PrivacyConfigRecord, StoredCookieRecord};
pub use daily_wave5a::{
    AddressRecord, CredentialMetaRecord, PromptItemRecord, SitePermissionRecord,
};
pub use daily_wave5b::{ExtensionRecord, PdfDocRecord, RecordingRecord};
pub use error::StoreError;
pub use store::BrowserStore;
pub use tables::{
    ADDRESSES_TABLE, AUTH_CONTAINERS_TABLE, CLIPBOARD_TABLE, CLOSED_TABS_TABLE,
    CLOSED_WINDOWS_TABLE, COOKIES_TABLE, CREDENTIALS_META_TABLE, DEVTOOLS_BREAKPOINTS_TABLE,
    DEVTOOLS_NET_RULES_TABLE, DEVTOOLS_SESSIONS_TABLE, DIALOGS_TABLE, DOWNLOADS_TABLE,
    EXTENSIONS_TABLE, FIND_BAR_TABLE, FRAMES_STATE_TABLE, INTERACTION_STATE_TABLE,
    MEDIA_STATE_TABLE, PASSKEYS_TABLE, PDF_DOCS_TABLE, PERMISSIONS_TABLE, PRIVACY_CONFIG_TABLE,
    PROFILES_TABLE, PROMPTS_TABLE, READING_LIST_TABLE, RECORDINGS_TABLE, SEARCH_ENGINES_TABLE,
    SESSIONS_TABLE, StoredTabRecord, TAB_META_TABLE, TABS_TABLE, UNDO_TABLE, UndoEntry,
    WINDOWS_TABLE,
};
