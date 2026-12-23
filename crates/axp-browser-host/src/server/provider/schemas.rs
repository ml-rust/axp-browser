//! Capability lists, JSON schemas, provider builder, and parameter parsing helpers.

use std::sync::Arc;

use axp_browser_net::NetError;
use axp_browser_proto::{
    BROWSER_ACT, BROWSER_AI, BROWSER_BATCH, BROWSER_BOOKMARKS, BROWSER_CAPTURE, BROWSER_CLOSE,
    BROWSER_CONTROL, BROWSER_COOKIES, BROWSER_CREDENTIALS, BROWSER_DEVTOOLS, BROWSER_DIAGNOSTICS,
    BROWSER_DOWNLOADS, BROWSER_EXTENSIONS, BROWSER_FIND, BROWSER_FRAMES, BROWSER_HISTORY,
    BROWSER_LIFECYCLE, BROWSER_NAVIGATE, BROWSER_OBSERVE, BROWSER_OPEN, BROWSER_PERMISSIONS,
    BROWSER_PRIVACY, BROWSER_PROFILES, BROWSER_PROMPTS, BROWSER_QUERY, BROWSER_RECOVERY,
    BROWSER_SETTINGS, BROWSER_SYNC, BROWSER_TAB_GROUPS, BROWSER_TABS, BROWSER_TRANSFER,
    BROWSER_UI_CHROME_CONTROL_INVOKE, BROWSER_UI_CHROME_CONTROLS_LIST, BROWSER_UI_MENU_INVOKE,
    BROWSER_UI_MENU_LIST, BROWSER_UI_SHORTCUT_INVOKE, BROWSER_UNDO, BROWSER_WAIT,
    BROWSER_WINDOWS, BROWSER_WORKSPACES,
};
use axp_core::{Error as AxpError, InProcessProvider, InProcessProviderBuilder};
use axp_proto::CapabilityAnnotations;
use serde_json::{Value, json};

use crate::adapter::EngineAdapter;
use crate::batch::MAX_BATCH_STEPS;
use crate::error::HostError;
use crate::server::provider::advanced_schemas::register_advanced_capabilities;
use crate::server::provider::batch::handle_batch;
use crate::server::provider::capture::handle_capture;
use crate::server::provider::control_transfer::{handle_control, handle_transfer};
use crate::server::provider::cookies::handle_cookies;
use crate::server::provider::handlers::{handle_act, handle_find, handle_observe, handle_wait};
use crate::server::provider::nav_tabs::{handle_navigate, handle_tabs};
use crate::server::provider::open_close::{handle_close, handle_open};
use crate::server::provider::priority1_schemas::register_priority1_capabilities;
use crate::server::provider::query::handle_query;
use crate::server::provider::ui_schemas::register_ui_capabilities;
use crate::server::provider::undo::handle_undo;
use crate::server::state::BrowserServerState;

fn read_only_ann() -> CapabilityAnnotations {
    CapabilityAnnotations::new()
        .with_read_only(true)
        .with_idempotent(true)
}

fn destructive_ann() -> CapabilityAnnotations {
    CapabilityAnnotations::new().with_destructive(true)
}

fn mutating_ann() -> CapabilityAnnotations {
    CapabilityAnnotations::new()
}

/// Stable `M1` capability identifiers registered by [`build_browser_provider`].
pub const M1_BROWSER_CAPABILITIES: &[&str] = &[
    BROWSER_OPEN,
    BROWSER_OBSERVE,
    BROWSER_FIND,
    BROWSER_ACT,
    BROWSER_WAIT,
    BROWSER_CLOSE,
];

/// All authoritative engine/host-backed capability identifiers registered by [`build_browser_provider`].
pub const BROWSER_CAPABILITIES: &[&str] = &[
    BROWSER_OPEN,
    BROWSER_OBSERVE,
    BROWSER_FIND,
    BROWSER_QUERY,
    BROWSER_ACT,
    BROWSER_BATCH,
    BROWSER_WAIT,
    BROWSER_CLOSE,
    BROWSER_CONTROL,
    BROWSER_TRANSFER,
    BROWSER_CAPTURE,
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
    BROWSER_PROMPTS, BROWSER_SYNC, BROWSER_AI, BROWSER_RECOVERY,
];

