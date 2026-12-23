//! Wave 1 daily-driver `browser.*` capability identifiers.

/// Capability name for listing bookmarks and bookmark folders.
pub const BROWSER_BOOKMARKS_LIST: &str = "browser.bookmarks.list";
/// Capability name for searching bookmarks.
pub const BROWSER_BOOKMARKS_SEARCH: &str = "browser.bookmarks.search";
/// Capability name for adding a bookmark.
pub const BROWSER_BOOKMARKS_ADD: &str = "browser.bookmarks.add";
/// Capability name for editing an existing bookmark.
pub const BROWSER_BOOKMARKS_EDIT: &str = "browser.bookmarks.edit";
/// Capability name for moving a bookmark to a folder or position.
pub const BROWSER_BOOKMARKS_MOVE: &str = "browser.bookmarks.move";
/// Capability name for removing a bookmark.
pub const BROWSER_BOOKMARKS_REMOVE: &str = "browser.bookmarks.remove";
/// Capability name for creating a bookmark folder.
pub const BROWSER_BOOKMARKS_FOLDER_CREATE: &str = "browser.bookmarks.folder_create";
/// Capability name for removing a bookmark folder.
pub const BROWSER_BOOKMARKS_FOLDER_REMOVE: &str = "browser.bookmarks.folder_remove";
/// Capability name for importing bookmarks and folders.
pub const BROWSER_BOOKMARKS_IMPORT: &str = "browser.bookmarks.import";
/// Capability name for exporting bookmarks and folders.
pub const BROWSER_BOOKMARKS_EXPORT: &str = "browser.bookmarks.export";

/// Capability name for searching browsing history.
pub const BROWSER_HISTORY_SEARCH: &str = "browser.history.search";
/// Capability name for listing browsing history.
pub const BROWSER_HISTORY_LIST: &str = "browser.history.list";
/// Capability name for revisiting a browsing history entry.
pub const BROWSER_HISTORY_REVISIT: &str = "browser.history.revisit";
/// Capability name for restoring the most recently closed history entry.
pub const BROWSER_HISTORY_RESTORE: &str = "browser.history.restore";
/// Capability name for deleting a browsing history entry.
pub const BROWSER_HISTORY_DELETE_ENTRY: &str = "browser.history.delete_entry";
/// Capability name for clearing browsing history.
pub const BROWSER_HISTORY_CLEAR: &str = "browser.history.clear";

/// Capability name for creating a tab group.
pub const BROWSER_TAB_GROUPS_CREATE: &str = "browser.tab_groups.create";
/// Capability name for renaming a tab group.
pub const BROWSER_TAB_GROUPS_RENAME: &str = "browser.tab_groups.rename";
/// Capability name for setting a tab group color.
pub const BROWSER_TAB_GROUPS_SET_COLOR: &str = "browser.tab_groups.set_color";
/// Capability name for collapsing a tab group.
pub const BROWSER_TAB_GROUPS_COLLAPSE: &str = "browser.tab_groups.collapse";
/// Capability name for expanding a tab group.
pub const BROWSER_TAB_GROUPS_EXPAND: &str = "browser.tab_groups.expand";
/// Capability name for adding a tab to a tab group.
pub const BROWSER_TAB_GROUPS_ADD_TAB: &str = "browser.tab_groups.add_tab";
/// Capability name for removing a tab from a tab group.
pub const BROWSER_TAB_GROUPS_REMOVE_TAB: &str = "browser.tab_groups.remove_tab";
/// Capability name for ungrouping a tab group.
pub const BROWSER_TAB_GROUPS_UNGROUP: &str = "browser.tab_groups.ungroup";
/// Capability name for moving a tab group.
pub const BROWSER_TAB_GROUPS_MOVE: &str = "browser.tab_groups.move";
/// Capability name for saving a tab group.
pub const BROWSER_TAB_GROUPS_SAVE: &str = "browser.tab_groups.save";
/// Capability name for restoring a saved tab group.
pub const BROWSER_TAB_GROUPS_RESTORE: &str = "browser.tab_groups.restore";
/// Capability name for closing a tab group.
pub const BROWSER_TAB_GROUPS_CLOSE: &str = "browser.tab_groups.close";

/// Capability name for listing workspaces.
pub const BROWSER_WORKSPACES_LIST: &str = "browser.workspaces.list";
/// Capability name for creating a workspace.
pub const BROWSER_WORKSPACES_CREATE: &str = "browser.workspaces.create";
/// Capability name for renaming a workspace.
pub const BROWSER_WORKSPACES_RENAME: &str = "browser.workspaces.rename";
/// Capability name for switching the active workspace.
pub const BROWSER_WORKSPACES_SWITCH: &str = "browser.workspaces.switch";
/// Capability name for organizing tabs within a workspace.
pub const BROWSER_WORKSPACES_ORGANIZE: &str = "browser.workspaces.organize";
/// Capability name for saving a workspace.
pub const BROWSER_WORKSPACES_SAVE: &str = "browser.workspaces.save";
/// Capability name for restoring a saved workspace.
pub const BROWSER_WORKSPACES_RESTORE: &str = "browser.workspaces.restore";
/// Capability name for deleting a workspace.
pub const BROWSER_WORKSPACES_DELETE: &str = "browser.workspaces.delete";

