//! Schema registration (part 2) for Wave 2b find-bar, search-engine, and site/TLS capabilities.

use std::sync::Arc;

use axp_browser_proto::{
    BROWSER_NAVIGATION_FIND_BAR_CLOSE, BROWSER_NAVIGATION_FIND_BAR_MATCH_COUNT,
    BROWSER_NAVIGATION_FIND_BAR_NEXT, BROWSER_NAVIGATION_FIND_BAR_OPEN,
    BROWSER_NAVIGATION_FIND_BAR_PREV, BROWSER_NAVIGATION_FIND_BAR_SET_QUERY,
    BROWSER_NAVIGATION_FIND_BAR_TOGGLE_CASE, BROWSER_NAVIGATION_FIND_BAR_TOGGLE_WHOLE_WORD,
    BROWSER_NAVIGATION_SEARCH_ENGINE_ADD, BROWSER_NAVIGATION_SEARCH_ENGINE_EDIT,
    BROWSER_NAVIGATION_SEARCH_ENGINE_LIST, BROWSER_NAVIGATION_SEARCH_ENGINE_REMOVE,
    BROWSER_NAVIGATION_SEARCH_ENGINE_SET_DEFAULT, BROWSER_NAVIGATION_SITE_INFO_INSPECT,
    BROWSER_NAVIGATION_TLS_CERT_INSPECT,
};
use axp_core::InProcessProviderBuilder;
use serde_json::json;

use crate::adapter::EngineAdapter;
use crate::server::provider::daily_wave2b::schemas_nav::{
    CapSpec, destructive, mutating, obj_schema, read_only, reg, tab_dry_schema,
};
use crate::server::provider::daily_wave2b::{nav_engines, nav_find_bar};
use crate::server::state::BrowserServerState;

pub(super) fn register_nav_part2<A: EngineAdapter + 'static>(
    builder: InProcessProviderBuilder,
    state: Arc<BrowserServerState<A>>,
) -> InProcessProviderBuilder {
    let builder = register_find_bar_a(builder, &state);
    let builder = register_find_bar_b(builder, &state);
    let builder = register_search_engines(builder, &state);
    register_site_inspect(builder, &state)
}

fn register_find_bar_a<A: EngineAdapter + 'static>(
    b: InProcessProviderBuilder,
    s: &Arc<BrowserServerState<A>>,
) -> InProcessProviderBuilder {
    let b = reg(
        b,
        s,
        CapSpec {
            name: BROWSER_NAVIGATION_FIND_BAR_OPEN,
            desc: "Open the interactive in-page find bar.",
            sig: "browser.navigation.find_bar_open(tab_id: integer, query?: string, dry_run?: boolean): object",
            schema: obj_schema(
                json!({
                    "tab_id": { "type": "integer" }, "query": { "type": "string" },
                    "dry_run": { "type": "boolean" }
                }),
                &["tab_id"],
            ),
            ann: mutating(),
        },
        |st, p| Box::pin(async move { nav_find_bar::handle_open(&st, &p).await }),
    );
    let b = reg(
        b,
        s,
        CapSpec {
            name: BROWSER_NAVIGATION_FIND_BAR_SET_QUERY,
            desc: "Set the search query in the open find bar.",
            sig: "browser.navigation.find_bar_set_query(tab_id: integer, query: string, dry_run?: boolean): object",
            schema: obj_schema(
                json!({
                    "tab_id": { "type": "integer" }, "query": { "type": "string" },
                    "dry_run": { "type": "boolean" }
                }),
                &["tab_id", "query"],
            ),
            ann: mutating(),
        },
        |st, p| Box::pin(async move { nav_find_bar::handle_set_query(&st, &p).await }),
    );
    let b = reg(
        b,
        s,
        CapSpec {
            name: BROWSER_NAVIGATION_FIND_BAR_NEXT,
            desc: "Advance to the next match in the find bar.",
            sig: "browser.navigation.find_bar_next(tab_id: integer, dry_run?: boolean): object",
            schema: tab_dry_schema(),
            ann: mutating(),
        },
        |st, p| Box::pin(async move { nav_find_bar::handle_next(&st, &p).await }),
    );
    reg(
        b,
        s,
        CapSpec {
            name: BROWSER_NAVIGATION_FIND_BAR_PREV,
            desc: "Jump to the previous match in the find bar.",
            sig: "browser.navigation.find_bar_prev(tab_id: integer, dry_run?: boolean): object",
            schema: tab_dry_schema(),
            ann: mutating(),
        },
        |st, p| Box::pin(async move { nav_find_bar::handle_prev(&st, &p).await }),
    )
}

