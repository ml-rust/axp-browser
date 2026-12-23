//! Self-contained schema registration for all 25 `browser.tabs.*` Wave 2b capabilities.

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use axp_browser_proto::{
    BROWSER_TABS_ACTIVATE, BROWSER_TABS_CLOSE, BROWSER_TABS_CLOSE_OTHERS,
    BROWSER_TABS_CLOSE_TO_RIGHT, BROWSER_TABS_CREATE, BROWSER_TABS_DETACH_TO_WINDOW,
    BROWSER_TABS_DISCARD, BROWSER_TABS_DUPLICATE, BROWSER_TABS_FIND_IN_TAB, BROWSER_TABS_LIST,
    BROWSER_TABS_LIST_AUDIBLE, BROWSER_TABS_MOVE, BROWSER_TABS_MOVE_TO_WINDOW, BROWSER_TABS_MUTE,
    BROWSER_TABS_PIN, BROWSER_TABS_RECENTLY_CLOSED_LIST, BROWSER_TABS_REORDER,
    BROWSER_TABS_RESTORE, BROWSER_TABS_SEARCH_ALL_WINDOWS, BROWSER_TABS_UNMUTE, BROWSER_TABS_UNPIN,
    BROWSER_TABS_WAKE_RELOAD, BROWSER_TABS_ZOOM_GET, BROWSER_TABS_ZOOM_RESET,
    BROWSER_TABS_ZOOM_SET,
};
use axp_core::{Error as AxpError, InProcessOutput, InProcessProviderBuilder};
use axp_proto::CapabilityAnnotations;
use serde_json::{Value, json};

use super::tabs::{self};
use super::tabs_extra;
use crate::adapter::EngineAdapter;
use crate::server::state::BrowserServerState;

type HandlerFut = Pin<Box<dyn Future<Output = Result<InProcessOutput, AxpError>> + Send>>;

struct CapSpec {
    name: &'static str,
    desc: &'static str,
    sig: &'static str,
    schema: Value,
    ann: CapabilityAnnotations,
}

fn read_only() -> CapabilityAnnotations {
    CapabilityAnnotations::new()
        .with_read_only(true)
        .with_idempotent(true)
}

fn mutating() -> CapabilityAnnotations {
    CapabilityAnnotations::new()
}

fn destructive() -> CapabilityAnnotations {
    CapabilityAnnotations::new().with_destructive(true)
}

fn obj_schema(properties: Value, required: &[&str]) -> Value {
    if required.is_empty() {
        json!({ "type": "object", "properties": properties, "additionalProperties": false })
    } else {
        json!({ "type": "object", "properties": properties, "required": required, "additionalProperties": false })
    }
}

fn tab_dry_schema() -> Value {
    obj_schema(
        json!({ "tab_id": { "type": "integer" }, "dry_run": { "type": "boolean" } }),
        &["tab_id"],
    )
}

fn reg<A, F>(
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

/// Register all 25 Wave 2b `browser.tabs.*` capabilities on `builder`.
pub(super) fn register_tabs_schemas<A: EngineAdapter + 'static>(
    builder: InProcessProviderBuilder,
    state: Arc<BrowserServerState<A>>,
) -> InProcessProviderBuilder {
    let b = register_tabs_a(builder, &state);
    let b = register_tabs_b(b, &state);
    let b = register_tabs_c(b, &state);
    let b = register_tabs_d(b, &state);
    register_tabs_e(b, &state)
}