/// Build the in-process `"browser"` provider wired to `state`.
pub fn build_browser_provider<A: EngineAdapter + 'static>(
    state: Arc<BrowserServerState<A>>,
) -> Result<InProcessProvider, HostError> {
    let builder = InProcessProvider::builder("browser");
    let builder = register_open(builder, Arc::clone(&state));
    let builder = register_observe(builder, Arc::clone(&state));
    let builder = register_find(builder, Arc::clone(&state));
    let builder = register_query(builder, Arc::clone(&state));
    let builder = register_act(builder, Arc::clone(&state));
    let builder = register_batch(builder, Arc::clone(&state));
    let builder = register_wait(builder, Arc::clone(&state));
    let builder = register_close(builder, Arc::clone(&state));
    let builder = register_control(builder, Arc::clone(&state));
    let builder = register_transfer(builder, Arc::clone(&state));
    let builder = register_capture(builder, Arc::clone(&state));
    let builder = register_navigate(builder, Arc::clone(&state));
    let builder = register_tabs(builder, Arc::clone(&state));
    let builder = register_cookies(builder, Arc::clone(&state));
    let builder = register_undo(builder, Arc::clone(&state));
    let builder = register_ui_capabilities(builder, Arc::clone(&state));
    let builder = register_priority1_capabilities(builder, Arc::clone(&state));
    let builder = register_advanced_capabilities(builder, Arc::clone(&state));
    let builder = super::wave7_domains::register_wave7_capabilities(builder, Arc::clone(&state));
    let builder = super::wave8_domains::register_wave8_capabilities(builder, state);
    builder
        .build()
        .map_err(|err| HostError::Server(err.to_string()))
}

fn register_open<A: EngineAdapter + 'static>(
    builder: InProcessProviderBuilder,
    state: Arc<BrowserServerState<A>>,
) -> InProcessProviderBuilder {
    let schema = json!({
        "type": "object",
        "properties": {
            "url": { "type": "string" },
            "profile_id": { "type": "string" },
            "expected_revision": { "type": "integer", "minimum": 0 },
            "idempotency_key": { "type": "string", "minLength": 1 },
            "dry_run": { "type": "boolean" }
        },
        "required": ["url"],
        "additionalProperties": false
    });
    builder.capability_with_meta(
        BROWSER_OPEN,
        "Open a URL in a new browser tab and return its handle.",
        "browser.open(url: string, profile_id?: string, dry_run?: boolean): object",
        schema,
        None,
        Some(mutating_ann()),
        move |params, _ctx| {
            let state = Arc::clone(&state);
            Box::pin(async move { handle_open(&state, params).await })
        },
    )
}

fn register_observe<A: EngineAdapter + 'static>(
    builder: InProcessProviderBuilder,
    state: Arc<BrowserServerState<A>>,
) -> InProcessProviderBuilder {
    let schema = json!({
        "type": "object",
        "properties": {
            "tab_id": { "type": "integer", "minimum": 1 },
            "consistency": { "type": "string", "enum": ["cached", "consistent", "settled"] },
            "since_cursor": { "type": "integer", "minimum": 0 },
            "max_nodes": { "type": "integer", "minimum": 1, "maximum": 4096 },
            "quiet_window_ms": { "type": "integer", "minimum": 0, "maximum": 1000 },
            "max_wait_ms": { "type": "integer", "minimum": 0, "maximum": 10000 }
        },
        "required": ["tab_id"],
        "additionalProperties": false
    });
    builder.capability_with_meta(
        BROWSER_OBSERVE,
        "Observe bounded semantic nodes for an open browser tab.",
        "browser.observe(tab_id: integer, consistency?: string, max_nodes?: integer, quiet_window_ms?: integer, max_wait_ms?: integer): object",
        schema,
        None,
        Some(read_only_ann()),
        move |params, ctx| {
            let state = Arc::clone(&state);
            Box::pin(async move { handle_observe(&state, params, ctx).await })
        },
    )
}

