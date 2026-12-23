//! `redb` table definitions and serializable record types.

use redb::TableDefinition;
use serde::{Deserialize, Serialize};

/// Session metadata table (`session_id -> JSON`).
pub const SESSIONS_TABLE: TableDefinition<&str, &str> = TableDefinition::new("sessions");

/// Open tab records table (`tab_id -> JSON`).
pub const TABS_TABLE: TableDefinition<u64, &str> = TableDefinition::new("tabs");

/// Undo entries table (`undo_token -> JSON`).
pub const UNDO_TABLE: TableDefinition<&str, &str> = TableDefinition::new("undo");

/// Download records table (`download_id -> JSON`).
pub const DOWNLOADS_TABLE: TableDefinition<&str, &str> = TableDefinition::new("downloads");

/// Profile records table (`profile_id -> JSON`).
pub const PROFILES_TABLE: TableDefinition<&str, &str> = TableDefinition::new("profiles");

/// Open window records table (`window_id -> JSON`).
pub const WINDOWS_TABLE: TableDefinition<&str, &str> = TableDefinition::new("windows");

/// Recently closed window records table (`window_id -> JSON`).
pub const CLOSED_WINDOWS_TABLE: TableDefinition<&str, &str> =
    TableDefinition::new("closed_windows");

/// Open tab metadata table (`tab_id_str -> JSON`).
pub const TAB_META_TABLE: TableDefinition<&str, &str> = TableDefinition::new("tab_meta");

/// Recently closed tab records table (`id -> JSON`).
pub const CLOSED_TABS_TABLE: TableDefinition<&str, &str> = TableDefinition::new("closed_tabs");

/// Configured search engine records table (`engine_id -> JSON`).
pub const SEARCH_ENGINES_TABLE: TableDefinition<&str, &str> =
    TableDefinition::new("search_engines");

/// Per-tab find-bar state table (`tab_id_str -> JSON`).
pub const FIND_BAR_TABLE: TableDefinition<&str, &str> = TableDefinition::new("find_bar");

/// Per-tab devtools session state table (`tab_id_str -> JSON`).
pub const DEVTOOLS_SESSIONS_TABLE: TableDefinition<&str, &str> =
    TableDefinition::new("devtools_sessions");

/// Debugger breakpoint records table (`breakpoint_id -> JSON`).
pub const DEVTOOLS_BREAKPOINTS_TABLE: TableDefinition<&str, &str> =
    TableDefinition::new("devtools_breakpoints");

/// Network interception and mock rule records table (`rule_id -> JSON`).
pub const DEVTOOLS_NET_RULES_TABLE: TableDefinition<&str, &str> =
    TableDefinition::new("devtools_net_rules");

/// Clipboard snapshot records table (`clipboard_id -> JSON`).
pub const CLIPBOARD_TABLE: TableDefinition<&str, &str> = TableDefinition::new("clipboard");

/// Per-tab browser dialog records table (`tab_id_str -> JSON`).
pub const DIALOGS_TABLE: TableDefinition<&str, &str> = TableDefinition::new("dialogs");

/// Per-tab interaction state records table (`tab_id_str -> JSON`).
pub const INTERACTION_STATE_TABLE: TableDefinition<&str, &str> =
    TableDefinition::new("interaction_state");

/// Per-tab media state records table (`tab_id -> JSON bytes`).
pub const MEDIA_STATE_TABLE: TableDefinition<&str, &[u8]> = TableDefinition::new("media_state");

/// Reading list item records table (`id -> JSON bytes`).
pub const READING_LIST_TABLE: TableDefinition<&str, &[u8]> = TableDefinition::new("reading_list");

/// Per-tab frames state records table (`tab_id -> JSON bytes`).
pub const FRAMES_STATE_TABLE: TableDefinition<&str, &[u8]> = TableDefinition::new("frames_state");

/// Privacy configuration records table (`key -> JSON bytes`).
pub const PRIVACY_CONFIG_TABLE: TableDefinition<&str, &[u8]> =
    TableDefinition::new("privacy_config");

/// Cookie store records table (`key -> JSON bytes`).
pub const COOKIES_TABLE: TableDefinition<&str, &[u8]> = TableDefinition::new("cookies_store");

/// Auth isolation container records table (`id -> JSON bytes`).
pub const AUTH_CONTAINERS_TABLE: TableDefinition<&str, &[u8]> =
    TableDefinition::new("auth_containers");

/// Passkey metadata records table (`id -> JSON bytes`).
pub const PASSKEYS_TABLE: TableDefinition<&str, &[u8]> = TableDefinition::new("passkeys");

/// Credential metadata records table (`id -> JSON bytes`, never raw passwords).
pub const CREDENTIALS_META_TABLE: TableDefinition<&str, &[u8]> =
    TableDefinition::new("credentials_meta");

/// Autofill address records table (`id -> JSON bytes`).
pub const ADDRESSES_TABLE: TableDefinition<&str, &[u8]> =
    TableDefinition::new("autofill_addresses");

/// Queued prompt records table (`id -> JSON bytes`).
pub const PROMPTS_TABLE: TableDefinition<&str, &[u8]> = TableDefinition::new("prompts_queue");

/// Site permission records table (`key -> JSON bytes`).
pub const PERMISSIONS_TABLE: TableDefinition<&str, &[u8]> =
    TableDefinition::new("site_permissions");

/// Installed browser extension records table (`id -> JSON bytes`).
pub const EXTENSIONS_TABLE: TableDefinition<&str, &[u8]> = TableDefinition::new("extensions_store");

/// Open PDF document state records table (`id -> JSON bytes`).
pub const PDF_DOCS_TABLE: TableDefinition<&str, &[u8]> = TableDefinition::new("pdf_docs");

/// Capture recording session records table (`id -> JSON bytes`).
pub const RECORDINGS_TABLE: TableDefinition<&str, &[u8]> =
    TableDefinition::new("capture_recordings");

/// Durable representation of an open browser tab.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoredTabRecord {
    /// Stable tab identifier.
    pub tab_id: u64,
    /// Last committed root-frame URL.
    pub url: String,
    /// Profile identifier owning this tab.
    pub profile_id: String,
    /// Last observed document mutation sequence number.
    pub mutation_seq: u64,
}

/// Durable undo entry bound to a single-use `undo_token`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UndoEntry {
    /// Single-use opaque token returned to callers of mutating capabilities.
    pub undo_token: String,
    /// Tab identifier targeted by this undo entry.
    pub tab_id: u64,
    /// Operation kind (`"navigate"`, `"open"`, etc.).
    pub kind: String,
    /// Previous URL to restore when undoing a navigation, if any.
    pub previous_url: Option<String>,
    /// Unix timestamp in milliseconds when the entry was recorded.
    pub created_at_millis: u64,
}
