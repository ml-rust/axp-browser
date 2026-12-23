//! Wave 2a daily-driver `browser.*` capability identifiers (`downloads`, `profiles`, `windows`).

/// Capability name for listing active, paused, completed, and failed downloads.
pub const BROWSER_DOWNLOADS_LIST: &str = "browser.downloads.list";
/// Capability name for starting a new download.
pub const BROWSER_DOWNLOADS_START: &str = "browser.downloads.start";
/// Capability name for pausing an in-progress download.
pub const BROWSER_DOWNLOADS_PAUSE: &str = "browser.downloads.pause";
/// Capability name for resuming a paused download.
pub const BROWSER_DOWNLOADS_RESUME: &str = "browser.downloads.resume";
/// Capability name for canceling an active or paused download.
pub const BROWSER_DOWNLOADS_CANCEL: &str = "browser.downloads.cancel";
/// Capability name for retrying a failed or interrupted download.
pub const BROWSER_DOWNLOADS_RETRY: &str = "browser.downloads.retry";
/// Capability name for revealing a downloaded file's location on disk.
pub const BROWSER_DOWNLOADS_LOCATE: &str = "browser.downloads.locate";
/// Capability name for inspecting download metadata.
pub const BROWSER_DOWNLOADS_INSPECT: &str = "browser.downloads.inspect";
/// Capability name for removing an entry from the downloads list.
pub const BROWSER_DOWNLOADS_REMOVE_ENTRY: &str = "browser.downloads.remove_entry";
/// Capability name for clearing completed download entries from the list.
pub const BROWSER_DOWNLOADS_CLEAR_COMPLETED: &str = "browser.downloads.clear_completed";
/// Capability name for opening a file picker dialog.
pub const BROWSER_DOWNLOADS_FILE_PICKER_OPEN: &str = "browser.downloads.file_picker_open";
/// Capability name for opening a directory picker dialog.
pub const BROWSER_DOWNLOADS_DIRECTORY_PICKER_OPEN: &str = "browser.downloads.directory_picker_open";
/// Capability name for opening a save-file picker dialog.
pub const BROWSER_DOWNLOADS_SAVE_FILE_PICKER_OPEN: &str = "browser.downloads.save_file_picker_open";
/// Capability name for uploading local files via drag-and-drop.
pub const BROWSER_DOWNLOADS_DRAG_FILE_UPLOAD: &str = "browser.downloads.drag_file_upload";
/// Capability name for keeping a dangerous or unverified download.
pub const BROWSER_DOWNLOADS_KEEP_DANGEROUS: &str = "browser.downloads.keep_dangerous";
/// Capability name for discarding a dangerous or unverified download.
pub const BROWSER_DOWNLOADS_DISCARD_DANGEROUS: &str = "browser.downloads.discard_dangerous";
/// Capability name for opening a downloaded file with an external handler.
pub const BROWSER_DOWNLOADS_OPEN_DOWNLOADED_FILE: &str = "browser.downloads.open_downloaded_file";
/// Capability name for setting the default download directory.
pub const BROWSER_DOWNLOADS_SET_DEFAULT_DIR: &str = "browser.downloads.set_default_dir";

/// Capability name for listing available browser profiles.
pub const BROWSER_PROFILES_LIST: &str = "browser.profiles.list";
/// Capability name for creating a new browser profile.
pub const BROWSER_PROFILES_CREATE: &str = "browser.profiles.create";
/// Capability name for switching the active browser profile.
pub const BROWSER_PROFILES_SWITCH: &str = "browser.profiles.switch";
/// Capability name for configuring browser profile settings.
pub const BROWSER_PROFILES_CONFIGURE: &str = "browser.profiles.configure";
/// Capability name for running a window or context with isolated profile storage.
pub const BROWSER_PROFILES_ISOLATE: &str = "browser.profiles.isolate";
/// Capability name for deleting a browser profile.
pub const BROWSER_PROFILES_DELETE: &str = "browser.profiles.delete";