fn register_find<A: EngineAdapter + 'static>(
    builder: InProcessProviderBuilder,
    state: Arc<BrowserServerState<A>>,
) -> InProcessProviderBuilder {
    let schema = json!({
        "type": "object",
        "properties": {
            "tab_id": { "type": "integer", "minimum": 1 },
            "query": { "type": "string" },
            "limit": { "type": "integer", "minimum": 1, "maximum": 256 }
        },
        "required": ["tab_id", "query"],
        "additionalProperties": false
    });
    builder.capability_with_meta(
        BROWSER_FIND,
        "Search semantic nodes in a tab and return opaque element refs.",
        "browser.find(tab_id: integer, query: string, limit?: integer): object",
        schema,
        None,
        Some(read_only_ann()),
        move |params, _ctx| {
            let state = Arc::clone(&state);
            Box::pin(async move { handle_find(&state, params).await })
        },
    )
}

fn register_query<A: EngineAdapter + 'static>(
    builder: InProcessProviderBuilder,
    state: Arc<BrowserServerState<A>>,
) -> InProcessProviderBuilder {
    let schema = json!({
        "type": "object",
        "properties": {
            "tab": { "type": "integer", "minimum": 1 },
            "role": { "type": "string" },
            "name_contains": { "type": "string" },
            "predicates": {
                "type": "array",
                "maxItems": 16,
                "items": {
                    "type": "object",
                    "properties": {
                        "field": { "type": "string" },
                        "op": {
                            "type": "string",
                            "enum": ["eq", "contains", "lt", "lte", "gt", "gte", "exists"]
                        },
                        "value": { "type": ["string", "number", "boolean", "null"] }
                    },
                    "required": ["field", "op"],
                    "additionalProperties": false
                }
            },
            "select": {
                "type": "array",
                "maxItems": 32,
                "items": { "type": "string" }
            },
            "limit": { "type": "integer", "minimum": 1, "maximum": 256 }
        },
        "required": ["tab"],
        "additionalProperties": false
    });
    builder.capability_with_meta(
        BROWSER_QUERY,
        "Run a bounded structured semantic query over a tab and return opaque element refs.",
        "browser.query(tab: integer, role?: string, name_contains?: string, predicates?: array, select?: array, limit?: integer): object",
        schema,
        None,
        Some(read_only_ann()),
        move |params, _ctx| {
            let state = Arc::clone(&state);
            Box::pin(async move { handle_query(&state, params).await })
        },
    )
}

fn register_act<A: EngineAdapter + 'static>(
    builder: InProcessProviderBuilder,
    state: Arc<BrowserServerState<A>>,
) -> InProcessProviderBuilder {
    let schema = json!({
        "type": "object",
        "properties": {
            "opaque_ref": { "type": "string" },
            "action": {
                "type": "string",
                "enum": [
                    "activate",
                    "focus",
                    "input_text",
                    "scroll",
                    "hover",
                    "double_click",
                    "right_click",
                    "select_option",
                    "key_down",
                    "set_date",
                    "drag_and_drop",
                    "fill_secret",
                    "upload_file"
                ]
            },
            "text": { "type": "string" },
            "clear_first": { "type": "boolean" },
            "submit_enter": { "type": "boolean" },
            "value": { "type": "string" },
            "key": { "type": "string", "minLength": 1, "maxLength": 64 },
            "target_opaque_ref": { "type": "string" },
            "vault_entry_id": { "type": "string", "minLength": 1, "maxLength": 256 },
            "transfer_id": { "type": "string", "minLength": 1, "maxLength": 128 },
            "dx": { "type": "number" },
            "dy": { "type": "number" },
            "expected_control_generation": { "type": "integer", "minimum": 0 },
            "expected_revision": { "type": "integer", "minimum": 0 },
            "idempotency_key": { "type": "string", "minLength": 1 },
            "dry_run": { "type": "boolean" },
            "op_id": { "type": "string" },
            "op_seq": { "type": "integer", "minimum": 0 }
        },
        "required": ["opaque_ref", "action"],
        "additionalProperties": false
    });
    builder.capability_with_meta(
        BROWSER_ACT,
        "Execute an authenticated action on a sealed opaque element ref.",
        "browser.act(opaque_ref: string, action: string, text?: string, idempotency_key?: string, expected_revision?: integer, dry_run?: boolean): object",
        schema,
        None,
        Some(mutating_ann()),
        move |params, _ctx| {
            let state = Arc::clone(&state);
            Box::pin(async move { handle_act(&state, params).await })
        },
    )
}

