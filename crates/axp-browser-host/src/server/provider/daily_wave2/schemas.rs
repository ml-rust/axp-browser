//! Schema registration for Wave 2a daily-driver `browser.downloads.*` capabilities.

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use axp_browser_proto::{
    BROWSER_DOWNLOADS_CANCEL, BROWSER_DOWNLOADS_CLEAR_COMPLETED,
    BROWSER_DOWNLOADS_DIRECTORY_PICKER_OPEN, BROWSER_DOWNLOADS_DISCARD_DANGEROUS,
    BROWSER_DOWNLOADS_DRAG_FILE_UPLOAD, BROWSER_DOWNLOADS_FILE_PICKER_OPEN,
    BROWSER_DOWNLOADS_INSPECT, BROWSER_DOWNLOADS_KEEP_DANGEROUS, BROWSER_DOWNLOADS_LIST,
    BROWSER_DOWNLOADS_LOCATE, BROWSER_DOWNLOADS_OPEN_DOWNLOADED_FILE, BROWSER_DOWNLOADS_PAUSE,
    BROWSER_DOWNLOADS_REMOVE_ENTRY, BROWSER_DOWNLOADS_RESUME, BROWSER_DOWNLOADS_RETRY,
    BROWSER_DOWNLOADS_SAVE_FILE_PICKER_OPEN, BROWSER_DOWNLOADS_SET_DEFAULT_DIR,
    BROWSER_DOWNLOADS_START,
};
use axp_core::{Error as AxpError, InProcessOutput, InProcessProviderBuilder};
use axp_proto::CapabilityAnnotations;
use serde_json::{Value, json};

use crate::adapter::EngineAdapter;
use crate::server::provider::daily_wave2::{downloads, downloads_pickers};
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

/// Register all 44 Wave 2a daily-driver `browser.*` capabilities on `builder`.
pub(crate) fn register_daily_wave2a_capabilities<A: EngineAdapter + 'static>(
    builder: InProcessProviderBuilder,
    state: Arc<BrowserServerState<A>>,
) -> InProcessProviderBuilder {
    let builder = register_downloads_a(builder, &state);
    let builder = register_downloads_b(builder, &state);
    let builder = register_downloads_c(builder, &state);
    let builder = register_downloads_d(builder, &state);
    super::schemas_part2::register_daily_wave2a_part2(builder, state)
}

fn id_dry_schema() -> Value {
    obj_schema(
        json!({ "id": { "type": "string" }, "dry_run": { "type": "boolean" } }),
        &["id"],
    )
}

fn register_downloads_a<A: EngineAdapter + 'static>(
    b: InProcessProviderBuilder,
    s: &Arc<BrowserServerState<A>>,
) -> InProcessProviderBuilder {
    let b = reg(
        b,
        s,
        CapSpec {
            name: BROWSER_DOWNLOADS_LIST,
            desc: "List active, paused, completed, and failed downloads.",
            sig: "browser.downloads.list(status?: string): object",
            schema: obj_schema(json!({ "status": { "type": "string" } }), &[]),
            ann: read_only(),
        },
        |st, p| Box::pin(async move { downloads::handle_downloads_list(&st, &p).await }),
    );
    let b = reg(
        b,
        s,
        CapSpec {
            name: BROWSER_DOWNLOADS_START,
            desc: "Start a new download record.",
            sig: "browser.downloads.start(url: string, filename?: string, save_path?: string, dry_run?: boolean): object",
            schema: obj_schema(
                json!({
                    "url": { "type": "string" }, "filename": { "type": "string" },
                    "save_path": { "type": "string" }, "mime_type": { "type": "string" },
                    "referrer": { "type": "string" }, "total_bytes": { "type": "integer" },
                    "dangerous": { "type": "boolean" }, "dry_run": { "type": "boolean" }
                }),
                &["url"],
            ),
            ann: mutating(),
        },
        |st, p| Box::pin(async move { downloads::handle_downloads_start(&st, &p).await }),
    );
    let b = reg(
        b,
        s,
        CapSpec {
            name: BROWSER_DOWNLOADS_PAUSE,
            desc: "Pause an in-progress download.",
            sig: "browser.downloads.pause(id: string, dry_run?: boolean): object",
            schema: id_dry_schema(),
            ann: mutating(),
        },
        |st, p| Box::pin(async move { downloads::handle_downloads_pause(&st, &p).await }),
    );
    reg(
        b,
        s,
        CapSpec {
            name: BROWSER_DOWNLOADS_RESUME,
            desc: "Resume a paused download.",
            sig: "browser.downloads.resume(id: string, dry_run?: boolean): object",
            schema: id_dry_schema(),
            ann: mutating(),
        },
        |st, p| Box::pin(async move { downloads::handle_downloads_resume(&st, &p).await }),
    )
}

