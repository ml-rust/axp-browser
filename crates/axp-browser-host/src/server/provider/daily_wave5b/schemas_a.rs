//! Schema registration for Wave 5b `browser.capture.*` (10), `browser.pdf.*` (9),
//! and `browser.printing.*` (4) capabilities (23 ops total).

use std::sync::Arc;

use axp_browser_proto::{
    BROWSER_CAPTURE_RECORDING_EXPORT, BROWSER_CAPTURE_RECORDING_PAUSE,
    BROWSER_CAPTURE_RECORDING_RESUME, BROWSER_CAPTURE_RECORDING_START,
    BROWSER_CAPTURE_RECORDING_STOP, BROWSER_CAPTURE_SCREENSHOT_CHROME,
    BROWSER_CAPTURE_SCREENSHOT_ELEMENT, BROWSER_CAPTURE_SCREENSHOT_FULL_PAGE,
    BROWSER_CAPTURE_SCREENSHOT_REGION, BROWSER_CAPTURE_SCREENSHOT_VIEWPORT, BROWSER_PDF_ANNOTATE,
    BROWSER_PDF_EXPORT, BROWSER_PDF_FILL_FORM, BROWSER_PDF_INFO, BROWSER_PDF_NAVIGATE_PAGE,
    BROWSER_PDF_OPEN, BROWSER_PDF_ROTATE, BROWSER_PDF_SEARCH, BROWSER_PDF_ZOOM,
    BROWSER_PRINTING_CONFIGURE, BROWSER_PRINTING_PREVIEW, BROWSER_PRINTING_PRINT,
    BROWSER_PRINTING_SAVE_PDF,
};
use axp_core::{InProcessOutput, InProcessProviderBuilder};
use axp_proto::CapabilityAnnotations;
use serde_json::{Value, json};

use crate::adapter::EngineAdapter;
use crate::server::provider::daily_wave5b::{capture_print, pdf};
use crate::server::state::BrowserServerState;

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

fn obj_schema(properties: Value, required: &[&str]) -> Value {
    json!({
        "type": "object",
        "properties": properties,
        "required": required,
        "additionalProperties": false,
    })
}

fn reg_cp<A: EngineAdapter + 'static>(
    builder: InProcessProviderBuilder,
    state: &Arc<BrowserServerState<A>>,
    spec: CapSpec,
) -> InProcessProviderBuilder {
    let st = Arc::clone(state);
    let name = spec.name;
    builder.capability_with_meta(
        name,
        spec.desc,
        spec.sig,
        spec.schema,
        None,
        Some(spec.ann),
        move |params, _ctx| {
            let st = Arc::clone(&st);
            let params = params.clone();
            Box::pin(async move {
                let res = capture_print::dispatch_capture_print(&st, name, &params)
                    .await
                    .unwrap_or_else(|| {
                        Err(axp_core::Error::ExecutionFailed {
                            reason: format!("unhandled capability: {name}"),
                        })
                    });
                res.and_then(|v| InProcessOutput::json(&v))
            })
        },
    )
}

fn reg_pdf<A: EngineAdapter + 'static>(
    builder: InProcessProviderBuilder,
    state: &Arc<BrowserServerState<A>>,
    spec: CapSpec,
) -> InProcessProviderBuilder {
    let st = Arc::clone(state);
    let name = spec.name;
    builder.capability_with_meta(
        name,
        spec.desc,
        spec.sig,
        spec.schema,
        None,
        Some(spec.ann),
        move |params, _ctx| {
            let st = Arc::clone(&st);
            let params = params.clone();
            Box::pin(async move {
                let res = pdf::dispatch_pdf(&st, name, &params)
                    .await
                    .unwrap_or_else(|| {
                        Err(axp_core::Error::ExecutionFailed {
                            reason: format!("unhandled capability: {name}"),
                        })
                    });
                res.and_then(|v| InProcessOutput::json(&v))
            })
        },
    )
}

/// Register all 23 `browser.capture.*` (10), `browser.pdf.*` (9), and `browser.printing.*` (4) caps.
pub(super) fn register_wave5b_schemas_a<A: EngineAdapter + 'static>(
    builder: InProcessProviderBuilder,
    state: &Arc<BrowserServerState<A>>,
) -> InProcessProviderBuilder {
    let b = register_capture_shots_a(builder, state);
    let b = register_capture_shots_b(b, state);
    let b = register_capture_rec_a(b, state);
    let b = register_capture_rec_b(b, state);
    let b = register_pdf_a(b, state);
    let b = register_pdf_b(b, state);
    let b = register_pdf_c(b, state);
    let b = register_printing_a(b, state);
    register_printing_b(b, state)
}

