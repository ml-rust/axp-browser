//! Schema registration for Wave 3b `forms`, `understanding`, and `clipboard` (31 ops).

use std::future::Future;
use std::sync::Arc;

use axp_browser_proto::{
    BROWSER_CLIPBOARD_COPY, BROWSER_CLIPBOARD_COPY_HTML, BROWSER_CLIPBOARD_COPY_IMAGE,
    BROWSER_CLIPBOARD_CUT, BROWSER_CLIPBOARD_INSPECT_SELECTION, BROWSER_CLIPBOARD_PASTE,
    BROWSER_CLIPBOARD_PASTE_FILES, BROWSER_CLIPBOARD_PASTE_HTML, BROWSER_CLIPBOARD_PASTE_IMAGE,
    BROWSER_CLIPBOARD_READ, BROWSER_CLIPBOARD_READ_FORMATS, BROWSER_FORMS_CHECK,
    BROWSER_FORMS_FILL, BROWSER_FORMS_INSPECT, BROWSER_FORMS_LIST, BROWSER_FORMS_RESET,
    BROWSER_FORMS_SELECT_OPTION, BROWSER_FORMS_SUBMIT, BROWSER_FORMS_UNCHECK, BROWSER_FORMS_UPLOAD,
    BROWSER_FORMS_VALIDATE, BROWSER_UNDERSTANDING_ACCESSIBILITY_TREE,
    BROWSER_UNDERSTANDING_COMPARE_PAGES, BROWSER_UNDERSTANDING_EXTRACT_DOM,
    BROWSER_UNDERSTANDING_EXTRACT_LINKS, BROWSER_UNDERSTANDING_EXTRACT_TABLES,
    BROWSER_UNDERSTANDING_INSPECT_ELEMENT, BROWSER_UNDERSTANDING_OBSERVE,
    BROWSER_UNDERSTANDING_QUERY, BROWSER_UNDERSTANDING_READ_TEXT,
    BROWSER_UNDERSTANDING_SEARCH_PAGE,
};
use axp_core::{Error as AxpError, InProcessOutput, InProcessProviderBuilder};
use axp_proto::CapabilityAnnotations;
use serde_json::{Value, json};

use crate::adapter::EngineAdapter;
use crate::server::provider::daily_wave3b::{clipboard, forms, understanding};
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

fn tab_read_schema() -> Value {
    obj_schema(json!({ "tab_id": { "type": "integer" } }), &["tab_id"])
}

fn tab_dry_schema() -> Value {
    obj_schema(
        json!({ "tab_id": { "type": "integer" }, "dry_run": { "type": "boolean" } }),
        &["tab_id"],
    )
}

fn opt_dry_schema() -> Value {
    obj_schema(json!({ "dry_run": { "type": "boolean" } }), &[])
}

fn empty_schema() -> Value {
    obj_schema(json!({}), &[])
}

fn reg<A, F, Fut>(
    builder: InProcessProviderBuilder,
    state: &Arc<BrowserServerState<A>>,
    spec: CapSpec,
    handler: F,
) -> InProcessProviderBuilder
where
    A: EngineAdapter + 'static,
    F: Fn(Arc<BrowserServerState<A>>, Value) -> Fut + Send + Sync + 'static,
    Fut: Future<Output = Result<Value, AxpError>> + Send + 'static,
{
    let st = Arc::clone(state);
    builder.capability_with_meta(
        spec.name,
        spec.desc,
        spec.sig,
        spec.schema,
        None,
        Some(spec.ann),
        move |params, _| {
            let st = Arc::clone(&st);
            let fut = handler(st, params.clone());
            Box::pin(async move {
                let value = fut.await?;
                InProcessOutput::json(&value)
            })
        },
    )
}