fn register_tabs_a<A: EngineAdapter + 'static>(
    b: InProcessProviderBuilder,
    s: &Arc<BrowserServerState<A>>,
) -> InProcessProviderBuilder {
    let b = reg(
        b,
        s,
        CapSpec {
            name: BROWSER_TABS_CREATE,
            desc: "Open a new tab in the active or specified window.",
            sig: "browser.tabs.create(url?: string, window_id?: string, pinned?: boolean, dry_run?: boolean): object",
            schema: obj_schema(
                json!({
                    "url": { "type": "string" },
                    "window_id": { "type": "string" },
                    "pinned": { "type": "boolean" },
                    "dry_run": { "type": "boolean" },
                }),
                &[],
            ),
            ann: mutating(),
        },
        |st, p| Box::pin(async move { tabs::handle_tabs_create(&st, &p).await }),
    );
    let b = reg(
        b,
        s,
        CapSpec {
            name: BROWSER_TABS_CLOSE,
            desc: "Close a specific tab and save it to recently closed.",
            sig: "browser.tabs.close(tab_id: integer, dry_run?: boolean): object",
            schema: tab_dry_schema(),
            ann: destructive(),
        },
        |st, p| Box::pin(async move { tabs::handle_tabs_close(&st, &p).await }),
    );
    let b = reg(
        b,
        s,
        CapSpec {
            name: BROWSER_TABS_CLOSE_OTHERS,
            desc: "Close all other tabs in the same window.",
            sig: "browser.tabs.close_others(tab_id: integer, dry_run?: boolean): object",
            schema: tab_dry_schema(),
            ann: destructive(),
        },
        |st, p| Box::pin(async move { tabs::handle_tabs_close_others(&st, &p).await }),
    );
    let b = reg(
        b,
        s,
        CapSpec {
            name: BROWSER_TABS_CLOSE_TO_RIGHT,
            desc: "Close all tabs positioned to the right of the tab.",
            sig: "browser.tabs.close_to_right(tab_id: integer, dry_run?: boolean): object",
            schema: tab_dry_schema(),
            ann: destructive(),
        },
        |st, p| Box::pin(async move { tabs::handle_tabs_close_to_right(&st, &p).await }),
    );
    reg(
        b,
        s,
        CapSpec {
            name: BROWSER_TABS_ACTIVATE,
            desc: "Switch focus to a specified tab.",
            sig: "browser.tabs.activate(tab_id: integer, dry_run?: boolean): object",
            schema: tab_dry_schema(),
            ann: mutating(),
        },
        |st, p| Box::pin(async move { tabs::handle_tabs_activate(&st, &p).await }),
    )
}

fn register_tabs_b<A: EngineAdapter + 'static>(
    b: InProcessProviderBuilder,
    s: &Arc<BrowserServerState<A>>,
) -> InProcessProviderBuilder {
    let b = reg(
        b,
        s,
        CapSpec {
            name: BROWSER_TABS_LIST,
            desc: "List open tabs with identifiers, titles, and URLs.",
            sig: "browser.tabs.list(window_id?: string): object",
            schema: obj_schema(json!({ "window_id": { "type": "string" } }), &[]),
            ann: read_only(),
        },
        |st, p| Box::pin(async move { tabs::handle_tabs_list(&st, &p).await }),
    );
    let b = reg(
        b,
        s,
        CapSpec {
            name: BROWSER_TABS_DUPLICATE,
            desc: "Duplicate an existing tab and its current URL.",
            sig: "browser.tabs.duplicate(tab_id: integer, dry_run?: boolean): object",
            schema: tab_dry_schema(),
            ann: mutating(),
        },
        |st, p| Box::pin(async move { tabs::handle_tabs_duplicate(&st, &p).await }),
    );
    let b = reg(
        b,
        s,
        CapSpec {
            name: BROWSER_TABS_PIN,
            desc: "Pin a tab to the pinned section of its tab strip.",
            sig: "browser.tabs.pin(tab_id: integer, dry_run?: boolean): object",
            schema: tab_dry_schema(),
            ann: mutating(),
        },
        |st, p| Box::pin(async move { tabs::handle_tabs_pin(&st, &p).await }),
    );
    let b = reg(
        b,
        s,
        CapSpec {
            name: BROWSER_TABS_UNPIN,
            desc: "Unpin a previously pinned tab.",
            sig: "browser.tabs.unpin(tab_id: integer, dry_run?: boolean): object",
            schema: tab_dry_schema(),
            ann: mutating(),
        },
        |st, p| Box::pin(async move { tabs::handle_tabs_unpin(&st, &p).await }),
    );
    reg(
        b,
        s,
        CapSpec {
            name: BROWSER_TABS_MUTE,
            desc: "Mute audio playback originating from a tab.",
            sig: "browser.tabs.mute(tab_id: integer, dry_run?: boolean): object",
            schema: tab_dry_schema(),
            ann: mutating(),
        },
        |st, p| Box::pin(async move { tabs::handle_tabs_mute(&st, &p).await }),
    )
}