fn register_batch<A: EngineAdapter + 'static>(
    builder: InProcessProviderBuilder,
    state: Arc<BrowserServerState<A>>,
) -> InProcessProviderBuilder {
    let schema = json!({
        "type": "object",
        "properties": {
            "batch_op_id": { "type": "string" },
            "idempotency_key": { "type": "string", "minLength": 1 },
            "expected_revision": { "type": "integer", "minimum": 0 },
            "dry_run": { "type": "boolean" },
            "op_seq": { "type": "integer", "minimum": 0 },
            "control_gen": { "type": "integer", "minimum": 0 },
            "steps": {
                "type": "array",
                "minItems": 1,
                "maxItems": MAX_BATCH_STEPS,
                "items": {
                    "type": "object",
                    "properties": {
                        "tab": { "type": "integer", "minimum": 1 },
                        "ref": { "type": "string" },
                        "action": {
                            "type": "string",
                            "enum": [
                                "activate",
                                "focus",
                                "input_text",
                                "scroll",
                                "hover",
                                "double_click",
                                "right_click",
                                "select_option",
                                "key_down",
                                "set_date",
                                "drag_and_drop",
                                "fill_secret"
                            ]
                        },
                        "payload": { "type": "string" },
                        "clear_first": { "type": "boolean" },
                        "submit_enter": { "type": "boolean" },
                        "value": { "type": "string" },
                        "key": { "type": "string", "minLength": 1, "maxLength": 64 },
                        "target_opaque_ref": { "type": "string" },
                        "vault_entry_id": { "type": "string", "minLength": 1, "maxLength": 256 },
                        "dx": { "type": "number" },
                        "dy": { "type": "number" },
                        "irreversible": { "type": "boolean" },
                        "expected_revision": { "type": "integer", "minimum": 0 }
                    },
                    "required": ["tab", "ref", "action"],
                    "additionalProperties": false
                }
            }
        },
        "required": ["batch_op_id", "op_seq", "control_gen", "steps"],
        "additionalProperties": false
    });
    builder.capability_with_meta(
        BROWSER_BATCH,
        "Execute a crash-safe bounded multi-step action batch with receipt persistence.",
        "browser.batch(batch_op_id: string, op_seq: integer, control_gen: integer, steps: array, idempotency_key?: string, expected_revision?: integer, dry_run?: boolean): object",
        schema,
        None,
        Some(mutating_ann()),
        move |params, _ctx| {
            let state = Arc::clone(&state);
            Box::pin(async move { handle_batch(&state, params).await })
        },
    )
}

fn register_wait<A: EngineAdapter + 'static>(
    builder: InProcessProviderBuilder,
    state: Arc<BrowserServerState<A>>,
) -> InProcessProviderBuilder {
    let schema = json!({
        "type": "object",
        "properties": {
            "tab_id": { "type": "integer", "minimum": 1 },
            "min_mutation_seq": { "type": "integer", "minimum": 0 },
            "query": { "type": "string" },
            "timeout_ms": { "type": "integer", "minimum": 0, "maximum": 30000 }
        },
        "required": ["tab_id"],
        "additionalProperties": false
    });
    builder.capability_with_meta(
        BROWSER_WAIT,
        "Wait until a tab reaches a mutation sequence or query match.",
        "browser.wait(tab_id: integer, min_mutation_seq?: integer, query?: string): object",
        schema,
        None,
        Some(read_only_ann()),
        move |params, ctx| {
            let state = Arc::clone(&state);
            Box::pin(async move { handle_wait(&state, params, ctx).await })
        },
    )
}