/// Register all 65 Wave 3b capabilities (`interaction` + `forms` + `understanding` + `clipboard`).
pub(crate) fn register_daily_wave3b_capabilities<A: EngineAdapter + 'static>(
    builder: InProcessProviderBuilder,
    state: Arc<BrowserServerState<A>>,
) -> InProcessProviderBuilder {
    let b = super::schemas_interaction::register_interaction_schemas(builder, Arc::clone(&state));
    let b = register_forms_a(b, &state);
    let b = register_forms_b(b, &state);
    let b = register_understanding_a(b, &state);
    let b = register_understanding_b(b, &state);
    let b = register_clipboard_a(b, &state);
    register_clipboard_b(b, &state)
}

fn register_forms_a<A: EngineAdapter + 'static>(
    b: InProcessProviderBuilder,
    s: &Arc<BrowserServerState<A>>,
) -> InProcessProviderBuilder {
    let b = reg(
        b,
        s,
        CapSpec {
            name: BROWSER_FORMS_LIST,
            desc: "List forms present on the active page.",
            sig: "fn(tab_id: int) -> object",
            schema: tab_read_schema(),
            ann: read_only(),
        },
        |st, p| async move { forms::handle_list(&st, &p).await },
    );
    let b = reg(
        b,
        s,
        CapSpec {
            name: BROWSER_FORMS_INSPECT,
            desc: "Inspect fields and current values of a form.",
            sig: "fn(tab_id: int, form_id?: str) -> object",
            schema: obj_schema(
                json!({ "tab_id": { "type": "integer" }, "form_id": { "type": "string" } }),
                &["tab_id"],
            ),
            ann: read_only(),
        },
        |st, p| async move { forms::handle_inspect(&st, &p).await },
    );
    let b = reg(
        b,
        s,
        CapSpec {
            name: BROWSER_FORMS_FILL,
            desc: "Fill text or value inputs in a form.",
            sig: "fn(tab_id: int, field: str, value: any, dry_run?: bool) -> object",
            schema: obj_schema(
                json!({
                    "tab_id": { "type": "integer" },
                    "field": { "type": "string" },
                    "value": {},
                    "dry_run": { "type": "boolean" }
                }),
                &["tab_id", "field", "value"],
            ),
            ann: mutating(),
        },
        |st, p| async move { forms::handle_fill(&st, &p).await },
    );
    let b = reg(
        b,
        s,
        CapSpec {
            name: BROWSER_FORMS_SELECT_OPTION,
            desc: "Select an option in a select control.",
            sig: "fn(tab_id: int, field: str, option?: str, value?: str, dry_run?: bool) -> object",
            schema: obj_schema(
                json!({
                    "tab_id": { "type": "integer" },
                    "field": { "type": "string" },
                    "option": { "type": "string" },
                    "value": { "type": "string" },
                    "dry_run": { "type": "boolean" }
                }),
                &["tab_id", "field"],
            ),
            ann: mutating(),
        },
        |st, p| async move { forms::handle_select_option(&st, &p).await },
    );
    reg(
        b,
        s,
        CapSpec {
            name: BROWSER_FORMS_CHECK,
            desc: "Check a checkbox or select a radio button.",
            sig: "fn(tab_id: int, field?: str, dry_run?: bool) -> object",
            schema: obj_schema(
                json!({
                    "tab_id": { "type": "integer" },
                    "field": { "type": "string" },
                    "dry_run": { "type": "boolean" }
                }),
                &["tab_id"],
            ),
            ann: mutating(),
        },
        |st, p| async move { forms::handle_check(&st, &p, true).await },
    )
}