fn register_downloads_b<A: EngineAdapter + 'static>(
    b: InProcessProviderBuilder,
    s: &Arc<BrowserServerState<A>>,
) -> InProcessProviderBuilder {
    let b = reg(
        b,
        s,
        CapSpec {
            name: BROWSER_DOWNLOADS_CANCEL,
            desc: "Cancel an active or paused download.",
            sig: "browser.downloads.cancel(id: string, dry_run?: boolean): object",
            schema: id_dry_schema(),
            ann: mutating(),
        },
        |st, p| Box::pin(async move { downloads::handle_downloads_cancel(&st, &p).await }),
    );
    let b = reg(
        b,
        s,
        CapSpec {
            name: BROWSER_DOWNLOADS_RETRY,
            desc: "Retry a failed or canceled download.",
            sig: "browser.downloads.retry(id: string, dry_run?: boolean): object",
            schema: id_dry_schema(),
            ann: mutating(),
        },
        |st, p| Box::pin(async move { downloads::handle_downloads_retry(&st, &p).await }),
    );
    let b = reg(
        b,
        s,
        CapSpec {
            name: BROWSER_DOWNLOADS_LOCATE,
            desc: "Reveal a downloaded file's path on disk.",
            sig: "browser.downloads.locate(id: string): object",
            schema: obj_schema(json!({ "id": { "type": "string" } }), &["id"]),
            ann: read_only(),
        },
        |st, p| Box::pin(async move { downloads::handle_downloads_locate(&st, &p).await }),
    );
    let b = reg(
        b,
        s,
        CapSpec {
            name: BROWSER_DOWNLOADS_INSPECT,
            desc: "Inspect full metadata for a download entry.",
            sig: "browser.downloads.inspect(id: string): object",
            schema: obj_schema(json!({ "id": { "type": "string" } }), &["id"]),
            ann: read_only(),
        },
        |st, p| Box::pin(async move { downloads::handle_downloads_inspect(&st, &p).await }),
    );
    let b = reg(
        b,
        s,
        CapSpec {
            name: BROWSER_DOWNLOADS_REMOVE_ENTRY,
            desc: "Remove an entry from the downloads list.",
            sig: "browser.downloads.remove_entry(id: string, dry_run?: boolean): object",
            schema: id_dry_schema(),
            ann: destructive(),
        },
        |st, p| Box::pin(async move { downloads::handle_downloads_remove_entry(&st, &p).await }),
    );
    reg(
        b,
        s,
        CapSpec {
            name: BROWSER_DOWNLOADS_CLEAR_COMPLETED,
            desc: "Clear all completed download entries.",
            sig: "browser.downloads.clear_completed(dry_run?: boolean): object",
            schema: obj_schema(json!({ "dry_run": { "type": "boolean" } }), &[]),
            ann: destructive(),
        },
        |st, p| Box::pin(async move { downloads::handle_downloads_clear_completed(&st, &p).await }),
    )
}

