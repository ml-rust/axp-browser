//! Schema registration helpers for the 7 Priority 1 browser capabilities.

use std::sync::Arc;

use axp_browser_proto::{
    BROWSER_BOOKMARKS, BROWSER_DOWNLOADS, BROWSER_HISTORY, BROWSER_PERMISSIONS, BROWSER_PROFILES,
    BROWSER_SETTINGS, BROWSER_WINDOWS,
};
use axp_core::InProcessProviderBuilder;
use axp_proto::CapabilityAnnotations;
use serde_json::json;

use crate::adapter::EngineAdapter;
use crate::server::provider::priority1::{
    handle_bookmarks, handle_downloads, handle_history, handle_permissions, handle_profiles,
    handle_settings, handle_windows,
};
use crate::server::state::BrowserServerState;

fn mutating_ann() -> CapabilityAnnotations {
    CapabilityAnnotations::new()
}

/// Register all 7 Priority 1 capabilities on `builder`.
pub(crate) fn register_priority1_capabilities<A: EngineAdapter + 'static>(
    builder: InProcessProviderBuilder,
    state: Arc<BrowserServerState<A>>,
) -> InProcessProviderBuilder {
    let builder = register_windows(builder, Arc::clone(&state));
    let builder = register_bookmarks(builder, Arc::clone(&state));
    let builder = register_history(builder, Arc::clone(&state));
    let builder = register_downloads(builder, Arc::clone(&state));
    let builder = register_permissions(builder, Arc::clone(&state));
    let builder = register_profiles(builder, Arc::clone(&state));
    register_settings(builder, state)
}

fn register_windows<A: EngineAdapter + 'static>(
    builder: InProcessProviderBuilder,
    state: Arc<BrowserServerState<A>>,
) -> InProcessProviderBuilder {
    let schema = json!({
        "type": "object",
        "properties": {
            "action": { "type": "string", "enum": ["list", "create", "focus", "resize", "close"] },
            "window_id": { "type": "integer", "minimum": 1 },
            "title": { "type": "string" },
            "width": { "type": "integer", "minimum": 1, "maximum": 16384 },
            "height": { "type": "integer", "minimum": 1, "maximum": 16384 },
            "expected_revision": { "type": "integer", "minimum": 0 },
            "idempotency_key": { "type": "string", "minLength": 1 },
            "dry_run": { "type": "boolean" }
        },
        "required": ["action"],
        "additionalProperties": false
    });
    builder.capability_with_meta(
        BROWSER_WINDOWS,
        "List, create, focus, resize, or close browser windows.",
        "browser.windows(action: string, window_id?: integer, title?: string, width?: integer, height?: integer, dry_run?: boolean): object",
        schema,
        None,
        Some(mutating_ann()),
        move |params, _ctx| {
            let state = Arc::clone(&state);
            Box::pin(async move { handle_windows(&state, params).await })
        },
    )
}

fn register_bookmarks<A: EngineAdapter + 'static>(
    builder: InProcessProviderBuilder,
    state: Arc<BrowserServerState<A>>,
) -> InProcessProviderBuilder {
    let schema = json!({
        "type": "object",
        "properties": {
            "action": { "type": "string", "enum": ["list", "add", "remove", "clear"] },
            "id": { "type": "string" },
            "url": { "type": "string" },
            "title": { "type": "string" },
            "folder_id": { "type": "string" },
            "query": { "type": "string" },
            "expected_revision": { "type": "integer", "minimum": 0 },
            "idempotency_key": { "type": "string", "minLength": 1 },
            "dry_run": { "type": "boolean" }
        },
        "required": ["action"],
        "additionalProperties": false
    });
    builder.capability_with_meta(
        BROWSER_BOOKMARKS,
        "List, add, remove, or clear persisted browser bookmarks.",
        "browser.bookmarks(action: string, id?: string, url?: string, title?: string, folder_id?: string, query?: string, dry_run?: boolean): object",
        schema,
        None,
        Some(mutating_ann()),
        move |params, _ctx| {
            let state = Arc::clone(&state);
            Box::pin(async move { handle_bookmarks(&state, params).await })
        },
    )
}

fn register_history<A: EngineAdapter + 'static>(
    builder: InProcessProviderBuilder,
    state: Arc<BrowserServerState<A>>,
) -> InProcessProviderBuilder {
    let schema = json!({
        "type": "object",
        "properties": {
            "action": { "type": "string", "enum": ["list", "clear"] },
            "query": { "type": "string" },
            "limit": { "type": "integer", "minimum": 1, "maximum": 10000 },
            "expected_revision": { "type": "integer", "minimum": 0 },
            "idempotency_key": { "type": "string", "minLength": 1 },
            "dry_run": { "type": "boolean" }
        },
        "required": ["action"],
        "additionalProperties": false
    });
    builder.capability_with_meta(
        BROWSER_HISTORY,
        "List or clear persisted browsing history entries.",
        "browser.history(action: string, query?: string, limit?: integer, dry_run?: boolean): object",
        schema,
        None,
        Some(mutating_ann()),
        move |params, _ctx| {
            let state = Arc::clone(&state);
            Box::pin(async move { handle_history(&state, params).await })
        },
    )
}