fn register_forms_b<A: EngineAdapter + 'static>(
    b: InProcessProviderBuilder,
    s: &Arc<BrowserServerState<A>>,
) -> InProcessProviderBuilder {
    let b = reg(
        b,
        s,
        CapSpec {
            name: BROWSER_FORMS_UNCHECK,
            desc: "Uncheck a checkbox input in a form.",
            sig: "fn(tab_id: int, field?: str, dry_run?: bool) -> object",
            schema: obj_schema(
                json!({
                    "tab_id": { "type": "integer" },
                    "field": { "type": "string" },
                    "dry_run": { "type": "boolean" }
                }),
                &["tab_id"],
            ),
            ann: mutating(),
        },
        |st, p| async move { forms::handle_check(&st, &p, false).await },
    );
    let b = reg(
        b,
        s,
        CapSpec {
            name: BROWSER_FORMS_VALIDATE,
            desc: "Run client-side constraint validation on a form.",
            sig: "fn(tab_id: int) -> object",
            schema: tab_read_schema(),
            ann: read_only(),
        },
        |st, p| async move { forms::handle_validate(&st, &p).await },
    );
    let b = reg(
        b,
        s,
        CapSpec {
            name: BROWSER_FORMS_SUBMIT,
            desc: "Submit a form on the active page.",
            sig: "fn(tab_id: int, dry_run?: bool) -> object",
            schema: tab_dry_schema(),
            ann: mutating(),
        },
        |st, p| async move { forms::handle_submit(&st, &p).await },
    );
    let b = reg(
        b,
        s,
        CapSpec {
            name: BROWSER_FORMS_RESET,
            desc: "Reset form fields to their default values.",
            sig: "fn(tab_id: int, dry_run?: bool) -> object",
            schema: tab_dry_schema(),
            ann: mutating(),
        },
        |st, p| async move { forms::handle_reset(&st, &p).await },
    );
    reg(
        b,
        s,
        CapSpec {
            name: BROWSER_FORMS_UPLOAD,
            desc: "Attach local files to a form upload control.",
            sig: "fn(tab_id: int, field?: str, files?: list[str], dry_run?: bool) -> object",
            schema: obj_schema(
                json!({
                    "tab_id": { "type": "integer" },
                    "field": { "type": "string" },
                    "files": { "type": "array", "items": { "type": "string" } },
                    "dry_run": { "type": "boolean" }
                }),
                &["tab_id"],
            ),
            ann: mutating(),
        },
        |st, p| async move { forms::handle_upload(&st, &p).await },
    )
}

fn register_understanding_a<A: EngineAdapter + 'static>(
    b: InProcessProviderBuilder,
    s: &Arc<BrowserServerState<A>>,
) -> InProcessProviderBuilder {
    let b = reg(
        b,
        s,
        CapSpec {
            name: BROWSER_UNDERSTANDING_OBSERVE,
            desc: "Capture a structured observation of the current page state.",
            sig: "fn(tab_id: int) -> object",
            schema: tab_read_schema(),
            ann: read_only(),
        },
        |st, p| async move { understanding::handle_observe(&st, &p).await },
    );
    let b = reg(
        b,
        s,
        CapSpec {
            name: BROWSER_UNDERSTANDING_QUERY,
            desc: "Query elements on the page using selectors.",
            sig: "fn(tab_id: int, selector?: str) -> object",
            schema: obj_schema(
                json!({ "tab_id": { "type": "integer" }, "selector": { "type": "string" } }),
                &["tab_id"],
            ),
            ann: read_only(),
        },
        |st, p| async move { understanding::handle_query(&st, &p).await },
    );
    let b = reg(
        b,
        s,
        CapSpec {
            name: BROWSER_UNDERSTANDING_READ_TEXT,
            desc: "Extract visible readable text from the page.",
            sig: "fn(tab_id: int) -> object",
            schema: tab_read_schema(),
            ann: read_only(),
        },
        |st, p| async move { understanding::handle_read_text(&st, &p).await },
    );
    let b = reg(
        b,
        s,
        CapSpec {
            name: BROWSER_UNDERSTANDING_EXTRACT_DOM,
            desc: "Extract a serialized representation of the DOM.",
            sig: "fn(tab_id: int) -> object",
            schema: tab_read_schema(),
            ann: read_only(),
        },
        |st, p| async move { understanding::handle_extract_dom(&st, &p).await },
    );
    reg(
        b,
        s,
        CapSpec {
            name: BROWSER_UNDERSTANDING_EXTRACT_LINKS,
            desc: "Extract hyperlinks and their labels from the page.",
            sig: "fn(tab_id: int) -> object",
            schema: tab_read_schema(),
            ann: read_only(),
        },
        |st, p| async move { understanding::handle_extract_links(&st, &p).await },
    )
}

