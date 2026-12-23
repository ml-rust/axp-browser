//! Schema registration (part 1) for Wave 2b `browser.navigation.*` capabilities.

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use axp_browser_proto::{
    BROWSER_NAVIGATION_ADDRESS_BAR_EDIT, BROWSER_NAVIGATION_ADDRESS_BAR_FOCUS,
    BROWSER_NAVIGATION_ADDRESS_BAR_KEYWORD_SEARCH, BROWSER_NAVIGATION_ADDRESS_BAR_SEARCH,
    BROWSER_NAVIGATION_ADDRESS_BAR_SELECT_RESULT, BROWSER_NAVIGATION_ADDRESS_BAR_SUGGESTIONS,
    BROWSER_NAVIGATION_BACK, BROWSER_NAVIGATION_FORWARD, BROWSER_NAVIGATION_GET_URL,
    BROWSER_NAVIGATION_HISTORY_DROPDOWN_LIST, BROWSER_NAVIGATION_HISTORY_JUMP,
    BROWSER_NAVIGATION_NAVIGATE, BROWSER_NAVIGATION_OPEN, BROWSER_NAVIGATION_RELOAD,
    BROWSER_NAVIGATION_RELOAD_BYPASS_CACHE, BROWSER_NAVIGATION_STOP,
};
use axp_core::{Error as AxpError, InProcessOutput, InProcessProviderBuilder};
use axp_proto::CapabilityAnnotations;
use serde_json::{Value, json};

use crate::adapter::EngineAdapter;
use crate::server::provider::daily_wave2b::{nav_address_bar, navigation};
use crate::server::state::BrowserServerState;

pub(super) fn read_only() -> CapabilityAnnotations {
    CapabilityAnnotations::new()
        .with_read_only(true)
        .with_idempotent(true)
}

pub(super) fn mutating() -> CapabilityAnnotations {
    CapabilityAnnotations::new()
}

pub(super) fn destructive() -> CapabilityAnnotations {
    CapabilityAnnotations::new().with_destructive(true)
}

pub(super) fn obj_schema(properties: Value, required: &[&str]) -> Value {
    if required.is_empty() {
        json!({ "type": "object", "properties": properties, "additionalProperties": false })
    } else {
        json!({ "type": "object", "properties": properties, "required": required, "additionalProperties": false })
    }
}

pub(super) fn tab_dry_schema() -> Value {
    obj_schema(
        json!({ "tab_id": { "type": "integer" }, "dry_run": { "type": "boolean" } }),
        &["tab_id"],
    )
}

type HandlerFut = Pin<Box<dyn Future<Output = Result<InProcessOutput, AxpError>> + Send>>;

pub(super) struct CapSpec {
    pub(super) name: &'static str,
    pub(super) desc: &'static str,
    pub(super) sig: &'static str,
    pub(super) schema: Value,
    pub(super) ann: CapabilityAnnotations,
}

pub(super) fn reg<A, F>(
    builder: InProcessProviderBuilder,
    state: &Arc<BrowserServerState<A>>,
    spec: CapSpec,
    handler: F,
) -> InProcessProviderBuilder
where
    A: EngineAdapter + 'static,
    F: Fn(Arc<BrowserServerState<A>>, Value) -> HandlerFut + Send + Sync + 'static,
{
    let state = Arc::clone(state);
    builder.capability_with_meta(
        spec.name,
        spec.desc,
        spec.sig,
        spec.schema,
        None,
        Some(spec.ann),
        move |params, _| handler(Arc::clone(&state), params.clone()),
    )
}

/// Register all 56 Wave 2b daily-driver `browser.*` capabilities on `builder`.
pub(crate) fn register_daily_wave2b_capabilities<A: EngineAdapter + 'static>(
    builder: InProcessProviderBuilder,
    state: Arc<BrowserServerState<A>>,
) -> InProcessProviderBuilder {
    let builder = super::schemas_tabs::register_tabs_schemas(builder, Arc::clone(&state));
    let builder = register_nav_core_a(builder, &state);
    let builder = register_nav_core_b(builder, &state);
    let builder = register_nav_bar_a(builder, &state);
    let builder = register_nav_bar_b(builder, &state);
    super::schemas_nav2::register_nav_part2(builder, state)
}