fn register_find_bar_b<A: EngineAdapter + 'static>(
    b: InProcessProviderBuilder,
    s: &Arc<BrowserServerState<A>>,
) -> InProcessProviderBuilder {
    let b = reg(
        b,
        s,
        CapSpec {
            name: BROWSER_NAVIGATION_FIND_BAR_TOGGLE_CASE,
            desc: "Toggle case sensitivity in the find bar.",
            sig: "browser.navigation.find_bar_toggle_case(tab_id: integer, dry_run?: boolean): object",
            schema: tab_dry_schema(),
            ann: mutating(),
        },
        |st, p| Box::pin(async move { nav_find_bar::handle_toggle_case(&st, &p).await }),
    );
    let b = reg(
        b,
        s,
        CapSpec {
            name: BROWSER_NAVIGATION_FIND_BAR_TOGGLE_WHOLE_WORD,
            desc: "Toggle whole-word matching in the find bar.",
            sig: "browser.navigation.find_bar_toggle_whole_word(tab_id: integer, dry_run?: boolean): object",
            schema: tab_dry_schema(),
            ann: mutating(),
        },
        |st, p| Box::pin(async move { nav_find_bar::handle_toggle_whole_word(&st, &p).await }),
    );
    let b = reg(
        b,
        s,
        CapSpec {
            name: BROWSER_NAVIGATION_FIND_BAR_MATCH_COUNT,
            desc: "Read the active match index and count from the find bar.",
            sig: "browser.navigation.find_bar_match_count(tab_id: integer): object",
            schema: obj_schema(json!({ "tab_id": { "type": "integer" } }), &["tab_id"]),
            ann: read_only(),
        },
        |st, p| Box::pin(async move { nav_find_bar::handle_match_count(&st, &p).await }),
    );
    reg(
        b,
        s,
        CapSpec {
            name: BROWSER_NAVIGATION_FIND_BAR_CLOSE,
            desc: "Close the interactive in-page find bar.",
            sig: "browser.navigation.find_bar_close(tab_id: integer, dry_run?: boolean): object",
            schema: tab_dry_schema(),
            ann: mutating(),
        },
        |st, p| Box::pin(async move { nav_find_bar::handle_close(&st, &p).await }),
    )
}

fn register_search_engines<A: EngineAdapter + 'static>(
    b: InProcessProviderBuilder,
    s: &Arc<BrowserServerState<A>>,
) -> InProcessProviderBuilder {
    let b = reg(
        b,
        s,
        CapSpec {
            name: BROWSER_NAVIGATION_SEARCH_ENGINE_LIST,
            desc: "List configured search engines and their keywords.",
            sig: "browser.navigation.search_engine_list(): object",
            schema: obj_schema(json!({}), &[]),
            ann: read_only(),
        },
        |st, p| Box::pin(async move { nav_engines::handle_engine_list(&st, &p).await }),
    );
    let b = reg(
        b,
        s,
        CapSpec {
            name: BROWSER_NAVIGATION_SEARCH_ENGINE_ADD,
            desc: "Add a custom search engine entry.",
            sig: "browser.navigation.search_engine_add(name: string, keyword: string, url_template: string, is_default?: boolean, dry_run?: boolean): object",
            schema: obj_schema(
                json!({
                    "name": { "type": "string" }, "keyword": { "type": "string" },
                    "url_template": { "type": "string" }, "is_default": { "type": "boolean" },
                    "dry_run": { "type": "boolean" }
                }),
                &["name", "keyword", "url_template"],
            ),
            ann: mutating(),
        },
        |st, p| Box::pin(async move { nav_engines::handle_engine_add(&st, &p).await }),
    );
    let b = reg(
        b,
        s,
        CapSpec {
            name: BROWSER_NAVIGATION_SEARCH_ENGINE_EDIT,
            desc: "Edit an existing search engine configuration.",
            sig: "browser.navigation.search_engine_edit(id: string, name?: string, keyword?: string, url_template?: string, dry_run?: boolean): object",
            schema: obj_schema(
                json!({
                    "id": { "type": "string" }, "name": { "type": "string" },
                    "keyword": { "type": "string" }, "url_template": { "type": "string" },
                    "dry_run": { "type": "boolean" }
                }),
                &["id"],
            ),
            ann: mutating(),
        },
        |st, p| Box::pin(async move { nav_engines::handle_engine_edit(&st, &p).await }),
    );
    let b = reg(
        b,
        s,
        CapSpec {
            name: BROWSER_NAVIGATION_SEARCH_ENGINE_REMOVE,
            desc: "Remove a custom search engine entry.",
            sig: "browser.navigation.search_engine_remove(id: string, dry_run?: boolean): object",
            schema: obj_schema(
                json!({ "id": { "type": "string" }, "dry_run": { "type": "boolean" } }),
                &["id"],
            ),
            ann: destructive(),
        },
        |st, p| Box::pin(async move { nav_engines::handle_engine_remove(&st, &p).await }),
    );
    reg(
        b,
        s,
        CapSpec {
            name: BROWSER_NAVIGATION_SEARCH_ENGINE_SET_DEFAULT,
            desc: "Set the default search engine.",
            sig: "browser.navigation.search_engine_set_default(id: string, dry_run?: boolean): object",
            schema: obj_schema(
                json!({ "id": { "type": "string" }, "dry_run": { "type": "boolean" } }),
                &["id"],
            ),
            ann: mutating(),
        },
        |st, p| Box::pin(async move { nav_engines::handle_engine_set_default(&st, &p).await }),
    )
}

fn register_site_inspect<A: EngineAdapter + 'static>(
    b: InProcessProviderBuilder,
    s: &Arc<BrowserServerState<A>>,
) -> InProcessProviderBuilder {
    let b = reg(
        b,
        s,
        CapSpec {
            name: BROWSER_NAVIGATION_SITE_INFO_INSPECT,
            desc: "Inspect the URL bar site-info popover for a tab.",
            sig: "browser.navigation.site_info_inspect(tab_id: integer): object",
            schema: obj_schema(json!({ "tab_id": { "type": "integer" } }), &["tab_id"]),
            ann: read_only(),
        },
        |st, p| Box::pin(async move { nav_engines::handle_site_info_inspect(&st, &p).await }),
    );
    reg(
        b,
        s,
        CapSpec {
            name: BROWSER_NAVIGATION_TLS_CERT_INSPECT,
            desc: "Inspect TLS certificate details for the current origin.",
            sig: "browser.navigation.tls_cert_inspect(tab_id: integer): object",
            schema: obj_schema(json!({ "tab_id": { "type": "integer" } }), &["tab_id"]),
            ann: read_only(),
        },
        |st, p| Box::pin(async move { nav_engines::handle_tls_cert_inspect(&st, &p).await }),
    )
}