fn register_understanding_b<A: EngineAdapter + 'static>(
    b: InProcessProviderBuilder,
    s: &Arc<BrowserServerState<A>>,
) -> InProcessProviderBuilder {
    let b = reg(
        b,
        s,
        CapSpec {
            name: BROWSER_UNDERSTANDING_EXTRACT_TABLES,
            desc: "Extract tabular data into structured rows and columns.",
            sig: "fn(tab_id: int) -> object",
            schema: tab_read_schema(),
            ann: read_only(),
        },
        |st, p| async move { understanding::handle_extract_tables(&st, &p).await },
    );
    let b = reg(
        b,
        s,
        CapSpec {
            name: BROWSER_UNDERSTANDING_SEARCH_PAGE,
            desc: "Search page content for matching text or patterns.",
            sig: "fn(tab_id: int, query?: str) -> object",
            schema: obj_schema(
                json!({ "tab_id": { "type": "integer" }, "query": { "type": "string" } }),
                &["tab_id"],
            ),
            ann: read_only(),
        },
        |st, p| async move { understanding::handle_search_page(&st, &p).await },
    );
    let b = reg(
        b,
        s,
        CapSpec {
            name: BROWSER_UNDERSTANDING_INSPECT_ELEMENT,
            desc: "Inspect attributes and state of a specific element.",
            sig: "fn(tab_id: int, target?: str) -> object",
            schema: obj_schema(
                json!({ "tab_id": { "type": "integer" }, "target": { "type": "string" } }),
                &["tab_id"],
            ),
            ann: read_only(),
        },
        |st, p| async move { understanding::handle_inspect_element(&st, &p).await },
    );
    let b = reg(
        b,
        s,
        CapSpec {
            name: BROWSER_UNDERSTANDING_COMPARE_PAGES,
            desc: "Compare structural differences between two tabs.",
            sig: "fn(tab_id: int, other_tab_id?: int) -> object",
            schema: obj_schema(
                json!({ "tab_id": { "type": "integer" }, "other_tab_id": { "type": "integer" } }),
                &["tab_id"],
            ),
            ann: read_only(),
        },
        |st, p| async move { understanding::handle_compare_pages(&st, &p).await },
    );
    reg(
        b,
        s,
        CapSpec {
            name: BROWSER_UNDERSTANDING_ACCESSIBILITY_TREE,
            desc: "Read the page accessibility tree for semantic navigation.",
            sig: "fn(tab_id: int) -> object",
            schema: tab_read_schema(),
            ann: read_only(),
        },
        |st, p| async move { understanding::handle_accessibility_tree(&st, &p).await },
    )
}

fn register_clipboard_a<A: EngineAdapter + 'static>(
    b: InProcessProviderBuilder,
    s: &Arc<BrowserServerState<A>>,
) -> InProcessProviderBuilder {
    let b = reg(
        b,
        s,
        CapSpec {
            name: BROWSER_CLIPBOARD_COPY,
            desc: "Copy the current selection or text to the clipboard.",
            sig: "fn(text?: str, tab_id?: int, dry_run?: bool) -> object",
            schema: obj_schema(
                json!({
                    "text": { "type": "string" },
                    "tab_id": { "type": "integer" },
                    "dry_run": { "type": "boolean" }
                }),
                &[],
            ),
            ann: mutating(),
        },
        |st, p| async move { clipboard::handle_copy(&st, &p).await },
    );
    let b = reg(
        b,
        s,
        CapSpec {
            name: BROWSER_CLIPBOARD_CUT,
            desc: "Cut the current editable selection to the clipboard.",
            sig: "fn(text?: str, tab_id?: int, dry_run?: bool) -> object",
            schema: obj_schema(
                json!({
                    "text": { "type": "string" },
                    "tab_id": { "type": "integer" },
                    "dry_run": { "type": "boolean" }
                }),
                &[],
            ),
            ann: mutating(),
        },
        |st, p| async move { clipboard::handle_cut(&st, &p).await },
    );
    let b = reg(
        b,
        s,
        CapSpec {
            name: BROWSER_CLIPBOARD_PASTE,
            desc: "Paste clipboard data into active web content.",
            sig: "fn(dry_run?: bool) -> object",
            schema: opt_dry_schema(),
            ann: mutating(),
        },
        |st, p| async move { clipboard::handle_paste(&st, &p).await },
    );
    let b = reg(
        b,
        s,
        CapSpec {
            name: BROWSER_CLIPBOARD_READ,
            desc: "Read the system clipboard snapshot.",
            sig: "fn() -> object",
            schema: empty_schema(),
            ann: read_only(),
        },
        |st, p| async move { clipboard::handle_read(&st, &p).await },
    );
    reg(
        b,
        s,
        CapSpec {
            name: BROWSER_CLIPBOARD_INSPECT_SELECTION,
            desc: "Inspect the currently selected text in the page.",
            sig: "fn(tab_id: int) -> object",
            schema: tab_read_schema(),
            ann: read_only(),
        },
        |st, p| async move { clipboard::handle_inspect_selection(&st, &p).await },
    )
}

