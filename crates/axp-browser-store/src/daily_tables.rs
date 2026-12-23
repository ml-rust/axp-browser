//! `redb` table definitions and record types for Wave 1 daily-driver domains.

use redb::TableDefinition;
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Bookmarks table (`bookmark_id -> JSON`).
pub const BOOKMARKS_TABLE: TableDefinition<&str, &str> = TableDefinition::new("bookmarks");

/// Bookmark folders table (`folder_id -> JSON`).
pub const BOOKMARK_FOLDERS_TABLE: TableDefinition<&str, &str> =
    TableDefinition::new("bookmark_folders");

/// History entries table (`entry_id -> JSON`).
pub const HISTORY_TABLE: TableDefinition<u64, &str> = TableDefinition::new("history");

/// Closed history entries table (`entry_id -> JSON`) used for restore.
pub const CLOSED_HISTORY_TABLE: TableDefinition<u64, &str> = TableDefinition::new("closed_history");

/// Tab groups table (`group_id -> JSON`).
pub const TAB_GROUPS_TABLE: TableDefinition<&str, &str> = TableDefinition::new("tab_groups");

/// Workspaces table (`workspace_id -> JSON`).
pub const WORKSPACES_TABLE: TableDefinition<&str, &str> = TableDefinition::new("workspaces");

/// Settings table (`key -> JSON`).
pub const SETTINGS_TABLE: TableDefinition<&str, &str> = TableDefinition::new("settings");

/// Durable representation of a saved bookmark.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoredBookmark {
    /// Stable bookmark identifier.
    pub id: String,
    /// Display title.
    pub title: String,
    /// Target URL.
    pub url: String,
    /// Optional containing folder identifier.
    pub folder_id: Option<String>,
    /// Display order within its folder.
    pub order: u32,
    /// Creation timestamp in Unix milliseconds.
    pub created_at_millis: u64,
}

/// Durable representation of a bookmark folder.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoredBookmarkFolder {
    /// Stable folder identifier.
    pub id: String,
    /// Folder name.
    pub name: String,
    /// Optional parent folder identifier.
    pub parent_id: Option<String>,
    /// Display order within its parent folder.
    pub order: u32,
    /// Creation timestamp in Unix milliseconds.
    pub created_at_millis: u64,
}

/// Durable representation of a browsing history entry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoredHistoryEntry {
    /// Monotonic history entry identifier.
    pub id: u64,
    /// Visited URL.
    pub url: String,
    /// Page title at visit time.
    pub title: String,
    /// Last visit timestamp in Unix milliseconds.
    pub visited_at_millis: u64,
    /// Total visit count recorded for this entry.
    pub visit_count: u32,
    /// Whether the tab/entry was closed and eligible for restore.
    pub closed: bool,
}

/// Durable representation of a tab group.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoredTabGroup {
    /// Stable tab group identifier.
    pub id: String,
    /// Display title of the group.
    pub title: String,
    /// Group color label or hex value.
    pub color: String,
    /// Whether the group is collapsed in the UI.
    pub collapsed: bool,
    /// Ordered member tab identifiers.
    pub tab_ids: Vec<u64>,
    /// Display order among groups.
    pub order: u32,
    /// Whether the group is explicitly saved for later restore.
    pub saved: bool,
}

/// Durable representation of a browser workspace.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoredWorkspace {
    /// Stable workspace identifier.
    pub id: String,
    /// Display name of the workspace.
    pub name: String,
    /// Whether this workspace is currently active.
    pub active: bool,
    /// Ordered tab identifiers belonging to this workspace.
    pub tab_ids: Vec<u64>,
    /// Ordered tab group identifiers belonging to this workspace.
    pub group_ids: Vec<String>,
    /// Whether the workspace is explicitly saved for later restore.
    pub saved: bool,
    /// Last update timestamp in Unix milliseconds.
    pub updated_at_millis: u64,
}

/// Durable representation of a browser setting entry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoredSetting {
    /// Canonical setting key.
    pub key: String,
    /// JSON value of the setting.
    pub value: Value,
    /// Logical category name (for example `"accessibility"`).
    pub category: String,
    /// Last update timestamp in Unix milliseconds.
    pub updated_at_millis: u64,
}