fn register_capture_shots_a<A: EngineAdapter + 'static>(
    b: InProcessProviderBuilder,
    state: &Arc<BrowserServerState<A>>,
) -> InProcessProviderBuilder {
    let b = reg_cp(
        b,
        state,
        CapSpec {
            name: BROWSER_CAPTURE_SCREENSHOT_VIEWPORT,
            desc: "Capture a screenshot artifact of the visible tab viewport.",
            sig: "screenshot_viewport({tab_id?, format?, filename?}) -> {artifact, artifact_uri}",
            schema: obj_schema(
                json!({
                    "tab_id": { "type": ["string", "integer"] },
                    "format": { "type": "string" },
                    "filename": { "type": "string" },
                }),
                &[],
            ),
            ann: read_only(),
        },
    );
    let b = reg_cp(
        b,
        state,
        CapSpec {
            name: BROWSER_CAPTURE_SCREENSHOT_FULL_PAGE,
            desc: "Capture a full-page scrolling screenshot artifact of a tab.",
            sig: "screenshot_full_page({tab_id?, format?, filename?}) -> {artifact, artifact_uri}",
            schema: obj_schema(
                json!({
                    "tab_id": { "type": ["string", "integer"] },
                    "format": { "type": "string" },
                    "filename": { "type": "string" },
                }),
                &[],
            ),
            ann: read_only(),
        },
    );
    reg_cp(
        b,
        state,
        CapSpec {
            name: BROWSER_CAPTURE_SCREENSHOT_ELEMENT,
            desc: "Capture a screenshot artifact of a targeted DOM element.",
            sig: "screenshot_element({tab_id?, selector?, target_ref?, format?, filename?}) -> {artifact}",
            schema: obj_schema(
                json!({
                    "tab_id": { "type": ["string", "integer"] },
                    "selector": { "type": "string" },
                    "target_ref": { "type": "string" },
                    "format": { "type": "string" },
                    "filename": { "type": "string" },
                }),
                &[],
            ),
            ann: read_only(),
        },
    )
}

fn register_capture_shots_b<A: EngineAdapter + 'static>(
    b: InProcessProviderBuilder,
    state: &Arc<BrowserServerState<A>>,
) -> InProcessProviderBuilder {
    let b = reg_cp(
        b,
        state,
        CapSpec {
            name: BROWSER_CAPTURE_SCREENSHOT_REGION,
            desc: "Capture a screenshot artifact of a rectangular viewport region.",
            sig: "screenshot_region({tab_id?, region?, format?, filename?}) -> {artifact, artifact_uri}",
            schema: obj_schema(
                json!({
                    "tab_id": { "type": ["string", "integer"] },
                    "region": { "type": "object" },
                    "format": { "type": "string" },
                    "filename": { "type": "string" },
                }),
                &[],
            ),
            ann: read_only(),
        },
    );
    reg_cp(
        b,
        state,
        CapSpec {
            name: BROWSER_CAPTURE_SCREENSHOT_CHROME,
            desc: "Capture a screenshot artifact including browser chrome UI.",
            sig: "screenshot_chrome({tab_id?, format?, filename?}) -> {artifact, artifact_uri}",
            schema: obj_schema(
                json!({
                    "tab_id": { "type": ["string", "integer"] },
                    "format": { "type": "string" },
                    "filename": { "type": "string" },
                }),
                &[],
            ),
            ann: read_only(),
        },
    )
}

fn register_capture_rec_a<A: EngineAdapter + 'static>(
    b: InProcessProviderBuilder,
    state: &Arc<BrowserServerState<A>>,
) -> InProcessProviderBuilder {
    let b = reg_cp(
        b,
        state,
        CapSpec {
            name: BROWSER_CAPTURE_RECORDING_START,
            desc: "Start a new capture recording session for a tab.",
            sig: "recording_start({id?, tab_id?, frame_count?, dry_run?}) -> {recording}",
            schema: obj_schema(
                json!({
                    "id": { "type": "string" },
                    "tab_id": { "type": ["string", "integer"] },
                    "frame_count": { "type": "integer" },
                    "dry_run": { "type": "boolean" },
                }),
                &[],
            ),
            ann: mutating(),
        },
    );
    let b = reg_cp(
        b,
        state,
        CapSpec {
            name: BROWSER_CAPTURE_RECORDING_PAUSE,
            desc: "Pause an active capture recording session.",
            sig: "recording_pause({id, frame_count?, dry_run?}) -> {recording}",
            schema: obj_schema(
                json!({
                    "id": { "type": "string" },
                    "frame_count": { "type": "integer" },
                    "dry_run": { "type": "boolean" },
                }),
                &["id"],
            ),
            ann: mutating(),
        },
    );
    reg_cp(
        b,
        state,
        CapSpec {
            name: BROWSER_CAPTURE_RECORDING_RESUME,
            desc: "Resume a paused capture recording session.",
            sig: "recording_resume({id, frame_count?, dry_run?}) -> {recording}",
            schema: obj_schema(
                json!({
                    "id": { "type": "string" },
                    "frame_count": { "type": "integer" },
                    "dry_run": { "type": "boolean" },
                }),
                &["id"],
            ),
            ann: mutating(),
        },
    )
}

