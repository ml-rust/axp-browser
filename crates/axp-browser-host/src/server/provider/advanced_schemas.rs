//! Schema registration helpers for the 4 advanced read-only browser capabilities.

use std::sync::Arc;

use axp_browser_proto::{
    BROWSER_DEVTOOLS, BROWSER_DIAGNOSTICS, BROWSER_EXTENSIONS, BROWSER_FRAMES,
};
use axp_core::InProcessProviderBuilder;
use axp_proto::CapabilityAnnotations;
use serde_json::json;

use crate::adapter::EngineAdapter;
use crate::server::provider::advanced::{
    handle_devtools, handle_diagnostics, handle_extensions, handle_frames,
};
use crate::server::state::BrowserServerState;

fn read_only_ann() -> CapabilityAnnotations {
    CapabilityAnnotations::new()
        .with_read_only(true)
        .with_idempotent(true)
}

/// Register `browser.frames`, `browser.devtools`, `browser.diagnostics`, and `browser.extensions`.
pub(crate) fn register_advanced_capabilities<A: EngineAdapter + 'static>(
    builder: InProcessProviderBuilder,
    state: Arc<BrowserServerState<A>>,
) -> InProcessProviderBuilder {
    let builder = register_frames(builder, Arc::clone(&state));
    let builder = register_devtools(builder, Arc::clone(&state));
    let builder = register_diagnostics(builder, Arc::clone(&state));
    register_extensions(builder, state)
}

fn register_frames<A: EngineAdapter + 'static>(
    builder: InProcessProviderBuilder,
    state: Arc<BrowserServerState<A>>,
) -> InProcessProviderBuilder {
    let schema = json!({
        "type": "object",
        "properties": {
            "action": { "type": "string", "enum": ["list"] },
            "tab_id": { "type": "integer", "minimum": 1 }
        },
        "required": ["action"],
        "additionalProperties": false
    });
    builder.capability_with_meta(
        BROWSER_FRAMES,
        "List authoritative live frames in the host frame tree.",
        "browser.frames(action: string, tab_id?: integer): object",
        schema,
        None,
        Some(read_only_ann()),
        move |params, _ctx| {
            let state = Arc::clone(&state);
            Box::pin(async move { handle_frames(&state, params).await })
        },
    )
}

fn register_devtools<A: EngineAdapter + 'static>(
    builder: InProcessProviderBuilder,
    state: Arc<BrowserServerState<A>>,
) -> InProcessProviderBuilder {
    let schema = json!({
        "type": "object",
        "properties": {
            "action": { "type": "string", "enum": ["snapshot", "console", "network", "perf"] },
            "tab_id": { "type": "integer", "minimum": 1 }
        },
        "required": ["action", "tab_id"],
        "additionalProperties": false
    });
    builder.capability_with_meta(
        BROWSER_DEVTOOLS,
        "Query live DevTools snapshot, console, network, or perf metrics.",
        "browser.devtools(action: string, tab_id: integer): object",
        schema,
        None,
        Some(read_only_ann()),
        move |params, _ctx| {
            let state = Arc::clone(&state);
            Box::pin(async move { handle_devtools(&state, params).await })
        },
    )
}

fn register_diagnostics<A: EngineAdapter + 'static>(
    builder: InProcessProviderBuilder,
    state: Arc<BrowserServerState<A>>,
) -> InProcessProviderBuilder {
    let schema = json!({
        "type": "object",
        "properties": {
            "action": { "type": "string", "enum": ["processes", "summary", "monitor"] },
            "duration_ms": { "type": "integer", "minimum": 50, "maximum": 30000 }
        },
        "additionalProperties": false
    });
    builder.capability_with_meta(
        BROWSER_DIAGNOSTICS,
        "Inspect host runtime diagnostics and live tab process state.",
        "browser.diagnostics(action?: string, duration_ms?: integer): object",
        schema,
        None,
        Some(read_only_ann()),
        move |params, ctx| {
            let state = Arc::clone(&state);
            Box::pin(async move { handle_diagnostics(&state, params, ctx).await })
        },
    )
}

fn register_extensions<A: EngineAdapter + 'static>(
    builder: InProcessProviderBuilder,
    state: Arc<BrowserServerState<A>>,
) -> InProcessProviderBuilder {
    let schema = json!({
        "type": "object",
        "properties": {
            "action": {
                "type": "string",
                "enum": ["list", "install_mv3", "uninstall", "check_url", "ext"]
            },
            "manifest_path": { "type": "string" },
            "rules_path": { "type": "string" },
            "id": { "type": "string" },
            "url": { "type": "string" },
            "data_dir": { "type": "string" }
        },
        "additionalProperties": false
    });
    builder.capability_with_meta(
        BROWSER_EXTENSIONS,
        "Manage and inspect MV3 extensions registered in the host broker or data directory.",
        "browser.extensions(action?: string, manifest_path?: string, rules_path?: string, id?: string, url?: string, data_dir?: string): object",
        schema,
        None,
        Some(CapabilityAnnotations::new()),
        move |params, _ctx| {
            let state = Arc::clone(&state);
            Box::pin(async move { handle_extensions(&state, params).await })
        },
    )
}