/// Capability name for creating a new standard browser window.
pub const BROWSER_WINDOWS_CREATE: &str = "browser.windows.create";
/// Capability name for creating a new private or incognito browser window.
pub const BROWSER_WINDOWS_CREATE_INCOGNITO: &str = "browser.windows.create_incognito";
/// Capability name for closing a browser window.
pub const BROWSER_WINDOWS_CLOSE: &str = "browser.windows.close";
/// Capability name for focusing a browser window.
pub const BROWSER_WINDOWS_FOCUS: &str = "browser.windows.focus";
/// Capability name for listing open browser windows.
pub const BROWSER_WINDOWS_LIST: &str = "browser.windows.list";
/// Capability name for resizing a browser window.
pub const BROWSER_WINDOWS_RESIZE: &str = "browser.windows.resize";
/// Capability name for moving a browser window.
pub const BROWSER_WINDOWS_MOVE: &str = "browser.windows.move";
/// Capability name for minimizing a browser window.
pub const BROWSER_WINDOWS_MINIMIZE: &str = "browser.windows.minimize";
/// Capability name for maximizing a browser window.
pub const BROWSER_WINDOWS_MAXIMIZE: &str = "browser.windows.maximize";
/// Capability name for toggling fullscreen mode on a browser window.
pub const BROWSER_WINDOWS_FULLSCREEN: &str = "browser.windows.fullscreen";
/// Capability name for opening two tabs in a split view.
pub const BROWSER_WINDOWS_SPLIT_VIEW: &str = "browser.windows.split_view";
/// Capability name for tiling multiple browser windows or panes.
pub const BROWSER_WINDOWS_TILE: &str = "browser.windows.tile";
/// Capability name for restoring a recently closed browser window.
pub const BROWSER_WINDOWS_RESTORE_CLOSED: &str = "browser.windows.restore_closed";
/// Capability name for resizing an active split view divider.
pub const BROWSER_WINDOWS_SPLIT_VIEW_RESIZE: &str = "browser.windows.split_view_resize";
/// Capability name for swapping the two panes in an active split view.
pub const BROWSER_WINDOWS_SPLIT_VIEW_SWAP: &str = "browser.windows.split_view_swap";
/// Capability name for closing an active split view layout.
pub const BROWSER_WINDOWS_SPLIT_VIEW_CLOSE: &str = "browser.windows.split_view_close";
/// Capability name for merging tabs from one or more windows into a target window.
pub const BROWSER_WINDOWS_MERGE_WINDOWS: &str = "browser.windows.merge_windows";
/// Capability name for exiting fullscreen mode on a browser window.
pub const BROWSER_WINDOWS_EXIT_FULLSCREEN: &str = "browser.windows.exit_fullscreen";
/// Capability name for releasing active pointer lock in a browser window.
pub const BROWSER_WINDOWS_EXIT_POINTER_LOCK: &str = "browser.windows.exit_pointer_lock";
/// Capability name for toggling always-on-top stacking for a browser window.
pub const BROWSER_WINDOWS_ALWAYS_ON_TOP_TOGGLE: &str = "browser.windows.always_on_top_toggle";

/// Complete list of all 44 Wave 2a daily-driver capability identifiers.
pub const DAILY_WAVE2A_CAPABILITIES: &[&str] = &[
    BROWSER_DOWNLOADS_LIST,
    BROWSER_DOWNLOADS_START,
    BROWSER_DOWNLOADS_PAUSE,
    BROWSER_DOWNLOADS_RESUME,
    BROWSER_DOWNLOADS_CANCEL,
    BROWSER_DOWNLOADS_RETRY,
    BROWSER_DOWNLOADS_LOCATE,
    BROWSER_DOWNLOADS_INSPECT,
    BROWSER_DOWNLOADS_REMOVE_ENTRY,
    BROWSER_DOWNLOADS_CLEAR_COMPLETED,
    BROWSER_DOWNLOADS_FILE_PICKER_OPEN,
    BROWSER_DOWNLOADS_DIRECTORY_PICKER_OPEN,
    BROWSER_DOWNLOADS_SAVE_FILE_PICKER_OPEN,
    BROWSER_DOWNLOADS_DRAG_FILE_UPLOAD,
    BROWSER_DOWNLOADS_KEEP_DANGEROUS,
    BROWSER_DOWNLOADS_DISCARD_DANGEROUS,
    BROWSER_DOWNLOADS_OPEN_DOWNLOADED_FILE,
    BROWSER_DOWNLOADS_SET_DEFAULT_DIR,
    BROWSER_PROFILES_LIST,
    BROWSER_PROFILES_CREATE,
    BROWSER_PROFILES_SWITCH,
    BROWSER_PROFILES_CONFIGURE,
    BROWSER_PROFILES_ISOLATE,
    BROWSER_PROFILES_DELETE,
    BROWSER_WINDOWS_CREATE,
    BROWSER_WINDOWS_CREATE_INCOGNITO,
    BROWSER_WINDOWS_CLOSE,
    BROWSER_WINDOWS_FOCUS,
    BROWSER_WINDOWS_LIST,
    BROWSER_WINDOWS_RESIZE,
    BROWSER_WINDOWS_MOVE,
    BROWSER_WINDOWS_MINIMIZE,
    BROWSER_WINDOWS_MAXIMIZE,
    BROWSER_WINDOWS_FULLSCREEN,
    BROWSER_WINDOWS_SPLIT_VIEW,
    BROWSER_WINDOWS_TILE,
    BROWSER_WINDOWS_RESTORE_CLOSED,
    BROWSER_WINDOWS_SPLIT_VIEW_RESIZE,
    BROWSER_WINDOWS_SPLIT_VIEW_SWAP,
    BROWSER_WINDOWS_SPLIT_VIEW_CLOSE,
    BROWSER_WINDOWS_MERGE_WINDOWS,
    BROWSER_WINDOWS_EXIT_FULLSCREEN,
    BROWSER_WINDOWS_EXIT_POINTER_LOCK,
    BROWSER_WINDOWS_ALWAYS_ON_TOP_TOGGLE,
];