fn register_close<A: EngineAdapter + 'static>(
    builder: InProcessProviderBuilder,
    state: Arc<BrowserServerState<A>>,
) -> InProcessProviderBuilder {
    let schema = json!({
        "type": "object",
        "properties": {
            "tab_id": { "type": "integer", "minimum": 1 },
            "expected_revision": { "type": "integer", "minimum": 0 },
            "idempotency_key": { "type": "string", "minLength": 1 },
            "dry_run": { "type": "boolean" }
        },
        "required": ["tab_id"],
        "additionalProperties": false
    });
    builder.capability_with_meta(
        BROWSER_CLOSE,
        "Close an open browser tab and discard its host state.",
        "browser.close(tab_id: integer, expected_revision?: integer, dry_run?: boolean): object",
        schema,
        None,
        Some(destructive_ann()),
        move |params, _ctx| {
            let state = Arc::clone(&state);
            Box::pin(async move { handle_close(&state, params).await })
        },
    )
}

fn register_control<A: EngineAdapter + 'static>(
    builder: InProcessProviderBuilder,
    state: Arc<BrowserServerState<A>>,
) -> InProcessProviderBuilder {
    let schema = json!({
        "type": "object",
        "properties": {
            "tab_id": { "type": "integer", "minimum": 1 },
            "action": {
                "type": "string",
                "enum": ["watch", "request_control", "pause", "resume", "detach"]
            },
            "expected_revision": { "type": "integer", "minimum": 0 },
            "idempotency_key": { "type": "string", "minLength": 1 },
            "dry_run": { "type": "boolean" }
        },
        "required": ["tab_id", "action"],
        "additionalProperties": false
    });
    builder.capability_with_meta(
        BROWSER_CONTROL,
        "Arbitrate live human takeover, watch mode, and agent resume for a tab.",
        "browser.control(tab_id: integer, action: string): object",
        schema,
        None,
        Some(mutating_ann()),
        move |params, _ctx| {
            let state = Arc::clone(&state);
            Box::pin(async move { handle_control(&state, params).await })
        },
    )
}

fn register_transfer<A: EngineAdapter + 'static>(
    builder: InProcessProviderBuilder,
    state: Arc<BrowserServerState<A>>,
) -> InProcessProviderBuilder {
    let schema = json!({
        "type": "object",
        "properties": {
            "action": {
                "type": "string",
                "enum": ["stage_and_commit", "cancel", "check_upload"]
            },
            "transfer_id": { "type": "string" },
            "filename": { "type": "string" },
            "data": { "type": "string" },
            "encoding": { "type": "string", "enum": ["utf8", "base64"] },
            "rel_path": { "type": "string" },
            "profile_id": { "type": "string" },
            "tab_id": { "type": "integer", "minimum": 1 },
            "expected_revision": { "type": "integer", "minimum": 0 },
            "idempotency_key": { "type": "string", "minLength": 1 },
            "dry_run": { "type": "boolean" }
        },
        "required": ["action"],
        "additionalProperties": false
    });
    builder.capability_with_meta(
        BROWSER_TRANSFER,
        "Stage/commit downloads, cancel transfers, and verify approved uploads.",
        "browser.transfer(action: string, ...): object",
        schema,
        None,
        Some(mutating_ann()),
        move |params, _ctx| {
            let state = Arc::clone(&state);
            Box::pin(async move { handle_transfer(&state, params).await })
        },
    )
}

fn register_capture<A: EngineAdapter + 'static>(
    builder: InProcessProviderBuilder,
    state: Arc<BrowserServerState<A>>,
) -> InProcessProviderBuilder {
    let schema = json!({
        "type": "object",
        "properties": {
            "tab_id": { "type": "integer", "minimum": 1 },
            "expected_viewport_rev": { "type": "integer", "minimum": 0 },
            "scale": { "type": "number", "minimum": 0.25, "maximum": 4.0 },
            "max_side": { "type": "integer", "minimum": 1, "maximum": 2048 },
            "target_ref": { "type": "string" },
            "target": { "type": "string", "enum": ["viewport", "chrome", "window"] },
            "region": {
                "type": "object",
                "properties": {
                    "x": { "type": "integer", "minimum": 0 },
                    "y": { "type": "integer", "minimum": 0 },
                    "width": { "type": "integer", "minimum": 1 },
                    "height": { "type": "integer", "minimum": 1 }
                },
                "required": ["x", "y", "width", "height"],
                "additionalProperties": false
            }
        },
        "required": ["tab_id"],
        "additionalProperties": false
    });
    builder.capability_with_meta(
        BROWSER_CAPTURE,
        "Capture a redacted, bounded PNG visual snapshot and digest for an open tab.",
        "browser.capture(tab_id: integer, expected_viewport_rev?: integer, scale?: number, max_side?: integer, region?: object, target_ref?: string, target?: string): object",
        schema,
        None,
        Some(read_only_ann()),
        move |params, _ctx| {
            let state = Arc::clone(&state);
            Box::pin(async move { handle_capture(&state, params).await })
        },
    )
}

