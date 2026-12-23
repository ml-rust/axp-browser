//! Schema registration for all 44 Wave 1 daily-driver `browser.*` capabilities.

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use axp_browser_proto::{
    BROWSER_BOOKMARKS_ADD, BROWSER_BOOKMARKS_EDIT, BROWSER_BOOKMARKS_EXPORT,
    BROWSER_BOOKMARKS_FOLDER_CREATE, BROWSER_BOOKMARKS_FOLDER_REMOVE, BROWSER_BOOKMARKS_IMPORT,
    BROWSER_BOOKMARKS_LIST, BROWSER_BOOKMARKS_MOVE, BROWSER_BOOKMARKS_REMOVE,
    BROWSER_BOOKMARKS_SEARCH, BROWSER_HISTORY_CLEAR, BROWSER_HISTORY_DELETE_ENTRY,
    BROWSER_HISTORY_LIST, BROWSER_HISTORY_RESTORE, BROWSER_HISTORY_REVISIT, BROWSER_HISTORY_SEARCH,
};
use axp_core::{Error as AxpError, InProcessOutput, InProcessProviderBuilder};
use axp_proto::CapabilityAnnotations;
use serde_json::{Value, json};

use crate::adapter::EngineAdapter;
use crate::server::provider::daily::{bookmarks, history};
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
        json!({
            "type": "object",
            "properties": properties,
            "additionalProperties": false
        })
    } else {
        json!({
            "type": "object",
            "properties": properties,
            "required": required,
            "additionalProperties": false
        })
    }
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

/// Register all 44 Wave 1 daily-driver `browser.*` capabilities on `builder`.
pub(crate) fn register_daily_wave1_capabilities<A: EngineAdapter + 'static>(
    builder: InProcessProviderBuilder,
    state: Arc<BrowserServerState<A>>,
) -> InProcessProviderBuilder {
    let builder = register_bookmarks_crud(builder, &state);
    let builder = register_bookmarks_ops(builder, &state);
    let builder = register_history(builder, &state);
    super::schemas_part2::register_daily_wave1_part2(builder, state)
}

fn register_bookmarks_crud<A: EngineAdapter + 'static>(
    b: InProcessProviderBuilder,
    s: &Arc<BrowserServerState<A>>,
) -> InProcessProviderBuilder {
    let b = reg(
        b,
        s,
        CapSpec {
            name: BROWSER_BOOKMARKS_LIST,
            desc: "List stored bookmarks and bookmark folders.",
            sig: "browser.bookmarks.list(folder_id?: string): object",
            schema: obj_schema(json!({ "folder_id": { "type": "string" } }), &[]),
            ann: read_only(),
        },
        |st, p| Box::pin(async move { bookmarks::handle_bookmarks_list(&st, &p).await }),
    );
    let b = reg(
        b,
        s,
        CapSpec {
            name: BROWSER_BOOKMARKS_SEARCH,
            desc: "Search bookmarks by title or URL substring.",
            sig: "browser.bookmarks.search(query: string): object",
            schema: obj_schema(json!({ "query": { "type": "string" } }), &["query"]),
            ann: read_only(),
        },
        |st, p| Box::pin(async move { bookmarks::handle_bookmarks_search(&st, &p).await }),
    );
    let b = reg(
        b,
        s,
        CapSpec {
            name: BROWSER_BOOKMARKS_ADD,
            desc: "Add a new bookmark to the browser store.",
            sig: "browser.bookmarks.add(title: string, url: string, folder_id?: string, order?: integer, dry_run?: boolean): object",
            schema: obj_schema(
                json!({
                    "title": { "type": "string" }, "url": { "type": "string" },
                    "folder_id": { "type": "string" }, "order": { "type": "integer" },
                    "dry_run": { "type": "boolean" }
                }),
                &["title", "url"],
            ),
            ann: mutating(),
        },
        |st, p| Box::pin(async move { bookmarks::handle_bookmarks_add(&st, &p).await }),
    );
    let b = reg(
        b,
        s,
        CapSpec {
            name: BROWSER_BOOKMARKS_EDIT,
            desc: "Edit an existing bookmark title, URL, or order.",
            sig: "browser.bookmarks.edit(id: string, title?: string, url?: string, order?: integer, dry_run?: boolean): object",
            schema: obj_schema(
                json!({
                    "id": { "type": "string" }, "title": { "type": "string" },
                    "url": { "type": "string" }, "order": { "type": "integer" },
                    "dry_run": { "type": "boolean" }
                }),
                &["id"],
            ),
            ann: mutating(),
        },
        |st, p| Box::pin(async move { bookmarks::handle_bookmarks_edit(&st, &p).await }),
    );
    reg(
        b,
        s,
        CapSpec {
            name: BROWSER_BOOKMARKS_MOVE,
            desc: "Move a bookmark to another folder or order.",
            sig: "browser.bookmarks.move(id: string, folder_id?: string, order?: integer, dry_run?: boolean): object",
            schema: obj_schema(
                json!({
                    "id": { "type": "string" }, "folder_id": { "type": "string" },
                    "order": { "type": "integer" }, "dry_run": { "type": "boolean" }
                }),
                &["id"],
            ),
            ann: mutating(),
        },
        |st, p| Box::pin(async move { bookmarks::handle_bookmarks_move(&st, &p).await }),
    )
}