fn register_downloads<A: EngineAdapter + 'static>(
    builder: InProcessProviderBuilder,
    state: Arc<BrowserServerState<A>>,
) -> InProcessProviderBuilder {
    let schema = json!({
        "type": "object",
        "properties": {
            "action": { "type": "string", "enum": ["start", "list", "get", "cancel"] },
            "id": { "type": "integer", "minimum": 1 },
            "url": { "type": "string" },
            "filename": { "type": "string" },
            "expected_revision": { "type": "integer", "minimum": 0 },
            "idempotency_key": { "type": "string", "minLength": 1 },
            "dry_run": { "type": "boolean" }
        },
        "required": ["action"],
        "additionalProperties": false
    });
    builder.capability_with_meta(
        BROWSER_DOWNLOADS,
        "Start, list, inspect, or cancel browser downloads.",
        "browser.downloads(action: string, id?: integer, url?: string, filename?: string, dry_run?: boolean): object",
        schema,
        None,
        Some(mutating_ann()),
        move |params, _ctx| {
            let state = Arc::clone(&state);
            Box::pin(async move { handle_downloads(&state, params).await })
        },
    )
}

fn register_permissions<A: EngineAdapter + 'static>(
    builder: InProcessProviderBuilder,
    state: Arc<BrowserServerState<A>>,
) -> InProcessProviderBuilder {
    let schema = json!({
        "type": "object",
        "properties": {
            "action": { "type": "string", "enum": ["list", "get", "set", "revoke"] },
            "origin": { "type": "string" },
            "permission": { "type": "string" },
            "decision": { "type": "string", "enum": ["allow", "deny", "prompt"] },
            "expected_revision": { "type": "integer", "minimum": 0 },
            "idempotency_key": { "type": "string", "minLength": 1 },
            "dry_run": { "type": "boolean" }
        },
        "required": ["action"],
        "additionalProperties": false
    });
    builder.capability_with_meta(
        BROWSER_PERMISSIONS,
        "List, inspect, deny, or revoke origin site permissions.",
        "browser.permissions(action: string, origin?: string, permission?: string, decision?: string, dry_run?: boolean): object",
        schema,
        None,
        Some(mutating_ann()),
        move |params, _ctx| {
            let state = Arc::clone(&state);
            Box::pin(async move { handle_permissions(&state, params).await })
        },
    )
}

fn register_profiles<A: EngineAdapter + 'static>(
    builder: InProcessProviderBuilder,
    state: Arc<BrowserServerState<A>>,
) -> InProcessProviderBuilder {
    let schema = json!({
        "type": "object",
        "properties": {
            "action": { "type": "string", "enum": ["list", "create"] },
            "profile_id": { "type": "string" },
            "expected_revision": { "type": "integer", "minimum": 0 },
            "idempotency_key": { "type": "string", "minLength": 1 },
            "dry_run": { "type": "boolean" }
        },
        "required": ["action"],
        "additionalProperties": false
    });
    builder.capability_with_meta(
        BROWSER_PROFILES,
        "List or create isolated browser profile containers.",
        "browser.profiles(action: string, profile_id?: string, dry_run?: boolean): object",
        schema,
        None,
        Some(mutating_ann()),
        move |params, _ctx| {
            let state = Arc::clone(&state);
            Box::pin(async move { handle_profiles(&state, params).await })
        },
    )
}

fn register_settings<A: EngineAdapter + 'static>(
    builder: InProcessProviderBuilder,
    state: Arc<BrowserServerState<A>>,
) -> InProcessProviderBuilder {
    let schema = json!({
        "type": "object",
        "properties": {
            "action": { "type": "string", "enum": ["get", "set", "reset"] },
            "key": { "type": "string" },
            "value": { "type": ["string", "integer", "boolean", "null"] },
            "expected_revision": { "type": "integer", "minimum": 0 },
            "idempotency_key": { "type": "string", "minLength": 1 },
            "dry_run": { "type": "boolean" }
        },
        "required": ["action"],
        "additionalProperties": false
    });
    builder.capability_with_meta(
        BROWSER_SETTINGS,
        "Read, update, or reset persisted browser settings.",
        "browser.settings(action: string, key?: string, value?: any, dry_run?: boolean): object",
        schema,
        None,
        Some(mutating_ann()),
        move |params, _ctx| {
            let state = Arc::clone(&state);
            Box::pin(async move { handle_settings(&state, params).await })
        },
    )
}