fn register_downloads_c<A: EngineAdapter + 'static>(
    b: InProcessProviderBuilder,
    s: &Arc<BrowserServerState<A>>,
) -> InProcessProviderBuilder {
    let b = reg(
        b,
        s,
        CapSpec {
            name: BROWSER_DOWNLOADS_FILE_PICKER_OPEN,
            desc: "Open a file picker dialog descriptor.",
            sig: "browser.downloads.file_picker_open(multiple?: boolean, accept?: string[], dry_run?: boolean): object",
            schema: obj_schema(
                json!({
                    "multiple": { "type": "boolean" },
                    "accept": { "type": "array", "items": { "type": "string" } },
                    "selected_paths": { "type": "array", "items": { "type": "string" } },
                    "dry_run": { "type": "boolean" }
                }),
                &[],
            ),
            ann: mutating(),
        },
        |st, p| Box::pin(async move { downloads_pickers::handle_file_picker_open(&st, &p).await }),
    );
    let b = reg(
        b,
        s,
        CapSpec {
            name: BROWSER_DOWNLOADS_DIRECTORY_PICKER_OPEN,
            desc: "Open a directory picker dialog descriptor.",
            sig: "browser.downloads.directory_picker_open(start_in?: string, dry_run?: boolean): object",
            schema: obj_schema(
                json!({ "start_in": { "type": "string" }, "selected_dir": { "type": "string" }, "dry_run": { "type": "boolean" } }),
                &[],
            ),
            ann: mutating(),
        },
        |st, p| {
            Box::pin(async move { downloads_pickers::handle_directory_picker_open(&st, &p).await })
        },
    );
    let b = reg(
        b,
        s,
        CapSpec {
            name: BROWSER_DOWNLOADS_SAVE_FILE_PICKER_OPEN,
            desc: "Open a save-file picker dialog descriptor.",
            sig: "browser.downloads.save_file_picker_open(suggested_name?: string, dry_run?: boolean): object",
            schema: obj_schema(
                json!({
                    "suggested_name": { "type": "string" }, "save_path": { "type": "string" },
                    "accept": { "type": "array", "items": { "type": "string" } }, "dry_run": { "type": "boolean" }
                }),
                &[],
            ),
            ann: mutating(),
        },
        |st, p| {
            Box::pin(async move { downloads_pickers::handle_save_file_picker_open(&st, &p).await })
        },
    );
    reg(
        b,
        s,
        CapSpec {
            name: BROWSER_DOWNLOADS_DRAG_FILE_UPLOAD,
            desc: "Stage local files for drag-and-drop upload.",
            sig: "browser.downloads.drag_file_upload(paths: string[], target?: string, dry_run?: boolean): object",
            schema: obj_schema(
                json!({
                    "paths": { "type": "array", "items": { "type": "string" } },
                    "target": { "type": "string" }, "dry_run": { "type": "boolean" }
                }),
                &["paths"],
            ),
            ann: mutating(),
        },
        |st, p| Box::pin(async move { downloads_pickers::handle_drag_file_upload(&st, &p).await }),
    )
}

fn register_downloads_d<A: EngineAdapter + 'static>(
    b: InProcessProviderBuilder,
    s: &Arc<BrowserServerState<A>>,
) -> InProcessProviderBuilder {
    let b = reg(
        b,
        s,
        CapSpec {
            name: BROWSER_DOWNLOADS_KEEP_DANGEROUS,
            desc: "Keep a download flagged as dangerous.",
            sig: "browser.downloads.keep_dangerous(id: string, dry_run?: boolean): object",
            schema: id_dry_schema(),
            ann: mutating(),
        },
        |st, p| Box::pin(async move { downloads_pickers::handle_keep_dangerous(&st, &p).await }),
    );
    let b = reg(
        b,
        s,
        CapSpec {
            name: BROWSER_DOWNLOADS_DISCARD_DANGEROUS,
            desc: "Discard a download flagged as dangerous.",
            sig: "browser.downloads.discard_dangerous(id: string, dry_run?: boolean): object",
            schema: id_dry_schema(),
            ann: destructive(),
        },
        |st, p| Box::pin(async move { downloads_pickers::handle_discard_dangerous(&st, &p).await }),
    );
    let b = reg(
        b,
        s,
        CapSpec {
            name: BROWSER_DOWNLOADS_OPEN_DOWNLOADED_FILE,
            desc: "Open a downloaded file with its handler.",
            sig: "browser.downloads.open_downloaded_file(id: string, dry_run?: boolean): object",
            schema: id_dry_schema(),
            ann: mutating(),
        },
        |st, p| {
            Box::pin(async move { downloads_pickers::handle_open_downloaded_file(&st, &p).await })
        },
    );
    reg(
        b,
        s,
        CapSpec {
            name: BROWSER_DOWNLOADS_SET_DEFAULT_DIR,
            desc: "Set the default download directory.",
            sig: "browser.downloads.set_default_dir(dir: string, dry_run?: boolean): object",
            schema: obj_schema(
                json!({ "dir": { "type": "string" }, "dry_run": { "type": "boolean" } }),
                &["dir"],
            ),
            ann: mutating(),
        },
        |st, p| Box::pin(async move { downloads_pickers::handle_set_default_dir(&st, &p).await }),
    )
}