fn register_navigate<A: EngineAdapter + 'static>(
    builder: InProcessProviderBuilder,
    state: Arc<BrowserServerState<A>>,
) -> InProcessProviderBuilder {
    let schema = json!({
        "type": "object",
        "properties": {
            "tab_id": { "type": "integer", "minimum": 1 },
            "url": { "type": "string" },
            "history": { "type": "string", "enum": ["back", "forward", "reload"] },
            "expected_revision": { "type": "integer", "minimum": 0 },
            "idempotency_key": { "type": "string", "minLength": 1 },
            "dry_run": { "type": "boolean" }
        },
        "required": ["tab_id"],
        "additionalProperties": false
    });
    builder.capability_with_meta(
        BROWSER_NAVIGATE,
        "Navigate an existing open browser tab to a new URL or step its session history.",
        "browser.navigate(tab_id: integer, url?: string, history?: string, idempotency_key?: string, expected_revision?: integer, dry_run?: boolean): object",
        schema,
        None,
        Some(mutating_ann()),
        move |params, _ctx| {
            let state = Arc::clone(&state);
            Box::pin(async move { handle_navigate(&state, params).await })
        },
    )
}

fn register_tabs<A: EngineAdapter + 'static>(
    builder: InProcessProviderBuilder,
    state: Arc<BrowserServerState<A>>,
) -> InProcessProviderBuilder {
    let schema = json!({
        "type": "object",
        "properties": {
            "action": {
                "type": "string",
                "enum": [
                    "list",
                    "switch",
                    "new",
                    "duplicate",
                    "reopen",
                    "pin",
                    "unpin",
                    "mute",
                    "unmute"
                ]
            },
            "tab_id": { "type": "integer", "minimum": 1 },
            "url": { "type": "string" },
            "profile_id": { "type": "string" },
            "expected_revision": { "type": "integer", "minimum": 0 },
            "idempotency_key": { "type": "string", "minLength": 1 },
            "dry_run": { "type": "boolean" }
        },
        "required": ["action"],
        "additionalProperties": false
    });
    builder.capability_with_meta(
        BROWSER_TABS,
        "List, switch, or open browser tabs and inspect their live frame metadata.",
        "browser.tabs(action: string, tab_id?: integer, url?: string, profile_id?: string, idempotency_key?: string, expected_revision?: integer, dry_run?: boolean): object",
        schema,
        None,
        Some(mutating_ann()),
        move |params, _ctx| {
            let state = Arc::clone(&state);
            Box::pin(async move { handle_tabs(&state, params).await })
        },
    )
}

fn register_cookies<A: EngineAdapter + 'static>(
    builder: InProcessProviderBuilder,
    state: Arc<BrowserServerState<A>>,
) -> InProcessProviderBuilder {
    let schema = json!({
        "type": "object",
        "properties": {
            "action": { "type": "string", "enum": ["get", "set", "clear"] },
            "tab_id": { "type": "integer", "minimum": 1 },
            "url": { "type": "string" },
            "profile_id": { "type": "string" },
            "name": { "type": "string" },
            "value": { "type": "string" },
            "path": { "type": "string" },
            "domain": { "type": "string" },
            "secure": { "type": "boolean" },
            "http_only": { "type": "boolean" },
            "same_site": { "type": "string", "enum": ["strict", "lax", "none"] },
            "max_age_secs": { "type": "integer" },
            "expected_revision": { "type": "integer", "minimum": 0 },
            "idempotency_key": { "type": "string", "minLength": 1 },
            "dry_run": { "type": "boolean" }
        },
        "required": ["action"],
        "additionalProperties": false
    });
    builder.capability_with_meta(
        BROWSER_COOKIES,
        "Get, set, or clear origin-scoped cookies for a profile or tab.",
        "browser.cookies(action: string, tab_id?: integer, url?: string, profile_id?: string, name?: string, value?: string, idempotency_key?: string, expected_revision?: integer, dry_run?: boolean): object",
        schema,
        None,
        Some(mutating_ann()),
        move |params, _ctx| {
            let state = Arc::clone(&state);
            Box::pin(async move { handle_cookies(&state, params).await })
        },
    )
}

