//! Single-definition operation registry for all 40 wired browser capabilities.

use axp_browser_proto::{
    BROWSER_ACT, BROWSER_AI, BROWSER_BATCH, BROWSER_BOOKMARKS, BROWSER_CAPTURE, BROWSER_CLOSE,
    BROWSER_CONTROL, BROWSER_COOKIES, BROWSER_CREDENTIALS, BROWSER_DEVTOOLS, BROWSER_DIAGNOSTICS,
    BROWSER_DOWNLOADS, BROWSER_EXTENSIONS, BROWSER_FIND, BROWSER_FRAMES, BROWSER_HISTORY,
    BROWSER_LIFECYCLE, BROWSER_NAVIGATE, BROWSER_OBSERVE, BROWSER_OPEN, BROWSER_PERMISSIONS,
    BROWSER_PRIVACY, BROWSER_PROFILES, BROWSER_PROMPTS, BROWSER_QUERY, BROWSER_RECOVERY,
    BROWSER_SETTINGS, BROWSER_SYNC, BROWSER_TAB_GROUPS, BROWSER_TABS, BROWSER_TRANSFER,
    BROWSER_UI_CHROME_CONTROL_INVOKE, BROWSER_UI_CHROME_CONTROLS_LIST, BROWSER_UI_MENU_INVOKE,
    BROWSER_UI_MENU_LIST, BROWSER_UI_SHORTCUT_INVOKE, BROWSER_UNDO, BROWSER_WAIT, BROWSER_WINDOWS,
    BROWSER_WORKSPACES,
};

/// Exposure tier controlling which callers may invoke a capability.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExposureClass {
    /// Available to standard agent and host callers.
    Expose,
    /// Requires explicit policy approval or narrower scope.
    Restricted,
    /// Reserved for direct local human interaction.
    HumanOnly,
    /// Host-internal control operation not exposed to agents.
    Internal,
}

/// Authoritative subsystem owning the state mutated or queried by a capability.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AuthorityKind {
    /// Core rendering and DOM engine adapter.
    Engine,
    /// Origin-scoped networking and cookie store.
    Network,
    /// Brokered upload and download manager.
    DownloadManager,
    /// Origin site permission broker.
    PermissionBroker,
    /// Surface presentation, capture, windows, and browser chrome UI.
    Presentation,
    /// Durable store for bookmarks, history, profiles, and settings.
    Persistence,
    /// Host telemetry, DevTools, diagnostics, and extension subsystems.
    Subsystems,
}

/// Metadata describing one wired AXP browser capability.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OperationSpec {
    /// Canonical capability identifier.
    pub name: &'static str,
    /// Logical subsystem group (`"core"`, `"ui"`, `"priority1"`, or `"advanced"`).
    pub group: &'static str,
    /// Whether the operation is side-effect free.
    pub read_only: bool,
    /// Whether retrying the operation is naturally idempotent.
    pub idempotent: bool,
    /// Whether the operation performs destructive removal or teardown.
    pub destructive: bool,
    /// Exposure tier governing caller access.
    pub exposure: ExposureClass,
    /// Authoritative subsystem backing the operation.
    pub authority_kind: AuthorityKind,
    /// Canonical `state://` URIs observed or affected by this operation.
    pub observed_state_uris: &'static [&'static str],
    /// Short single-line summary (10–120 bytes).
    pub summary: &'static str,
}

use AuthorityKind as A;
use ExposureClass as E;

const fn ro(
    name: &'static str,
    group: &'static str,
    authority_kind: AuthorityKind,
    observed_state_uris: &'static [&'static str],
    summary: &'static str,
) -> OperationSpec {
    OperationSpec {
        name,
        group,
        read_only: true,
        idempotent: true,
        destructive: false,
        exposure: E::Expose,
        authority_kind,
        observed_state_uris,
        summary,
    }
}