fn register_tabs_c<A: EngineAdapter + 'static>(
    b: InProcessProviderBuilder,
    s: &Arc<BrowserServerState<A>>,
) -> InProcessProviderBuilder {
    let b = reg(
        b,
        s,
        CapSpec {
            name: BROWSER_TABS_UNMUTE,
            desc: "Restore audio playback for a muted tab.",
            sig: "browser.tabs.unmute(tab_id: integer, dry_run?: boolean): object",
            schema: tab_dry_schema(),
            ann: mutating(),
        },
        |st, p| Box::pin(async move { tabs::handle_tabs_unmute(&st, &p).await }),
    );
    let b = reg(
        b,
        s,
        CapSpec {
            name: BROWSER_TABS_MOVE,
            desc: "Move a tab to another window or position index.",
            sig: "browser.tabs.move(tab_id: integer, window_id?: string, index?: integer, dry_run?: boolean): object",
            schema: obj_schema(
                json!({
                    "tab_id": { "type": "integer" },
                    "window_id": { "type": "string" },
                    "index": { "type": "integer" },
                    "dry_run": { "type": "boolean" },
                }),
                &["tab_id"],
            ),
            ann: mutating(),
        },
        |st, p| Box::pin(async move { tabs::handle_tabs_move(&st, &p).await }),
    );
    let b = reg(
        b,
        s,
        CapSpec {
            name: BROWSER_TABS_REORDER,
            desc: "Change a tab index within its current tab strip.",
            sig: "browser.tabs.reorder(tab_id: integer, index: integer, dry_run?: boolean): object",
            schema: obj_schema(
                json!({
                    "tab_id": { "type": "integer" },
                    "index": { "type": "integer" },
                    "dry_run": { "type": "boolean" },
                }),
                &["tab_id", "index"],
            ),
            ann: mutating(),
        },
        |st, p| Box::pin(async move { tabs::handle_tabs_reorder(&st, &p).await }),
    );
    let b = reg(
        b,
        s,
        CapSpec {
            name: BROWSER_TABS_RESTORE,
            desc: "Reopen the most recently closed tab.",
            sig: "browser.tabs.restore(dry_run?: boolean): object",
            schema: obj_schema(json!({ "dry_run": { "type": "boolean" } }), &[]),
            ann: mutating(),
        },
        |st, p| Box::pin(async move { tabs_extra::handle_tabs_restore(&st, &p).await }),
    );
    reg(
        b,
        s,
        CapSpec {
            name: BROWSER_TABS_DISCARD,
            desc: "Discard a tab memory state while keeping it open.",
            sig: "browser.tabs.discard(tab_id: integer, dry_run?: boolean): object",
            schema: tab_dry_schema(),
            ann: mutating(),
        },
        |st, p| Box::pin(async move { tabs_extra::handle_tabs_discard(&st, &p).await }),
    )
}

fn register_tabs_d<A: EngineAdapter + 'static>(
    b: InProcessProviderBuilder,
    s: &Arc<BrowserServerState<A>>,
) -> InProcessProviderBuilder {
    let b = reg(
        b,
        s,
        CapSpec {
            name: BROWSER_TABS_FIND_IN_TAB,
            desc: "Search for matching text within a tab metadata.",
            sig: "browser.tabs.find_in_tab(tab_id: integer, query: string): object",
            schema: obj_schema(
                json!({ "tab_id": { "type": "integer" }, "query": { "type": "string" } }),
                &["tab_id", "query"],
            ),
            ann: read_only(),
        },
        |st, p| Box::pin(async move { tabs_extra::handle_tabs_find_in_tab(&st, &p).await }),
    );
    let b = reg(
        b,
        s,
        CapSpec {
            name: BROWSER_TABS_SEARCH_ALL_WINDOWS,
            desc: "Search open tabs across all windows by title or URL.",
            sig: "browser.tabs.search_all_windows(query: string): object",
            schema: obj_schema(json!({ "query": { "type": "string" } }), &["query"]),
            ann: read_only(),
        },
        |st, p| Box::pin(async move { tabs_extra::handle_tabs_search_all_windows(&st, &p).await }),
    );
    let b = reg(
        b,
        s,
        CapSpec {
            name: BROWSER_TABS_WAKE_RELOAD,
            desc: "Wake a discarded tab and reload its state.",
            sig: "browser.tabs.wake_reload(tab_id: integer, dry_run?: boolean): object",
            schema: tab_dry_schema(),
            ann: mutating(),
        },
        |st, p| Box::pin(async move { tabs_extra::handle_tabs_wake_reload(&st, &p).await }),
    );
    let b = reg(
        b,
        s,
        CapSpec {
            name: BROWSER_TABS_LIST_AUDIBLE,
            desc: "List tabs currently playing or emitting audio.",
            sig: "browser.tabs.list_audible(): object",
            schema: obj_schema(json!({}), &[]),
            ann: read_only(),
        },
        |st, p| Box::pin(async move { tabs_extra::handle_tabs_list_audible(&st, &p).await }),
    );
    reg(
        b,
        s,
        CapSpec {
            name: BROWSER_TABS_RECENTLY_CLOSED_LIST,
            desc: "List recently closed tabs available for restoration.",
            sig: "browser.tabs.recently_closed_list(): object",
            schema: obj_schema(json!({}), &[]),
            ann: read_only(),
        },
        |st, p| {
            Box::pin(async move { tabs_extra::handle_tabs_recently_closed_list(&st, &p).await })
        },
    )
}