fn register_nav_core_a<A: EngineAdapter + 'static>(
    b: InProcessProviderBuilder,
    s: &Arc<BrowserServerState<A>>,
) -> InProcessProviderBuilder {
    let b = reg(
        b,
        s,
        CapSpec {
            name: BROWSER_NAVIGATION_OPEN,
            desc: "Open a URL in the active or specified tab.",
            sig: "browser.navigation.open(url: string, tab_id?: integer, window_id?: string, dry_run?: boolean): object",
            schema: obj_schema(
                json!({
                    "url": { "type": "string" }, "tab_id": { "type": "integer" },
                    "window_id": { "type": "string" }, "dry_run": { "type": "boolean" }
                }),
                &["url"],
            ),
            ann: mutating(),
        },
        |st, p| Box::pin(async move { navigation::handle_open(&st, &p).await }),
    );
    let b = reg(
        b,
        s,
        CapSpec {
            name: BROWSER_NAVIGATION_NAVIGATE,
            desc: "Navigate an existing tab to a URL.",
            sig: "browser.navigation.navigate(tab_id: integer, url: string, dry_run?: boolean): object",
            schema: obj_schema(
                json!({
                    "tab_id": { "type": "integer" }, "url": { "type": "string" },
                    "dry_run": { "type": "boolean" }
                }),
                &["tab_id", "url"],
            ),
            ann: mutating(),
        },
        |st, p| Box::pin(async move { navigation::handle_navigate(&st, &p).await }),
    );
    let b = reg(
        b,
        s,
        CapSpec {
            name: BROWSER_NAVIGATION_BACK,
            desc: "Navigate back one entry in tab history.",
            sig: "browser.navigation.back(tab_id: integer, dry_run?: boolean): object",
            schema: tab_dry_schema(),
            ann: mutating(),
        },
        |st, p| Box::pin(async move { navigation::handle_back(&st, &p).await }),
    );
    let b = reg(
        b,
        s,
        CapSpec {
            name: BROWSER_NAVIGATION_FORWARD,
            desc: "Navigate forward one entry in tab history.",
            sig: "browser.navigation.forward(tab_id: integer, dry_run?: boolean): object",
            schema: tab_dry_schema(),
            ann: mutating(),
        },
        |st, p| Box::pin(async move { navigation::handle_forward(&st, &p).await }),
    );
    reg(
        b,
        s,
        CapSpec {
            name: BROWSER_NAVIGATION_RELOAD,
            desc: "Reload the current document using standard cache semantics.",
            sig: "browser.navigation.reload(tab_id: integer, dry_run?: boolean): object",
            schema: tab_dry_schema(),
            ann: mutating(),
        },
        |st, p| Box::pin(async move { navigation::handle_reload(&st, &p).await }),
    )
}

fn register_nav_core_b<A: EngineAdapter + 'static>(
    b: InProcessProviderBuilder,
    s: &Arc<BrowserServerState<A>>,
) -> InProcessProviderBuilder {
    let b = reg(
        b,
        s,
        CapSpec {
            name: BROWSER_NAVIGATION_RELOAD_BYPASS_CACHE,
            desc: "Reload the current document bypassing cache.",
            sig: "browser.navigation.reload_bypass_cache(tab_id: integer, dry_run?: boolean): object",
            schema: tab_dry_schema(),
            ann: mutating(),
        },
        |st, p| Box::pin(async move { navigation::handle_reload_bypass_cache(&st, &p).await }),
    );
    let b = reg(
        b,
        s,
        CapSpec {
            name: BROWSER_NAVIGATION_STOP,
            desc: "Stop an in-progress page load in a tab.",
            sig: "browser.navigation.stop(tab_id: integer, dry_run?: boolean): object",
            schema: tab_dry_schema(),
            ann: mutating(),
        },
        |st, p| Box::pin(async move { navigation::handle_stop(&st, &p).await }),
    );
    let b = reg(
        b,
        s,
        CapSpec {
            name: BROWSER_NAVIGATION_GET_URL,
            desc: "Read the current URL of a specified tab.",
            sig: "browser.navigation.get_url(tab_id: integer): object",
            schema: obj_schema(json!({ "tab_id": { "type": "integer" } }), &["tab_id"]),
            ann: read_only(),
        },
        |st, p| Box::pin(async move { navigation::handle_get_url(&st, &p).await }),
    );
    let b = reg(
        b,
        s,
        CapSpec {
            name: BROWSER_NAVIGATION_HISTORY_DROPDOWN_LIST,
            desc: "List entries in the tab history dropdown.",
            sig: "browser.navigation.history_dropdown_list(tab_id: integer, limit?: integer): object",
            schema: obj_schema(
                json!({ "tab_id": { "type": "integer" }, "limit": { "type": "integer" } }),
                &["tab_id"],
            ),
            ann: read_only(),
        },
        |st, p| Box::pin(async move { navigation::handle_history_dropdown_list(&st, &p).await }),
    );
    reg(
        b,
        s,
        CapSpec {
            name: BROWSER_NAVIGATION_HISTORY_JUMP,
            desc: "Jump directly to a specific history entry.",
            sig: "browser.navigation.history_jump(tab_id: integer, history_id: integer, dry_run?: boolean): object",
            schema: obj_schema(
                json!({
                    "tab_id": { "type": "integer" }, "history_id": { "type": "integer" },
                    "dry_run": { "type": "boolean" }
                }),
                &["tab_id", "history_id"],
            ),
            ann: mutating(),
        },
        |st, p| Box::pin(async move { navigation::handle_history_jump(&st, &p).await }),
    )
}