fn register_capture_rec_b<A: EngineAdapter + 'static>(
    b: InProcessProviderBuilder,
    state: &Arc<BrowserServerState<A>>,
) -> InProcessProviderBuilder {
    let b = reg_cp(
        b,
        state,
        CapSpec {
            name: BROWSER_CAPTURE_RECORDING_STOP,
            desc: "Stop an active or paused capture recording session.",
            sig: "recording_stop({id, frame_count?, dry_run?}) -> {recording}",
            schema: obj_schema(
                json!({
                    "id": { "type": "string" },
                    "frame_count": { "type": "integer" },
                    "dry_run": { "type": "boolean" },
                }),
                &["id"],
            ),
            ann: mutating(),
        },
    );
    reg_cp(
        b,
        state,
        CapSpec {
            name: BROWSER_CAPTURE_RECORDING_EXPORT,
            desc: "Export a capture recording session to an artifact.",
            sig: "recording_export({id, filename?, dry_run?}) -> {recording, artifact, artifact_uri}",
            schema: obj_schema(
                json!({
                    "id": { "type": "string" },
                    "filename": { "type": "string" },
                    "dry_run": { "type": "boolean" },
                }),
                &["id"],
            ),
            ann: mutating(),
        },
    )
}

fn register_pdf_a<A: EngineAdapter + 'static>(
    b: InProcessProviderBuilder,
    state: &Arc<BrowserServerState<A>>,
) -> InProcessProviderBuilder {
    let b = reg_pdf(
        b,
        state,
        CapSpec {
            name: BROWSER_PDF_OPEN,
            desc: "Open a PDF document record from a source URL or path.",
            sig: "open({source, id?, title?, page_count?, dry_run?}) -> {doc}",
            schema: obj_schema(
                json!({
                    "source": { "type": "string" },
                    "id": { "type": "string" },
                    "title": { "type": "string" },
                    "page_count": { "type": "integer" },
                    "dry_run": { "type": "boolean" },
                }),
                &["source"],
            ),
            ann: mutating(),
        },
    );
    let b = reg_pdf(
        b,
        state,
        CapSpec {
            name: BROWSER_PDF_INFO,
            desc: "Read metadata and state for one or all open PDF documents.",
            sig: "info({id?}) -> {doc} | {count, docs}",
            schema: obj_schema(json!({ "id": { "type": "string" } }), &[]),
            ann: read_only(),
        },
    );
    reg_pdf(
        b,
        state,
        CapSpec {
            name: BROWSER_PDF_SEARCH,
            desc: "Search text inside an open PDF document's metadata and edits.",
            sig: "search({id, query, case_sensitive?}) -> {match_count, matches}",
            schema: obj_schema(
                json!({
                    "id": { "type": "string" },
                    "query": { "type": "string" },
                    "case_sensitive": { "type": "boolean" },
                }),
                &["id", "query"],
            ),
            ann: read_only(),
        },
    )
}

fn register_pdf_b<A: EngineAdapter + 'static>(
    b: InProcessProviderBuilder,
    state: &Arc<BrowserServerState<A>>,
) -> InProcessProviderBuilder {
    let b = reg_pdf(
        b,
        state,
        CapSpec {
            name: BROWSER_PDF_NAVIGATE_PAGE,
            desc: "Navigate to a 1-based page number in an open PDF document.",
            sig: "navigate_page({id, page, dry_run?}) -> {doc}",
            schema: obj_schema(
                json!({
                    "id": { "type": "string" },
                    "page": { "type": "integer" },
                    "dry_run": { "type": "boolean" },
                }),
                &["id", "page"],
            ),
            ann: mutating(),
        },
    );
    let b = reg_pdf(
        b,
        state,
        CapSpec {
            name: BROWSER_PDF_ZOOM,
            desc: "Set the zoom factor for an open PDF document.",
            sig: "zoom({id, zoom, dry_run?}) -> {doc}",
            schema: obj_schema(
                json!({
                    "id": { "type": "string" },
                    "zoom": { "type": "number" },
                    "dry_run": { "type": "boolean" },
                }),
                &["id", "zoom"],
            ),
            ann: mutating(),
        },
    );
    reg_pdf(
        b,
        state,
        CapSpec {
            name: BROWSER_PDF_ROTATE,
            desc: "Rotate pages in an open PDF document by 90-degree increments.",
            sig: "rotate({id, rotation?, degrees?, dry_run?}) -> {doc}",
            schema: obj_schema(
                json!({
                    "id": { "type": "string" },
                    "rotation": { "type": "integer" },
                    "degrees": { "type": "integer" },
                    "dry_run": { "type": "boolean" },
                }),
                &["id"],
            ),
            ann: mutating(),
        },
    )
}