/// Capability name for reading browser settings.
pub const BROWSER_SETTINGS_READ: &str = "browser.settings.read";
/// Capability name for searching browser settings.
pub const BROWSER_SETTINGS_SEARCH: &str = "browser.settings.search";
/// Capability name for modifying a browser setting.
pub const BROWSER_SETTINGS_MODIFY: &str = "browser.settings.modify";
/// Capability name for resetting browser settings.
pub const BROWSER_SETTINGS_RESET: &str = "browser.settings.reset";
/// Capability name for configuring accessibility zoom level.
pub const BROWSER_SETTINGS_ACCESSIBILITY_ZOOM: &str = "browser.settings.accessibility_zoom";
/// Capability name for toggling accessibility reader mode.
pub const BROWSER_SETTINGS_ACCESSIBILITY_READER_MODE: &str =
    "browser.settings.accessibility_reader_mode";
/// Capability name for configuring accessibility keyboard navigation.
pub const BROWSER_SETTINGS_ACCESSIBILITY_KEYBOARD_NAV: &str =
    "browser.settings.accessibility_keyboard_nav";
/// Capability name for configuring accessibility appearance preferences.
pub const BROWSER_SETTINGS_ACCESSIBILITY_APPEARANCE: &str =
    "browser.settings.accessibility_appearance";

/// All 44 Wave 1 daily-driver `browser.*` capability names.
pub const DAILY_WAVE1_CAPABILITIES: &[&str] = &[
    BROWSER_BOOKMARKS_LIST,
    BROWSER_BOOKMARKS_SEARCH,
    BROWSER_BOOKMARKS_ADD,
    BROWSER_BOOKMARKS_EDIT,
    BROWSER_BOOKMARKS_MOVE,
    BROWSER_BOOKMARKS_REMOVE,
    BROWSER_BOOKMARKS_FOLDER_CREATE,
    BROWSER_BOOKMARKS_FOLDER_REMOVE,
    BROWSER_BOOKMARKS_IMPORT,
    BROWSER_BOOKMARKS_EXPORT,
    BROWSER_HISTORY_SEARCH,
    BROWSER_HISTORY_LIST,
    BROWSER_HISTORY_REVISIT,
    BROWSER_HISTORY_RESTORE,
    BROWSER_HISTORY_DELETE_ENTRY,
    BROWSER_HISTORY_CLEAR,
    BROWSER_TAB_GROUPS_CREATE,
    BROWSER_TAB_GROUPS_RENAME,
    BROWSER_TAB_GROUPS_SET_COLOR,
    BROWSER_TAB_GROUPS_COLLAPSE,
    BROWSER_TAB_GROUPS_EXPAND,
    BROWSER_TAB_GROUPS_ADD_TAB,
    BROWSER_TAB_GROUPS_REMOVE_TAB,
    BROWSER_TAB_GROUPS_UNGROUP,
    BROWSER_TAB_GROUPS_MOVE,
    BROWSER_TAB_GROUPS_SAVE,
    BROWSER_TAB_GROUPS_RESTORE,
    BROWSER_TAB_GROUPS_CLOSE,
    BROWSER_WORKSPACES_LIST,
    BROWSER_WORKSPACES_CREATE,
    BROWSER_WORKSPACES_RENAME,
    BROWSER_WORKSPACES_SWITCH,
    BROWSER_WORKSPACES_ORGANIZE,
    BROWSER_WORKSPACES_SAVE,
    BROWSER_WORKSPACES_RESTORE,
    BROWSER_WORKSPACES_DELETE,
    BROWSER_SETTINGS_READ,
    BROWSER_SETTINGS_SEARCH,
    BROWSER_SETTINGS_MODIFY,
    BROWSER_SETTINGS_RESET,
    BROWSER_SETTINGS_ACCESSIBILITY_ZOOM,
    BROWSER_SETTINGS_ACCESSIBILITY_READER_MODE,
    BROWSER_SETTINGS_ACCESSIBILITY_KEYBOARD_NAV,
    BROWSER_SETTINGS_ACCESSIBILITY_APPEARANCE,
];

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use super::DAILY_WAVE1_CAPABILITIES;

    #[test]
    fn daily_wave1_capabilities_are_44_and_unique() {
        assert_eq!(DAILY_WAVE1_CAPABILITIES.len(), 44);
        let unique: HashSet<&str> = DAILY_WAVE1_CAPABILITIES.iter().copied().collect();
        assert_eq!(unique.len(), 44);
    }
}