fn register_tabs_e<A: EngineAdapter + 'static>(
    b: InProcessProviderBuilder,
    s: &Arc<BrowserServerState<A>>,
) -> InProcessProviderBuilder {
    let b = reg(
        b,
        s,
        CapSpec {
            name: BROWSER_TABS_ZOOM_GET,
            desc: "Get the current zoom level percentage for a tab.",
            sig: "browser.tabs.zoom_get(tab_id: integer): object",
            schema: obj_schema(json!({ "tab_id": { "type": "integer" } }), &["tab_id"]),
            ann: read_only(),
        },
        |st, p| Box::pin(async move { tabs_extra::handle_tabs_zoom_get(&st, &p).await }),
    );
    let b = reg(
        b,
        s,
        CapSpec {
            name: BROWSER_TABS_ZOOM_SET,
            desc: "Set the zoom level percentage for a tab.",
            sig: "browser.tabs.zoom_set(tab_id: integer, zoom_pct: integer, dry_run?: boolean): object",
            schema: obj_schema(
                json!({
                    "tab_id": { "type": "integer" },
                    "zoom_pct": { "type": "integer" },
                    "dry_run": { "type": "boolean" },
                }),
                &["tab_id", "zoom_pct"],
            ),
            ann: mutating(),
        },
        |st, p| Box::pin(async move { tabs_extra::handle_tabs_zoom_set(&st, &p).await }),
    );
    let b = reg(
        b,
        s,
        CapSpec {
            name: BROWSER_TABS_ZOOM_RESET,
            desc: "Reset a tab zoom level to 100 percent.",
            sig: "browser.tabs.zoom_reset(tab_id: integer, dry_run?: boolean): object",
            schema: tab_dry_schema(),
            ann: mutating(),
        },
        |st, p| Box::pin(async move { tabs_extra::handle_tabs_zoom_reset(&st, &p).await }),
    );
    let b = reg(
        b,
        s,
        CapSpec {
            name: BROWSER_TABS_DETACH_TO_WINDOW,
            desc: "Detach a tab into a new browser window.",
            sig: "browser.tabs.detach_to_window(tab_id: integer, dry_run?: boolean): object",
            schema: tab_dry_schema(),
            ann: mutating(),
        },
        |st, p| Box::pin(async move { tabs_extra::handle_tabs_detach_to_window(&st, &p).await }),
    );
    reg(
        b,
        s,
        CapSpec {
            name: BROWSER_TABS_MOVE_TO_WINDOW,
            desc: "Move a tab into another existing browser window.",
            sig: "browser.tabs.move_to_window(tab_id: integer, window_id: string, dry_run?: boolean): object",
            schema: obj_schema(
                json!({
                    "tab_id": { "type": "integer" },
                    "window_id": { "type": "string" },
                    "dry_run": { "type": "boolean" },
                }),
                &["tab_id", "window_id"],
            ),
            ann: mutating(),
        },
        |st, p| Box::pin(async move { tabs_extra::handle_tabs_move_to_window(&st, &p).await }),
    )
}