fn register_pdf_c<A: EngineAdapter + 'static>(
    b: InProcessProviderBuilder,
    state: &Arc<BrowserServerState<A>>,
) -> InProcessProviderBuilder {
    let b = reg_pdf(
        b,
        state,
        CapSpec {
            name: BROWSER_PDF_ANNOTATE,
            desc: "Add a text annotation to an open PDF document.",
            sig: "annotate({id, text, page?, kind?, color?, dry_run?}) -> {annotation, doc}",
            schema: obj_schema(
                json!({
                    "id": { "type": "string" },
                    "text": { "type": "string" },
                    "page": { "type": "integer" },
                    "kind": { "type": "string" },
                    "color": { "type": "string" },
                    "dry_run": { "type": "boolean" },
                }),
                &["id", "text"],
            ),
            ann: mutating(),
        },
    );
    let b = reg_pdf(
        b,
        state,
        CapSpec {
            name: BROWSER_PDF_FILL_FORM,
            desc: "Fill form field values in an open PDF document.",
            sig: "fill_form({id, fields, dry_run?}) -> {updated_keys, doc}",
            schema: obj_schema(
                json!({
                    "id": { "type": "string" },
                    "fields": { "type": "object" },
                    "dry_run": { "type": "boolean" },
                }),
                &["id", "fields"],
            ),
            ann: mutating(),
        },
    );
    reg_pdf(
        b,
        state,
        CapSpec {
            name: BROWSER_PDF_EXPORT,
            desc: "Export an open PDF document as a PDF artifact.",
            sig: "export({id, filename?}) -> {doc, artifact, artifact_uri}",
            schema: obj_schema(
                json!({
                    "id": { "type": "string" },
                    "filename": { "type": "string" },
                }),
                &["id"],
            ),
            ann: read_only(),
        },
    )
}

fn register_printing_a<A: EngineAdapter + 'static>(
    b: InProcessProviderBuilder,
    state: &Arc<BrowserServerState<A>>,
) -> InProcessProviderBuilder {
    let b = reg_cp(
        b,
        state,
        CapSpec {
            name: BROWSER_PRINTING_PREVIEW,
            desc: "Generate a print preview summary for the active tab.",
            sig: "preview({tab_id?}) -> {tab_id, estimated_pages, config}",
            schema: obj_schema(json!({ "tab_id": { "type": ["string", "integer"] } }), &[]),
            ann: read_only(),
        },
    );
    reg_cp(
        b,
        state,
        CapSpec {
            name: BROWSER_PRINTING_CONFIGURE,
            desc: "Update persisted browser print settings.",
            sig: "configure({orientation?, paper_size?, scale?, copies?, background?, margins?, page_range?, destination?, dry_run?}) -> {config}",
            schema: obj_schema(
                json!({
                    "orientation": { "type": "string" },
                    "paper_size": { "type": "string" },
                    "scale": { "type": "number" },
                    "copies": { "type": "integer" },
                    "background": { "type": "boolean" },
                    "margins": { "type": "string" },
                    "page_range": { "type": "string" },
                    "destination": { "type": "string" },
                    "dry_run": { "type": "boolean" },
                }),
                &[],
            ),
            ann: mutating(),
        },
    )
}

fn register_printing_b<A: EngineAdapter + 'static>(
    b: InProcessProviderBuilder,
    state: &Arc<BrowserServerState<A>>,
) -> InProcessProviderBuilder {
    let b = reg_cp(
        b,
        state,
        CapSpec {
            name: BROWSER_PRINTING_SAVE_PDF,
            desc: "Save a tab as a PDF artifact using the print pipeline.",
            sig: "save_pdf({tab_id?, title?, filename?}) -> {tab_id, config, artifact, artifact_uri}",
            schema: obj_schema(
                json!({
                    "tab_id": { "type": ["string", "integer"] },
                    "title": { "type": "string" },
                    "filename": { "type": "string" },
                }),
                &[],
            ),
            ann: read_only(),
        },
    );
    reg_cp(
        b,
        state,
        CapSpec {
            name: BROWSER_PRINTING_PRINT,
            desc: "Submit a print job to the configured destination.",
            sig: "print({tab_id?, destination?, dry_run?}) -> {status, job_id, destination}",
            schema: obj_schema(
                json!({
                    "tab_id": { "type": ["string", "integer"] },
                    "destination": { "type": "string" },
                    "dry_run": { "type": "boolean" },
                }),
                &[],
            ),
            ann: mutating(),
        },
    )
}