fn register_bookmarks_ops<A: EngineAdapter + 'static>(
    b: InProcessProviderBuilder,
    s: &Arc<BrowserServerState<A>>,
) -> InProcessProviderBuilder {
    let b = reg(
        b,
        s,
        CapSpec {
            name: BROWSER_BOOKMARKS_REMOVE,
            desc: "Remove a bookmark from the browser store.",
            sig: "browser.bookmarks.remove(id: string, dry_run?: boolean): object",
            schema: obj_schema(
                json!({ "id": { "type": "string" }, "dry_run": { "type": "boolean" } }),
                &["id"],
            ),
            ann: destructive(),
        },
        |st, p| Box::pin(async move { bookmarks::handle_bookmarks_remove(&st, &p).await }),
    );
    let b = reg(
        b,
        s,
        CapSpec {
            name: BROWSER_BOOKMARKS_FOLDER_CREATE,
            desc: "Create a new bookmark folder.",
            sig: "browser.bookmarks.folder_create(name: string, parent_id?: string, order?: integer, dry_run?: boolean): object",
            schema: obj_schema(
                json!({
                    "name": { "type": "string" }, "parent_id": { "type": "string" },
                    "order": { "type": "integer" }, "dry_run": { "type": "boolean" }
                }),
                &["name"],
            ),
            ann: mutating(),
        },
        |st, p| Box::pin(async move { bookmarks::handle_bookmarks_folder_create(&st, &p).await }),
    );
    let b = reg(
        b,
        s,
        CapSpec {
            name: BROWSER_BOOKMARKS_FOLDER_REMOVE,
            desc: "Remove a bookmark folder by id.",
            sig: "browser.bookmarks.folder_remove(id: string, dry_run?: boolean): object",
            schema: obj_schema(
                json!({ "id": { "type": "string" }, "dry_run": { "type": "boolean" } }),
                &["id"],
            ),
            ann: destructive(),
        },
        |st, p| Box::pin(async move { bookmarks::handle_bookmarks_folder_remove(&st, &p).await }),
    );
    let b = reg(
        b,
        s,
        CapSpec {
            name: BROWSER_BOOKMARKS_IMPORT,
            desc: "Import bookmark folders and bookmarks atomically.",
            sig: "browser.bookmarks.import(folders?: array, bookmarks?: array, dry_run?: boolean): object",
            schema: obj_schema(
                json!({
                    "folders": { "type": "array" }, "bookmarks": { "type": "array" },
                    "dry_run": { "type": "boolean" }
                }),
                &[],
            ),
            ann: mutating(),
        },
        |st, p| Box::pin(async move { bookmarks::handle_bookmarks_import(&st, &p).await }),
    );
    reg(
        b,
        s,
        CapSpec {
            name: BROWSER_BOOKMARKS_EXPORT,
            desc: "Export all bookmark folders and bookmarks.",
            sig: "browser.bookmarks.export(): object",
            schema: obj_schema(json!({}), &[]),
            ann: read_only(),
        },
        |st, p| Box::pin(async move { bookmarks::handle_bookmarks_export(&st, &p).await }),
    )
}

fn register_history<A: EngineAdapter + 'static>(
    b: InProcessProviderBuilder,
    s: &Arc<BrowserServerState<A>>,
) -> InProcessProviderBuilder {
    let b = reg(
        b,
        s,
        CapSpec {
            name: BROWSER_HISTORY_SEARCH,
            desc: "Search browsing history by title or URL.",
            sig: "browser.history.search(query: string, limit?: integer): object",
            schema: obj_schema(
                json!({ "query": { "type": "string" }, "limit": { "type": "integer" } }),
                &["query"],
            ),
            ann: read_only(),
        },
        |st, p| Box::pin(async move { history::handle_history_search(&st, &p).await }),
    );
    let b = reg(
        b,
        s,
        CapSpec {
            name: BROWSER_HISTORY_LIST,
            desc: "List recent browsing history entries.",
            sig: "browser.history.list(limit?: integer): object",
            schema: obj_schema(json!({ "limit": { "type": "integer" } }), &[]),
            ann: read_only(),
        },
        |st, p| Box::pin(async move { history::handle_history_list(&st, &p).await }),
    );
    let b = reg(
        b,
        s,
        CapSpec {
            name: BROWSER_HISTORY_REVISIT,
            desc: "Revisit a history entry and bump visit count.",
            sig: "browser.history.revisit(id: integer, dry_run?: boolean): object",
            schema: obj_schema(
                json!({ "id": { "type": "integer" }, "dry_run": { "type": "boolean" } }),
                &["id"],
            ),
            ann: mutating(),
        },
        |st, p| Box::pin(async move { history::handle_history_revisit(&st, &p).await }),
    );
    let b = reg(
        b,
        s,
        CapSpec {
            name: BROWSER_HISTORY_RESTORE,
            desc: "Restore the most recently closed history entry.",
            sig: "browser.history.restore(dry_run?: boolean): object",
            schema: obj_schema(json!({ "dry_run": { "type": "boolean" } }), &[]),
            ann: mutating(),
        },
        |st, p| Box::pin(async move { history::handle_history_restore(&st, &p).await }),
    );
    let b = reg(
        b,
        s,
        CapSpec {
            name: BROWSER_HISTORY_DELETE_ENTRY,
            desc: "Delete a single browsing history entry.",
            sig: "browser.history.delete_entry(id: integer, dry_run?: boolean): object",
            schema: obj_schema(
                json!({ "id": { "type": "integer" }, "dry_run": { "type": "boolean" } }),
                &["id"],
            ),
            ann: destructive(),
        },
        |st, p| Box::pin(async move { history::handle_history_delete_entry(&st, &p).await }),
    );
    reg(
        b,
        s,
        CapSpec {
            name: BROWSER_HISTORY_CLEAR,
            desc: "Clear all browsing history entries.",
            sig: "browser.history.clear(dry_run?: boolean): object",
            schema: obj_schema(json!({ "dry_run": { "type": "boolean" } }), &[]),
            ann: destructive(),
        },
        |st, p| Box::pin(async move { history::handle_history_clear(&st, &p).await }),
    )
}
