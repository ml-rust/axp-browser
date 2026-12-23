//! Versioned `browser.*` capability schemas, authenticated `OpaqueRef` codec,
//! and action receipt contracts bound to AXP `1.0`.

mod ai;
mod atomic_fs;
mod backend;
mod capabilities;
mod daily_capabilities;
mod devtools;
mod diagnostics;
mod error;
mod ext;
mod host_event;
mod lifecycle;
mod opaque_ref;
mod permissions;
mod privacy;
mod settings;
mod shell_control;
mod svg;

pub use ai::{AiCapabilityKind, AiMode, AiProviderKind};
pub use atomic_fs::{check_path_not_symlink, unique_temp_path, write_and_sync_temp};
pub use backend::{CompatSwitchFencingOutcome, EngineBackendKind, MissingCapabilityEvent};
pub use capabilities::{
    ALL_BROWSER_CAPABILITIES, ActionReceipt, ActionStatus, BROWSER_ACT, BROWSER_BATCH,
    BROWSER_CAPTURE, BROWSER_CLOSE, BROWSER_CONTROL, BROWSER_COOKIES, BROWSER_FIND,
    BROWSER_NAVIGATE, BROWSER_OBSERVE, BROWSER_OPEN, BROWSER_QUERY, BROWSER_TABS, BROWSER_TRANSFER,
    BROWSER_UI_CHROME_CONTROL_INVOKE, BROWSER_UI_CHROME_CONTROLS_LIST, BROWSER_UI_MENU_INVOKE,
    BROWSER_UI_MENU_LIST, BROWSER_UI_SHORTCUT_INVOKE, BROWSER_UNDO, BROWSER_WAIT, ControlAction,
    ControlOwner, axp_protocol_version,
};
pub use daily_capabilities::{
    BROWSER_BOOKMARKS_ADD, BROWSER_BOOKMARKS_EDIT, BROWSER_BOOKMARKS_EXPORT,
    BROWSER_BOOKMARKS_FOLDER_CREATE, BROWSER_BOOKMARKS_FOLDER_REMOVE, BROWSER_BOOKMARKS_IMPORT,
    BROWSER_BOOKMARKS_LIST, BROWSER_BOOKMARKS_MOVE, BROWSER_BOOKMARKS_REMOVE,
    BROWSER_BOOKMARKS_SEARCH, BROWSER_HISTORY_CLEAR, BROWSER_HISTORY_DELETE_ENTRY,
    BROWSER_HISTORY_LIST, BROWSER_HISTORY_RESTORE, BROWSER_HISTORY_REVISIT, BROWSER_HISTORY_SEARCH,
    BROWSER_SETTINGS_ACCESSIBILITY_APPEARANCE, BROWSER_SETTINGS_ACCESSIBILITY_KEYBOARD_NAV,
    BROWSER_SETTINGS_ACCESSIBILITY_READER_MODE, BROWSER_SETTINGS_ACCESSIBILITY_ZOOM,
    BROWSER_SETTINGS_MODIFY, BROWSER_SETTINGS_READ, BROWSER_SETTINGS_RESET,
    BROWSER_SETTINGS_SEARCH, BROWSER_TAB_GROUPS_ADD_TAB, BROWSER_TAB_GROUPS_CLOSE,
    BROWSER_TAB_GROUPS_COLLAPSE, BROWSER_TAB_GROUPS_CREATE, BROWSER_TAB_GROUPS_EXPAND,
    BROWSER_TAB_GROUPS_MOVE, BROWSER_TAB_GROUPS_REMOVE_TAB, BROWSER_TAB_GROUPS_RENAME,
    BROWSER_TAB_GROUPS_RESTORE, BROWSER_TAB_GROUPS_SAVE, BROWSER_TAB_GROUPS_SET_COLOR,
    BROWSER_TAB_GROUPS_UNGROUP, BROWSER_WORKSPACES_CREATE, BROWSER_WORKSPACES_DELETE,
    BROWSER_WORKSPACES_LIST, BROWSER_WORKSPACES_ORGANIZE, BROWSER_WORKSPACES_RENAME,
    BROWSER_WORKSPACES_RESTORE, BROWSER_WORKSPACES_SAVE, BROWSER_WORKSPACES_SWITCH,
    DAILY_WAVE1_CAPABILITIES,
};
pub use devtools::{
    DevToolsConsoleEntry, DevToolsDomNode, DevToolsNetworkEntry, DevToolsPerfMetrics,
    DevToolsSnapshot, DevToolsSourceEntry, DevToolsStorageEntry, MAX_DEVTOOLS_ROWS,
};
pub use diagnostics::{
    BrokenSiteCategory, BrokenSiteReport, CrashKind, CrashReport, sanitize_report_url,
};
pub use error::ProtoError;
pub use ext::{
    ExtensionCapability, ExtensionEntry, ExtensionId, ExtensionKind, ext_capability_name,
};
pub use host_event::{DownloadProgressEvent, DownloadState, HostEvent, MAX_HOST_EVENT_BYTES};
pub use lifecycle::{DiscardBlocker, DiscardBlockers, TabLifecycleState};
pub use opaque_ref::{OPAQUE_REF_BYTES, OpaqueRef, OpaqueRefPayload, SessionKey};
pub use permissions::{AgentGrantScope, ModalityKind, PermissionDecision, PermissionKind};
pub use privacy::{ShieldMode, ThirdPartyCookiePolicy, TlsCertSummary};
pub use settings::{
    ACCENT_SWATCHES, AutoplayPolicy, BOOKMARKS_URL, BrowserSettings, CRASHES_URL,
    ContentBlockingSettings, DOWNLOADS_URL, EXTENSIONS_URL, FilterListKind, HISTORY_URL,
    LayoutPreference, PASSWORDS_URL, REPORT_SITE_URL, SETTINGS_URL, SearchEngine, SettingsCategory,
    ThemePreference, WELCOME_URL, load_settings, save_settings,
};
pub use shell_control::{
    ControlPrivilege, MAX_CONTROL_FRAME_BYTES, ShellControlAuth, ShellControlCommand,
    ShellControlRequest, ShellControlResponse, decode_control_frame, decode_control_request,
    decode_control_response, encode_control_frame, encode_control_request, encode_control_response,
};
pub use svg::{
    SvgClipRect, SvgDisplayList, SvgDrawCmd, SvgFillRule, SvgGradientStop, SvgLineCap, SvgLineJoin,
    SvgLinearGradient, SvgPaint, SvgPathSegment, SvgRadialGradient, SvgStyle, SvgTransform,
    SvgViewBox, sample_gradient_stops,
};