const fn rw(
    name: &'static str,
    group: &'static str,
    exposure: ExposureClass,
    authority_kind: AuthorityKind,
    observed_state_uris: &'static [&'static str],
    summary: &'static str,
) -> OperationSpec {
    OperationSpec {
        name,
        group,
        read_only: false,
        idempotent: false,
        destructive: false,
        exposure,
        authority_kind,
        observed_state_uris,
        summary,
    }
}

const fn rw_destructive(
    name: &'static str,
    group: &'static str,
    exposure: ExposureClass,
    authority_kind: AuthorityKind,
    observed_state_uris: &'static [&'static str],
    summary: &'static str,
) -> OperationSpec {
    OperationSpec {
        name,
        group,
        read_only: false,
        idempotent: false,
        destructive: true,
        exposure,
        authority_kind,
        observed_state_uris,
        summary,
    }
}

const TAB_SUMMARY: &[&str] = &["state://browser/tabs/{tab_id}/summary"];
const TAB_SUMMARY_REV: &[&str] = &[
    "state://browser/tabs/{tab_id}/summary",
    "state://browser/tabs/{tab_id}/rev",
];
const TAB_SUMMARY_HISTORY: &[&str] = &[
    "state://browser/tabs/{tab_id}/summary",
    "state://browser/history",
];
const TAB_SUMMARY_SESSION: &[&str] = &[
    "state://browser/tabs/{tab_id}/summary",
    "state://browser/session",
];
const TAB_REV: &[&str] = &["state://browser/tabs/{tab_id}/rev"];
const TABS_SESSION: &[&str] = &["state://browser/tabs", "state://browser/session"];
const TABS_URI: &[&str] = &["state://browser/tabs"];
const SESSION_URI: &[&str] = &["state://browser/session"];
const UI_URI: &[&str] = &["state://browser/ui"];
const WINDOWS_URI: &[&str] = &["state://browser/windows"];
const BOOKMARKS_URI: &[&str] = &["state://browser/bookmarks"];
const HISTORY_URI: &[&str] = &["state://browser/history"];
const DOWNLOADS_URI: &[&str] = &["state://browser/downloads"];
const PERMISSIONS_URI: &[&str] = &["state://browser/permissions"];
const PROFILES_URI: &[&str] = &["state://browser/profiles"];
const SETTINGS_URI: &[&str] = &["state://browser/settings"];
const FRAMES_URI: &[&str] = &["state://browser/frames"];
const DEVTOOLS_URIS: &[&str] = &[
    "state://browser/tabs/{tab_id}/console",
    "state://browser/tabs/{tab_id}/network",
    "state://browser/tabs/{tab_id}/metrics",
];
const DIAGNOSTICS_URIS: &[&str] = &["state://browser/diagnostics", "state://host/presence"];
const EXTENSIONS_URI: &[&str] = &["state://browser/extensions"];
const TAB_GROUPS_URI: &[&str] = &["state://browser/tab_groups"];
const WORKSPACES_URI: &[&str] = &["state://browser/workspaces"];
const PRIVACY_URIS: &[&str] = &["state://browser/cookies", "state://browser/history"];
const CREDENTIALS_URIS: &[&str] = &["state://browser/session"];
const LIFECYCLE_URIS: &[&str] = &["state://browser/diagnostics", "state://host/presence"];
const SYNC_URI: &[&str] = &["state://browser/sync"];
const RECOVERY_URI: &[&str] = &["state://browser/recovery"];
const AI_URIS: &[&str] = &["state://browser/diagnostics"];