fn register_nav_bar_a<A: EngineAdapter + 'static>(
    b: InProcessProviderBuilder,
    s: &Arc<BrowserServerState<A>>,
) -> InProcessProviderBuilder {
    let b = reg(
        b,
        s,
        CapSpec {
            name: BROWSER_NAVIGATION_ADDRESS_BAR_FOCUS,
            desc: "Focus the browser address bar.",
            sig: "browser.navigation.address_bar.focus(tab_id?: integer): object",
            schema: obj_schema(json!({ "tab_id": { "type": "integer" } }), &[]),
            ann: mutating(),
        },
        |st, p| Box::pin(async move { nav_address_bar::handle_focus(&st, &p).await }),
    );
    let b = reg(
        b,
        s,
        CapSpec {
            name: BROWSER_NAVIGATION_ADDRESS_BAR_EDIT,
            desc: "Edit the text in the browser address bar.",
            sig: "browser.navigation.address_bar.edit(text: string, tab_id?: integer): object",
            schema: obj_schema(
                json!({ "text": { "type": "string" }, "tab_id": { "type": "integer" } }),
                &["text"],
            ),
            ann: mutating(),
        },
        |st, p| Box::pin(async move { nav_address_bar::handle_edit(&st, &p).await }),
    );
    reg(
        b,
        s,
        CapSpec {
            name: BROWSER_NAVIGATION_ADDRESS_BAR_SEARCH,
            desc: "Submit a search query through the address bar.",
            sig: "browser.navigation.address_bar.search(query: string, tab_id?: integer, dry_run?: boolean): object",
            schema: obj_schema(
                json!({
                    "query": { "type": "string" }, "tab_id": { "type": "integer" },
                    "dry_run": { "type": "boolean" }
                }),
                &["query"],
            ),
            ann: mutating(),
        },
        |st, p| Box::pin(async move { nav_address_bar::handle_search(&st, &p).await }),
    )
}

fn register_nav_bar_b<A: EngineAdapter + 'static>(
    b: InProcessProviderBuilder,
    s: &Arc<BrowserServerState<A>>,
) -> InProcessProviderBuilder {
    let b = reg(
        b,
        s,
        CapSpec {
            name: BROWSER_NAVIGATION_ADDRESS_BAR_SUGGESTIONS,
            desc: "Read autocomplete suggestions for an address bar query.",
            sig: "browser.navigation.address_bar.suggestions(query: string, limit?: integer): object",
            schema: obj_schema(
                json!({ "query": { "type": "string" }, "limit": { "type": "integer" } }),
                &["query"],
            ),
            ann: read_only(),
        },
        |st, p| Box::pin(async move { nav_address_bar::handle_suggestions(&st, &p).await }),
    );
    let b = reg(
        b,
        s,
        CapSpec {
            name: BROWSER_NAVIGATION_ADDRESS_BAR_SELECT_RESULT,
            desc: "Select an address bar suggestion to navigate.",
            sig: "browser.navigation.address_bar.select_result(url: string, title?: string, tab_id?: integer, dry_run?: boolean): object",
            schema: obj_schema(
                json!({
                    "url": { "type": "string" }, "title": { "type": "string" },
                    "tab_id": { "type": "integer" }, "dry_run": { "type": "boolean" }
                }),
                &["url"],
            ),
            ann: mutating(),
        },
        |st, p| Box::pin(async move { nav_address_bar::handle_select_result(&st, &p).await }),
    );
    reg(
        b,
        s,
        CapSpec {
            name: BROWSER_NAVIGATION_ADDRESS_BAR_KEYWORD_SEARCH,
            desc: "Execute a keyword-scoped search through the omnibox.",
            sig: "browser.navigation.address_bar.keyword_search(keyword: string, query: string, tab_id?: integer, dry_run?: boolean): object",
            schema: obj_schema(
                json!({
                    "keyword": { "type": "string" }, "query": { "type": "string" },
                    "tab_id": { "type": "integer" }, "dry_run": { "type": "boolean" }
                }),
                &["keyword", "query"],
            ),
            ann: mutating(),
        },
        |st, p| Box::pin(async move { nav_address_bar::handle_keyword_search(&st, &p).await }),
    )
}
