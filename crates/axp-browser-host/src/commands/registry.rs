//! Single-definition operation registry for all currently wired browser capabilities.

use axp_browser_proto::{
    BROWSER_ACT, BROWSER_BATCH, BROWSER_CAPTURE, BROWSER_CLOSE, BROWSER_CONTROL, BROWSER_COOKIES,
    BROWSER_FIND, BROWSER_NAVIGATE, BROWSER_OBSERVE, BROWSER_OPEN, BROWSER_QUERY, BROWSER_TABS,
    BROWSER_TRANSFER, BROWSER_UI_CHROME_CONTROL_INVOKE, BROWSER_UI_CHROME_CONTROLS_LIST,
    BROWSER_UI_MENU_INVOKE, BROWSER_UI_MENU_LIST, BROWSER_UI_SHORTCUT_INVOKE, BROWSER_UNDO,
    BROWSER_WAIT,
};

/// Metadata describing one wired AXP browser capability.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OperationSpec {
    /// Canonical capability identifier.
    pub name: &'static str,
    /// Logical subsystem group (`"core"` or `"ui"`).
    pub group: &'static str,
    /// Whether the operation is side-effect free.
    pub read_only: bool,
    /// Whether retrying the operation is naturally idempotent.
    pub idempotent: bool,
    /// Whether the operation performs destructive removal or teardown.
    pub destructive: bool,
    /// Short human-readable summary.
    pub summary: &'static str,
}

/// Complete registry of wired capabilities (15 core + 5 `browser.ui.*`).
pub const OPERATION_REGISTRY: &[OperationSpec] = &[
    OperationSpec {
        name: BROWSER_OPEN,
        group: "core",
        read_only: false,
        idempotent: false,
        destructive: false,
        summary: "Open a URL in a new browser tab.",
    },
    OperationSpec {
        name: BROWSER_OBSERVE,
        group: "core",
        read_only: true,
        idempotent: true,
        destructive: false,
        summary: "Observe bounded semantic nodes for an open tab.",
    },
    OperationSpec {
        name: BROWSER_FIND,
        group: "core",
        read_only: true,
        idempotent: true,
        destructive: false,
        summary: "Search semantic nodes and return opaque element refs.",
    },
    OperationSpec {
        name: BROWSER_QUERY,
        group: "core",
        read_only: true,
        idempotent: true,
        destructive: false,
        summary: "Run a bounded structured semantic query over a tab.",
    },
    OperationSpec {
        name: BROWSER_ACT,
        group: "core",
        read_only: false,
        idempotent: false,
        destructive: false,
        summary: "Execute an authenticated action on an opaque element ref.",
    },
    OperationSpec {
        name: BROWSER_BATCH,
        group: "core",
        read_only: false,
        idempotent: false,
        destructive: false,
        summary: "Execute a bounded sequence of browser actions atomically.",
    },
    OperationSpec {
        name: BROWSER_WAIT,
        group: "core",
        read_only: true,
        idempotent: true,
        destructive: false,
        summary: "Wait until a tab settles or matches a predicate.",
    },
    OperationSpec {
        name: BROWSER_CLOSE,
        group: "core",
        read_only: false,
        idempotent: false,
        destructive: true,
        summary: "Close an open browser tab and release its frames.",
    },
    OperationSpec {
        name: BROWSER_CONTROL,
        group: "core",
        read_only: false,
        idempotent: false,
        destructive: false,
        summary: "Coordinate human/agent control handoff and generation fences.",
    },
    OperationSpec {
        name: BROWSER_TRANSFER,
        group: "core",
        read_only: false,
        idempotent: false,
        destructive: false,
        summary: "Broker safe file uploads and downloads for a tab.",
    },
    OperationSpec {
        name: BROWSER_CAPTURE,
        group: "core",
        read_only: true,
        idempotent: true,
        destructive: false,
        summary: "Capture a redacted visual PNG snapshot of a tab.",
    },
    OperationSpec {
        name: BROWSER_NAVIGATE,
        group: "core",
        read_only: false,
        idempotent: false,
        destructive: false,
        summary: "Navigate an open tab or step its session history.",
    },
    OperationSpec {
        name: BROWSER_TABS,
        group: "core",
        read_only: false,
        idempotent: false,
        destructive: false,
        summary: "List, switch, or create browser tabs.",
    },
    OperationSpec {
        name: BROWSER_COOKIES,
        group: "core",
        read_only: false,
        idempotent: false,
        destructive: false,
        summary: "Get, set, or clear origin-scoped cookies.",
    },
    OperationSpec {
        name: BROWSER_UNDO,
        group: "core",
        read_only: false,
        idempotent: false,
        destructive: false,
        summary: "Revert a prior mutating action using its undo token.",
    },
    OperationSpec {
        name: BROWSER_UI_CHROME_CONTROLS_LIST,
        group: "ui",
        read_only: true,
        idempotent: true,
        destructive: false,
        summary: "List interactive browser chrome controls.",
    },
    OperationSpec {
        name: BROWSER_UI_CHROME_CONTROL_INVOKE,
        group: "ui",
        read_only: false,
        idempotent: false,
        destructive: false,
        summary: "Invoke an interactive browser chrome control.",
    },
    OperationSpec {
        name: BROWSER_UI_SHORTCUT_INVOKE,
        group: "ui",
        read_only: false,
        idempotent: false,
        destructive: false,
        summary: "Invoke a canonical browser keyboard shortcut.",
    },
    OperationSpec {
        name: BROWSER_UI_MENU_LIST,
        group: "ui",
        read_only: true,
        idempotent: true,
        destructive: false,
        summary: "List available browser menu entries.",
    },
    OperationSpec {
        name: BROWSER_UI_MENU_INVOKE,
        group: "ui",
        read_only: false,
        idempotent: false,
        destructive: false,
        summary: "Invoke a canonical browser menu entry.",
    },
];

/// Look up an [`OperationSpec`] by its canonical capability name.
#[must_use]
pub fn find_operation_spec(name: &str) -> Option<&'static OperationSpec> {
    OPERATION_REGISTRY.iter().find(|spec| spec.name == name)
}