fn register_undo<A: EngineAdapter + 'static>(
    builder: InProcessProviderBuilder,
    state: Arc<BrowserServerState<A>>,
) -> InProcessProviderBuilder {
    let schema = json!({
        "type": "object",
        "properties": {
            "undo_token": { "type": "string" },
            "expected_revision": { "type": "integer", "minimum": 0 },
            "idempotency_key": { "type": "string", "minLength": 1 },
            "dry_run": { "type": "boolean" }
        },
        "required": ["undo_token"],
        "additionalProperties": false
    });
    builder.capability_with_meta(
        BROWSER_UNDO,
        "Revert a prior mutating browser action using its single-use undo_token.",
        "browser.undo(undo_token: string, dry_run?: boolean): object",
        schema,
        None,
        Some(mutating_ann()),
        move |params, _ctx| {
            let state = Arc::clone(&state);
            Box::pin(async move { handle_undo(&state, params).await })
        },
    )
}

pub(crate) fn require_str<'a>(params: &'a Value, field: &str) -> Result<&'a str, AxpError> {
    params
        .get(field)
        .and_then(Value::as_str)
        .ok_or_else(|| invalid_params(format!("missing or non-string field `{field}`")))
}

pub(crate) fn optional_str<'a>(
    params: &'a Value,
    field: &str,
) -> Result<Option<&'a str>, AxpError> {
    match params.get(field) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) => Ok(Some(s.as_str())),
        Some(_) => Err(invalid_params(format!("field `{field}` must be a string"))),
    }
}

pub(crate) fn require_u64(params: &Value, field: &str) -> Result<u64, AxpError> {
    params
        .get(field)
        .and_then(Value::as_u64)
        .ok_or_else(|| invalid_params(format!("missing or non-integer field `{field}`")))
}

pub(crate) fn optional_u64(params: &Value, field: &str) -> Result<Option<u64>, AxpError> {
    match params.get(field) {
        None | Some(Value::Null) => Ok(None),
        Some(val) => val.as_u64().map(Some).ok_or_else(|| {
            invalid_params(format!("field `{field}` must be a non-negative integer"))
        }),
    }
}

pub(crate) fn optional_u32(params: &Value, field: &str) -> Result<Option<u32>, AxpError> {
    match optional_u64(params, field)? {
        None => Ok(None),
        Some(raw) => u32::try_from(raw)
            .map(Some)
            .map_err(|_| invalid_params(format!("field `{field}` exceeds u32::MAX"))),
    }
}

pub(crate) fn invalid_params(reason: impl Into<String>) -> AxpError {
    AxpError::InvalidParams {
        reason: reason.into(),
    }
}

pub(crate) fn map_host_err(err: HostError) -> AxpError {
    match err {
        HostError::InvalidParams(reason) | HostError::Protocol(reason) => {
            AxpError::InvalidParams { reason }
        }
        HostError::RevisionConflict { expected, actual } => AxpError::RevisionConflict {
            expected: expected.to_string(),
            current: Some(actual.to_string()),
        },
        HostError::ControlDisabled { reason, .. } => AxpError::InvalidParams { reason },
        other => AxpError::ExecutionFailed {
            reason: other.to_string(),
        },
    }
}

pub(crate) fn map_net_err(err: NetError) -> AxpError {
    match err {
        NetError::EmptyFilename
        | NetError::PathTraversal { .. }
        | NetError::SymlinkRejected { .. } => AxpError::InvalidParams {
            reason: err.to_string(),
        },
        other => AxpError::ExecutionFailed {
            reason: other.to_string(),
        },
    }
}
