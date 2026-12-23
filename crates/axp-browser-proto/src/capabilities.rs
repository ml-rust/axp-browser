//! Stable `browser.*` capability identifiers, control ownership, and action receipts.

use serde::{Deserialize, Serialize};

/// Capability name for opening a browser tab.
pub const BROWSER_OPEN: &str = "browser.open";

/// Capability name for bounded semantic observation.
pub const BROWSER_OBSERVE: &str = "browser.observe";

/// Capability name for searching semantic elements.
pub const BROWSER_FIND: &str = "browser.find";

/// Capability name for bounded structured semantic queries.
pub const BROWSER_QUERY: &str = "browser.query";

/// Capability name for executing authenticated element actions.
pub const BROWSER_ACT: &str = "browser.act";

/// Capability name for crash-safe bounded multi-step action batches.
pub const BROWSER_BATCH: &str = "browser.batch";

/// Capability name for event-driven predicate waits.
pub const BROWSER_WAIT: &str = "browser.wait";

/// Capability name for capturing a redacted visual region.
pub const BROWSER_CAPTURE: &str = "browser.capture";

/// Capability name for brokered downloads and approved uploads.
pub const BROWSER_TRANSFER: &str = "browser.transfer";

/// Capability name for visual watch and human takeover control.
pub const BROWSER_CONTROL: &str = "browser.control";

/// Capability name for closing a tab or browser session.
pub const BROWSER_CLOSE: &str = "browser.close";

/// Capability name for navigating an existing tab to a new URL.
pub const BROWSER_NAVIGATE: &str = "browser.navigate";

/// Capability name for listing open browser tabs.
pub const BROWSER_TABS: &str = "browser.tabs";

/// Capability name for origin-scoped cookie inspection and mutation.
pub const BROWSER_COOKIES: &str = "browser.cookies";

/// Capability name for reverting a prior mutating browser action using an `undo_token`.
pub const BROWSER_UNDO: &str = "browser.undo";

/// Capability name for listing interactive browser chrome controls.
pub const BROWSER_UI_CHROME_CONTROLS_LIST: &str = "browser.ui.chrome_controls_list";

/// Capability name for invoking an interactive browser chrome control.
pub const BROWSER_UI_CHROME_CONTROL_INVOKE: &str = "browser.ui.chrome_control_invoke";

/// Capability name for invoking a browser keyboard shortcut.
pub const BROWSER_UI_SHORTCUT_INVOKE: &str = "browser.ui.shortcut_invoke";

/// Capability name for listing available browser menu entries.
pub const BROWSER_UI_MENU_LIST: &str = "browser.ui.menu_list";

/// Capability name for invoking a browser menu entry.
pub const BROWSER_UI_MENU_INVOKE: &str = "browser.ui.menu_invoke";

/// Capability name for managing browser windows.
pub const BROWSER_WINDOWS: &str = "browser.windows";

/// Capability name for managing browser bookmarks.
pub const BROWSER_BOOKMARKS: &str = "browser.bookmarks";

/// Capability name for inspecting and clearing browsing history.
pub const BROWSER_HISTORY: &str = "browser.history";

/// Capability name for managing browser downloads.
pub const BROWSER_DOWNLOADS: &str = "browser.downloads";

/// Capability name for inspecting and managing site permissions.
pub const BROWSER_PERMISSIONS: &str = "browser.permissions";

/// Capability name for listing and creating browser profiles.
pub const BROWSER_PROFILES: &str = "browser.profiles";

/// Capability name for reading, updating, and resetting browser settings.
pub const BROWSER_SETTINGS: &str = "browser.settings";

/// Capability name for listing authoritative live frames.
pub const BROWSER_FRAMES: &str = "browser.frames";

/// Capability name for querying live DevTools snapshots and telemetry.
pub const BROWSER_DEVTOOLS: &str = "browser.devtools";

/// Capability name for inspecting host runtime diagnostics and processes.
pub const BROWSER_DIAGNOSTICS: &str = "browser.diagnostics";

/// Capability name for listing loaded browser extensions.
pub const BROWSER_EXTENSIONS: &str = "browser.extensions";

/// Capability name for managing persisted tab groups bound to live tabs.
pub const BROWSER_TAB_GROUPS: &str = "browser.tab_groups";

/// Capability name for managing persisted workspaces bound to live tabs.
pub const BROWSER_WORKSPACES: &str = "browser.workspaces";

/// Capability name for privacy controls, cookie metadata, and tracking-parameter stripping.
pub const BROWSER_PRIVACY: &str = "browser.privacy";

/// Capability name for vault-backed credential metadata and management.
pub const BROWSER_CREDENTIALS: &str = "browser.credentials";

/// Capability name for inspecting live host process and version lifecycle metadata.
pub const BROWSER_LIFECYCLE: &str = "browser.lifecycle";