/// Complete registry of wired capabilities (15 core + 5 `browser.ui.*` + 7 Priority 1 + 4 advanced + 5 wave 7 + 4 wave 8).
pub const OPERATION_REGISTRY: &[OperationSpec] = &[
    rw(
        BROWSER_OPEN,
        "core",
        E::Expose,
        A::Engine,
        TABS_SESSION,
        "Open a URL in a new browser tab.",
    ),
    ro(
        BROWSER_OBSERVE,
        "core",
        A::Engine,
        TAB_SUMMARY,
        "Observe bounded semantic nodes for an open tab.",
    ),
    ro(
        BROWSER_FIND,
        "core",
        A::Engine,
        TAB_SUMMARY,
        "Search semantic nodes and return opaque element refs.",
    ),
    ro(
        BROWSER_QUERY,
        "core",
        A::Engine,
        TAB_SUMMARY,
        "Run a bounded structured semantic query over a tab.",
    ),
    rw(
        BROWSER_ACT,
        "core",
        E::Expose,
        A::Engine,
        TAB_SUMMARY_REV,
        "Execute an authenticated action on an opaque element ref.",
    ),
    rw(
        BROWSER_BATCH,
        "core",
        E::Expose,
        A::Engine,
        TAB_SUMMARY_REV,
        "Execute a bounded sequence of browser actions atomically.",
    ),
    ro(
        BROWSER_WAIT,
        "core",
        A::Engine,
        TAB_REV,
        "Wait until a tab settles or matches a predicate.",
    ),
    rw_destructive(
        BROWSER_CLOSE,
        "core",
        E::Expose,
        A::Engine,
        TABS_SESSION,
        "Close an open browser tab and release its frames.",
    ),
    rw(
        BROWSER_CONTROL,
        "core",
        E::Restricted,
        A::Presentation,
        TAB_SUMMARY_SESSION,
        "Coordinate human/agent control handoff and generation fences.",
    ),
    rw(
        BROWSER_TRANSFER,
        "core",
        E::Restricted,
        A::DownloadManager,
        DOWNLOADS_URI,
        "Broker safe file uploads and downloads for a tab.",
    ),
    ro(
        BROWSER_CAPTURE,
        "core",
        A::Presentation,
        TAB_SUMMARY,
        "Capture a redacted visual PNG snapshot of a tab.",
    ),
    rw(
        BROWSER_NAVIGATE,
        "core",
        E::Expose,
        A::Engine,
        TAB_SUMMARY_HISTORY,
        "Navigate an open tab or step its session history.",
    ),
    rw(
        BROWSER_TABS,
        "core",
        E::Expose,
        A::Engine,
        TABS_URI,
        "List, switch, or create browser tabs.",
    ),
    rw(
        BROWSER_COOKIES,
        "core",
        E::Restricted,
        A::Network,
        SESSION_URI,
        "Get, set, or clear origin-scoped cookies.",
    ),
    rw(
        BROWSER_UNDO,
        "core",
        E::Expose,
        A::Engine,
        TAB_SUMMARY_REV,
        "Revert a prior mutating action using its undo token.",
    ),
    ro(
        BROWSER_UI_CHROME_CONTROLS_LIST,
        "ui",
        A::Presentation,
        UI_URI,
        "List interactive browser chrome controls.",
    ),
    rw(
        BROWSER_UI_CHROME_CONTROL_INVOKE,
        "ui",
        E::Expose,
        A::Presentation,
        UI_URI,
        "Invoke an interactive browser chrome control.",
    ),
    rw(
        BROWSER_UI_SHORTCUT_INVOKE,
        "ui",
        E::Expose,
        A::Presentation,
        UI_URI,
        "Invoke a canonical browser keyboard shortcut.",
    ),
    ro(
        BROWSER_UI_MENU_LIST,
        "ui",
        A::Presentation,
        UI_URI,
        "List available browser menu entries.",
    ),
    rw(
        BROWSER_UI_MENU_INVOKE,
        "ui",
        E::Expose,
        A::Presentation,
        UI_URI,
        "Invoke a canonical browser menu entry.",
    ),
    rw(
        BROWSER_WINDOWS,
        "priority1",
        E::Expose,
        A::Presentation,
        WINDOWS_URI,
        "List, create, focus, resize, or close browser windows.",
    ),
    rw(
        BROWSER_BOOKMARKS,
        "priority1",
        E::Expose,
        A::Persistence,
        BOOKMARKS_URI,
        "List, add, or remove persisted browser bookmarks.",
    ),
    rw(
        BROWSER_HISTORY,
        "priority1",
        E::Expose,
        A::Persistence,
        HISTORY_URI,
        "List or clear persisted browsing history entries.",
    ),
    rw(
        BROWSER_DOWNLOADS,
        "priority1",
        E::Restricted,
        A::DownloadManager,
        DOWNLOADS_URI,
        "Start, list, inspect, or cancel browser downloads.",
    ),
    rw(
        BROWSER_PERMISSIONS,
        "priority1",
        E::Restricted,
        A::PermissionBroker,
        PERMISSIONS_URI,
        "List, inspect, deny, or revoke origin site permissions.",
    ),
    rw(
        BROWSER_PROFILES,
        "priority1",
        E::Restricted,
        A::Persistence,
        PROFILES_URI,
        "List or create isolated browser profile containers.",
    ),
    rw(
        BROWSER_SETTINGS,
        "priority1",
        E::Expose,
        A::Persistence,
        SETTINGS_URI,
        "Read, update, or reset persisted browser settings.",
    ),
    ro(
        BROWSER_FRAMES,
        "advanced",
        A::Engine,
        FRAMES_URI,
        "List authoritative live frames in the host frame tree.",
    ),
    ro(
        BROWSER_DEVTOOLS,
        "advanced",
        A::Subsystems,
        DEVTOOLS_URIS,
        "Query live DevTools snapshot, console, network, or perf metrics.",
    ),
    ro(
        BROWSER_DIAGNOSTICS,
        "advanced",
        A::Subsystems,
        DIAGNOSTICS_URIS,
        "Inspect host runtime diagnostics and live tab process state.",
    ),
    ro(
        BROWSER_EXTENSIONS,
        "advanced",
        A::Subsystems,
        EXTENSIONS_URI,
        "List loaded browser extensions and their manifest status.",
    ),
    rw(
        BROWSER_TAB_GROUPS,
        "wave7",
        E::Expose,
        A::Persistence,
        TAB_GROUPS_URI,
        "List, create, update, or delete persisted tab groups bound to live tabs.",
    ),
    rw(
        BROWSER_WORKSPACES,
        "wave7",
        E::Expose,
        A::Persistence,
        WORKSPACES_URI,
        "List, create, switch, or delete persisted workspaces bound to live tabs.",
    ),
    rw(
        BROWSER_PRIVACY,
        "wave7",
        E::Restricted,
        A::Network,
        PRIVACY_URIS,
        "Inspect cookie metadata, clear browsing data, or strip tracking URL params.",
    ),
    rw(
        BROWSER_CREDENTIALS,
        "wave7",
        E::Restricted,
        A::Subsystems,
        CREDENTIALS_URIS,
        "List credential metadata, save, or delete entries in the credential vault.",
    ),
    ro(
        BROWSER_LIFECYCLE,
        "wave7",
        A::Subsystems,
        LIFECYCLE_URIS,
        "Inspect host version, process id, sandbox status, and live counts.",
    ),
    rw(
        BROWSER_PROMPTS,
        "wave8",
        E::HumanOnly,
        A::PermissionBroker,
        PERMISSIONS_URI,
        "List, allow, deny, or dismiss in-flight human permission prompts.",
    ),
    rw(
        BROWSER_SYNC,
        "wave8",
        E::Restricted,
        A::Subsystems,
        SYNC_URI,
        "Inspect status, push, or pull encrypted CRDT sync deltas.",
    ),
    rw(
        BROWSER_AI,
        "wave8",
        E::Restricted,
        A::Subsystems,
        AI_URIS,
        "Inspect AI router mode, summarize text, or manage approvals under policy.",
    ),
    rw_destructive(
        BROWSER_RECOVERY,
        "wave8",
        E::Restricted,
        A::Subsystems,
        RECOVERY_URI,
        "List or clear crash reports and inspect durable action receipts.",
    ),
];

/// Look up an [`OperationSpec`] by its canonical capability name.
#[must_use]
pub fn find_operation_spec(name: &str) -> Option<&'static OperationSpec> {
    OPERATION_REGISTRY.iter().find(|spec| spec.name == name)
}