fn register_clipboard_b<A: EngineAdapter + 'static>(
    b: InProcessProviderBuilder,
    s: &Arc<BrowserServerState<A>>,
) -> InProcessProviderBuilder {
    let b = reg(
        b,
        s,
        CapSpec {
            name: BROWSER_CLIPBOARD_COPY_HTML,
            desc: "Copy HTML markup content to the system clipboard.",
            sig: "fn(html: str, dry_run?: bool) -> object",
            schema: obj_schema(
                json!({ "html": { "type": "string" }, "dry_run": { "type": "boolean" } }),
                &["html"],
            ),
            ann: mutating(),
        },
        |st, p| async move { clipboard::handle_copy_html(&st, &p).await },
    );
    let b = reg(
        b,
        s,
        CapSpec {
            name: BROWSER_CLIPBOARD_COPY_IMAGE,
            desc: "Copy image data to the system clipboard.",
            sig: "fn(mime?: str, bytes_len?: int, dry_run?: bool) -> object",
            schema: obj_schema(
                json!({
                    "mime": { "type": "string" },
                    "bytes_len": { "type": "integer" },
                    "dry_run": { "type": "boolean" }
                }),
                &[],
            ),
            ann: mutating(),
        },
        |st, p| async move { clipboard::handle_copy_image(&st, &p).await },
    );
    let b = reg(
        b,
        s,
        CapSpec {
            name: BROWSER_CLIPBOARD_PASTE_HTML,
            desc: "Paste HTML markup into active web content.",
            sig: "fn(dry_run?: bool) -> object",
            schema: opt_dry_schema(),
            ann: mutating(),
        },
        |st, p| async move { clipboard::handle_paste_html(&st, &p).await },
    );
    let b = reg(
        b,
        s,
        CapSpec {
            name: BROWSER_CLIPBOARD_PASTE_IMAGE,
            desc: "Paste an image into active web content.",
            sig: "fn(dry_run?: bool) -> object",
            schema: opt_dry_schema(),
            ann: mutating(),
        },
        |st, p| async move { clipboard::handle_paste_image(&st, &p).await },
    );
    let b = reg(
        b,
        s,
        CapSpec {
            name: BROWSER_CLIPBOARD_PASTE_FILES,
            desc: "Paste files into active web content.",
            sig: "fn(dry_run?: bool) -> object",
            schema: opt_dry_schema(),
            ann: mutating(),
        },
        |st, p| async move { clipboard::handle_paste_files(&st, &p).await },
    );
    reg(
        b,
        s,
        CapSpec {
            name: BROWSER_CLIPBOARD_READ_FORMATS,
            desc: "List clipboard MIME formats.",
            sig: "fn() -> object",
            schema: empty_schema(),
            ann: read_only(),
        },
        |st, p| async move { clipboard::handle_read_formats(&st, &p).await },
    )
}