/// Capability name for managing in-flight human-plane permission prompts.
pub const BROWSER_PROMPTS: &str = "browser.prompts";

/// Capability name for encrypted CRDT sync status, push, and pull operations.
pub const BROWSER_SYNC: &str = "browser.sync";

/// Capability name for policy-gated AI router status and summarization.
pub const BROWSER_AI: &str = "browser.ai";

/// Capability name for crash report and durable action receipt inspection.
pub const BROWSER_RECOVERY: &str = "browser.recovery";

/// All stable `browser.*` capabilities exposed over AXP `1.0`.
pub const ALL_BROWSER_CAPABILITIES: &[&str] = &[
    BROWSER_OPEN,
    BROWSER_OBSERVE,
    BROWSER_FIND,
    BROWSER_QUERY,
    BROWSER_ACT,
    BROWSER_BATCH,
    BROWSER_WAIT,
    BROWSER_CAPTURE,
    BROWSER_TRANSFER,
    BROWSER_CONTROL,
    BROWSER_CLOSE,
    BROWSER_NAVIGATE,
    BROWSER_TABS,
    BROWSER_COOKIES,
    BROWSER_UNDO,
    BROWSER_UI_CHROME_CONTROLS_LIST,
    BROWSER_UI_CHROME_CONTROL_INVOKE,
    BROWSER_UI_SHORTCUT_INVOKE,
    BROWSER_UI_MENU_LIST,
    BROWSER_UI_MENU_INVOKE,
    BROWSER_WINDOWS,
    BROWSER_BOOKMARKS,
    BROWSER_HISTORY,
    BROWSER_DOWNLOADS,
    BROWSER_PERMISSIONS,
    BROWSER_PROFILES,
    BROWSER_SETTINGS,
    BROWSER_FRAMES,
    BROWSER_DEVTOOLS,
    BROWSER_DIAGNOSTICS,
    BROWSER_EXTENSIONS,
    BROWSER_TAB_GROUPS,
    BROWSER_WORKSPACES,
    BROWSER_PRIVACY,
    BROWSER_CREDENTIALS,
    BROWSER_LIFECYCLE,
    BROWSER_PROMPTS,
    BROWSER_SYNC,
    BROWSER_AI,
    BROWSER_RECOVERY,
];

/// Return the target AXP wire protocol version string from `axp-proto`.
#[must_use]
pub const fn axp_protocol_version() -> &'static str {
    axp_proto::PROTOCOL_VERSION
}

/// Active input controller for a live browser tab.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ControlOwner {
    /// Automated agent owns action dispatch.
    Agent,
    /// Local human viewer owns direct input; agent dispatch is revoked.
    Human,
}

/// Requested state transition for `browser.control`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ControlAction {
    /// Attach a read-only visual surface without revoking agent control.
    Watch,
    /// Revoke agent control and grant direct human input.
    RequestControl,
    /// Pause agent execution on the tab.
    Pause,
    /// Release human control and restore agent execution.
    Resume,
    /// Detach the visual surface and return to unwatched execution.
    Detach,
}

/// Terminal or in-flight outcome for an idempotent `browser.act` operation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ActionStatus {
    /// Rejected by host or engine pre-dispatch checks before side effects.
    Rejected,
    /// Entered the renderer input queue; side effect may have started.
    Dispatched,
    /// Completed and passed post-action checks.
    Verified,
    /// Renderer returned a typed error before commit.
    Failed,
    /// IPC drop, drain deadline expiry, crash, or restart left outcome uncertain.
    OutcomeUnknown,
}

/// Durable receipt recorded for a `browser.act` operation (`op_id`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActionReceipt {
    /// Caller-supplied idempotency identifier.
    pub op_id: String,
    /// Monotonic per-session caller sequence number.
    pub op_seq: u64,
    /// Recorded status for this operation.
    pub status: ActionStatus,
    /// Optional machine-readable error or rejection reason.
    pub reason: Option<String>,
    /// Committed document epoch observed when the receipt was recorded.
    pub document_epoch: u64,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn protocol_version_matches_axp_v1() {
        assert_eq!(axp_protocol_version(), "1.0.0");
        assert_eq!(ALL_BROWSER_CAPABILITIES.len(), 40);
    }

    #[test]
    fn receipt_round_trips_json() -> Result<(), serde_json::Error> {
        let receipt = ActionReceipt {
            op_id: "op-1".to_owned(),
            op_seq: 1,
            status: ActionStatus::Verified,
            reason: None,
            document_epoch: 3,
        };
        let raw = serde_json::to_string(&receipt)?;
        let decoded: ActionReceipt = serde_json::from_str(&raw)?;
        assert_eq!(decoded, receipt);
        Ok(())
    }
}
