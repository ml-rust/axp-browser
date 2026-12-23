//! Schema registration helpers for the 5 `browser.ui.*` capabilities.

use std::sync::Arc;

use axp_browser_proto::{
    BROWSER_UI_CHROME_CONTROL_INVOKE, BROWSER_UI_CHROME_CONTROLS_LIST, BROWSER_UI_MENU_INVOKE,
    BROWSER_UI_MENU_LIST, BROWSER_UI_SHORTCUT_INVOKE,
};
use axp_core::InProcessProviderBuilder;
use axp_proto::CapabilityAnnotations;
use serde_json::json;

use crate::adapter::EngineAdapter;
use crate::server::provider::ui::{
    handle_chrome_control_invoke, handle_chrome_controls_list, handle_menu_invoke,
    handle_menu_list, handle_shortcut_invoke,
};
use crate::server::state::BrowserServerState;

fn read_only_ann() -> CapabilityAnnotations {
    CapabilityAnnotations::new()
        .with_read_only(true)
        .with_idempotent(true)
}

fn mutating_ann() -> CapabilityAnnotations {
    CapabilityAnnotations::new()
}

/// Register all 5 `browser.ui.*` capabilities on `builder`.
pub(crate) fn register_ui_capabilities<A: EngineAdapter + 'static>(
    builder: InProcessProviderBuilder,
    state: Arc<BrowserServerState<A>>,
) -> InProcessProviderBuilder {
    let builder = register_chrome_controls_list(builder, Arc::clone(&state));
    let builder = register_chrome_control_invoke(builder, Arc::clone(&state));
    let builder = register_shortcut_invoke(builder, Arc::clone(&state));
    let builder = register_menu_list(builder, Arc::clone(&state));
    register_menu_invoke(builder, state)
}

fn register_chrome_controls_list<A: EngineAdapter + 'static>(
    builder: InProcessProviderBuilder,
    state: Arc<BrowserServerState<A>>,
) -> InProcessProviderBuilder {
    let schema = json!({
        "type": "object",
        "properties": {
            "surface": { "type": "string", "enum": ["chrome", "web", "app"] },
            "role": { "type": "string" }
        },
        "additionalProperties": false
    });
    builder.capability_with_meta(
        BROWSER_UI_CHROME_CONTROLS_LIST,
        "List interactive browser chrome controls.",
        "browser.ui.chrome_controls_list(surface?: string, role?: string): object",
        schema,
        None,
        Some(read_only_ann()),
        move |params, _ctx| {
            let state = Arc::clone(&state);
            Box::pin(async move { handle_chrome_controls_list(&state, params).await })
        },
    )
}

fn register_chrome_control_invoke<A: EngineAdapter + 'static>(
    builder: InProcessProviderBuilder,
    state: Arc<BrowserServerState<A>>,
) -> InProcessProviderBuilder {
    let schema = json!({
        "type": "object",
        "properties": {
            "control_id": { "type": "string" },
            "value": { "type": "string" },
            "dry_run": { "type": "boolean" }
        },
        "required": ["control_id"],
        "additionalProperties": false
    });
    builder.capability_with_meta(
        BROWSER_UI_CHROME_CONTROL_INVOKE,
        "Invoke an interactive browser chrome control.",
        "browser.ui.chrome_control_invoke(control_id: string, value?: string, dry_run?: boolean): object",
        schema,
        None,
        Some(mutating_ann()),
        move |params, _ctx| {
            let state = Arc::clone(&state);
            Box::pin(async move { handle_chrome_control_invoke(&state, params).await })
        },
    )
}

fn register_shortcut_invoke<A: EngineAdapter + 'static>(
    builder: InProcessProviderBuilder,
    state: Arc<BrowserServerState<A>>,
) -> InProcessProviderBuilder {
    let schema = json!({
        "type": "object",
        "properties": {
            "shortcut": { "type": "string" },
            "dry_run": { "type": "boolean" }
        },
        "required": ["shortcut"],
        "additionalProperties": false
    });
    builder.capability_with_meta(
        BROWSER_UI_SHORTCUT_INVOKE,
        "Invoke a browser keyboard shortcut.",
        "browser.ui.shortcut_invoke(shortcut: string, dry_run?: boolean): object",
        schema,
        None,
        Some(mutating_ann()),
        move |params, _ctx| {
            let state = Arc::clone(&state);
            Box::pin(async move { handle_shortcut_invoke(&state, params).await })
        },
    )
}

fn register_menu_list<A: EngineAdapter + 'static>(
    builder: InProcessProviderBuilder,
    state: Arc<BrowserServerState<A>>,
) -> InProcessProviderBuilder {
    let schema = json!({
        "type": "object",
        "properties": {
            "menu": { "type": "string" }
        },
        "additionalProperties": false
    });
    builder.capability_with_meta(
        BROWSER_UI_MENU_LIST,
        "List available browser menu entries.",
        "browser.ui.menu_list(menu?: string): object",
        schema,
        None,
        Some(read_only_ann()),
        move |params, _ctx| {
            let state = Arc::clone(&state);
            Box::pin(async move { handle_menu_list(&state, params).await })
        },
    )
}

fn register_menu_invoke<A: EngineAdapter + 'static>(
    builder: InProcessProviderBuilder,
    state: Arc<BrowserServerState<A>>,
) -> InProcessProviderBuilder {
    let schema = json!({
        "type": "object",
        "properties": {
            "menu_id": { "type": "string" },
            "dry_run": { "type": "boolean" }
        },
        "required": ["menu_id"],
        "additionalProperties": false
    });
    builder.capability_with_meta(
        BROWSER_UI_MENU_INVOKE,
        "Invoke a browser menu entry.",
        "browser.ui.menu_invoke(menu_id: string, dry_run?: boolean): object",
        schema,
        None,
        Some(mutating_ann()),
        move |params, _ctx| {
            let state = Arc::clone(&state);
            Box::pin(async move { handle_menu_invoke(&state, params).await })
        },
    )
}
