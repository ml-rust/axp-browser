//! Schema registration for Wave 4a `browser.page_actions.*` capabilities (26 ops).

use std::future::Future;
use std::sync::Arc;

use axp_browser_proto::{
    BROWSER_PAGE_ACTIONS_COPY_IMAGE_URL, BROWSER_PAGE_ACTIONS_COPY_LINK_TO_HIGHLIGHT,
    BROWSER_PAGE_ACTIONS_GENERATE_QR_CODE, BROWSER_PAGE_ACTIONS_OPEN_IMAGE_NEW_TAB,
    BROWSER_PAGE_ACTIONS_OPEN_LINK_INCOGNITO, BROWSER_PAGE_ACTIONS_OPEN_LINK_NEW_TAB,
    BROWSER_PAGE_ACTIONS_OPEN_LINK_NEW_WINDOW, BROWSER_PAGE_ACTIONS_OPEN_VIDEO_NEW_TAB,
    BROWSER_PAGE_ACTIONS_READING_LIST_ADD, BROWSER_PAGE_ACTIONS_READING_LIST_LIST,
    BROWSER_PAGE_ACTIONS_READING_LIST_MARK_READ, BROWSER_PAGE_ACTIONS_READING_LIST_REMOVE,
    BROWSER_PAGE_ACTIONS_SAVE_AUDIO_AS, BROWSER_PAGE_ACTIONS_SAVE_IMAGE_AS,
    BROWSER_PAGE_ACTIONS_SAVE_PAGE_HTML, BROWSER_PAGE_ACTIONS_SAVE_PAGE_MHTML,
    BROWSER_PAGE_ACTIONS_SAVE_PAGE_SINGLE_FILE, BROWSER_PAGE_ACTIONS_SAVE_VIDEO_AS,
    BROWSER_PAGE_ACTIONS_SEND_TAB_TO_DEVICE, BROWSER_PAGE_ACTIONS_SHARE_PAGE,
    BROWSER_PAGE_ACTIONS_TRANSLATE_ALWAYS_SITE, BROWSER_PAGE_ACTIONS_TRANSLATE_DETECT,
    BROWSER_PAGE_ACTIONS_TRANSLATE_NEVER_SITE, BROWSER_PAGE_ACTIONS_TRANSLATE_PAGE,
    BROWSER_PAGE_ACTIONS_TRANSLATE_REVERT, BROWSER_PAGE_ACTIONS_VIEW_SOURCE,
};
use axp_core::{Error as AxpError, InProcessOutput, InProcessProviderBuilder};
use axp_proto::CapabilityAnnotations;
use serde_json::{Value, json};

use crate::adapter::EngineAdapter;
use crate::server::provider::daily_wave4a::page_actions;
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

fn empty_schema() -> Value {
    obj_schema(json!({}), &[])
}

fn tab_read_schema() -> Value {
    obj_schema(json!({ "tab_id": { "type": "string" } }), &[])
}

fn tab_dry_schema() -> Value {
    obj_schema(
        json!({ "tab_id": { "type": "string" }, "dry_run": { "type": "boolean" } }),
        &[],
    )
}

fn url_dry_schema() -> Value {
    obj_schema(
        json!({
            "tab_id": { "type": "string" },
            "url": { "type": "string" },
            "dry_run": { "type": "boolean" },
        }),
        &[],
    )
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
    let state = Arc::clone(state);
    builder.capability_with_meta(
        spec.name,
        spec.desc,
        spec.sig,
        spec.schema,
        None,
        Some(spec.ann),
        move |params, _ctx| {
            let state = Arc::clone(&state);
            let res = handler(state, params.clone());
            Box::pin(async move { res.await.and_then(|v| InProcessOutput::json(&v)) })
        },
    )
}

fn reg_page<A: EngineAdapter + 'static>(
    builder: InProcessProviderBuilder,
    state: &Arc<BrowserServerState<A>>,
    spec: CapSpec,
) -> InProcessProviderBuilder {
    let cap_name = spec.name;
    reg(builder, state, spec, move |st, params| async move {
        match page_actions::dispatch_page_actions(&st, cap_name, &params).await {
            Some(res) => res,
            None => Err(AxpError::CapabilityNotFound {
                name: cap_name.to_string(),
            }),
        }
    })
}

/// Register all 26 `browser.page_actions.*` capability schemas.
pub(super) fn register_page_actions_schemas<A: EngineAdapter + 'static>(
    builder: InProcessProviderBuilder,
    state: &Arc<BrowserServerState<A>>,
) -> InProcessProviderBuilder {
    let builder = register_save_page(builder, state);
    let builder = register_reading_list(builder, state);
    let builder = register_translate(builder, state);
    let builder = register_share(builder, state);
    register_links_and_assets(builder, state)
}

fn register_save_page<A: EngineAdapter + 'static>(
    builder: InProcessProviderBuilder,
    state: &Arc<BrowserServerState<A>>,
) -> InProcessProviderBuilder {
    let specs = [
        CapSpec {
            name: BROWSER_PAGE_ACTIONS_VIEW_SOURCE,
            desc: "Open the raw HTML source view of the current page.",
            sig: "(tab_id?) -> { tab_id, url, source_url }",
            schema: tab_read_schema(),
            ann: read_only(),
        },
        CapSpec {
            name: BROWSER_PAGE_ACTIONS_SAVE_PAGE_HTML,
            desc: "Save the current page as an HTML file.",
            sig: "(tab_id?, url?, path?, dry_run?) -> { id, format, path }",
            schema: obj_schema(
                json!({
                    "tab_id": { "type": "string" },
                    "url": { "type": "string" },
                    "path": { "type": "string" },
                    "dry_run": { "type": "boolean" },
                }),
                &[],
            ),
            ann: mutating(),
        },
        CapSpec {
            name: BROWSER_PAGE_ACTIONS_SAVE_PAGE_MHTML,
            desc: "Save the current page as an MHTML archive.",
            sig: "(tab_id?, url?, path?, dry_run?) -> { id, format, path }",
            schema: obj_schema(
                json!({
                    "tab_id": { "type": "string" },
                    "url": { "type": "string" },
                    "path": { "type": "string" },
                    "dry_run": { "type": "boolean" },
                }),
                &[],
            ),
            ann: mutating(),
        },
        CapSpec {
            name: BROWSER_PAGE_ACTIONS_SAVE_PAGE_SINGLE_FILE,
            desc: "Save the current page and assets as a single file.",
            sig: "(tab_id?, url?, path?, dry_run?) -> { id, format, path }",
            schema: obj_schema(
                json!({
                    "tab_id": { "type": "string" },
                    "url": { "type": "string" },
                    "path": { "type": "string" },
                    "dry_run": { "type": "boolean" },
                }),
                &[],
            ),
            ann: mutating(),
        },
    ];
    specs
        .into_iter()
        .fold(builder, |b, s| reg_page(b, state, s))
}

fn register_reading_list<A: EngineAdapter + 'static>(
    builder: InProcessProviderBuilder,
    state: &Arc<BrowserServerState<A>>,
) -> InProcessProviderBuilder {
    let specs = [
        CapSpec {
            name: BROWSER_PAGE_ACTIONS_READING_LIST_ADD,
            desc: "Add the current page or a URL to the reading list.",
            sig: "(id?, url?, title?, dry_run?) -> { item }",
            schema: obj_schema(
                json!({
                    "id": { "type": "string" },
                    "tab_id": { "type": "string" },
                    "url": { "type": "string" },
                    "title": { "type": "string" },
                    "dry_run": { "type": "boolean" },
                }),
                &[],
            ),
            ann: mutating(),
        },
        CapSpec {
            name: BROWSER_PAGE_ACTIONS_READING_LIST_LIST,
            desc: "List entries currently saved in the reading list.",
            sig: "() -> { items, count }",
            schema: empty_schema(),
            ann: read_only(),
        },
        CapSpec {
            name: BROWSER_PAGE_ACTIONS_READING_LIST_MARK_READ,
            desc: "Mark a reading list entry as read or unread.",
            sig: "(id, read?, dry_run?) -> { id, read }",
            schema: obj_schema(
                json!({
                    "id": { "type": "string" },
                    "read": { "type": "boolean" },
                    "dry_run": { "type": "boolean" },
                }),
                &["id"],
            ),
            ann: mutating(),
        },
        CapSpec {
            name: BROWSER_PAGE_ACTIONS_READING_LIST_REMOVE,
            desc: "Remove an entry from the reading list.",
            sig: "(id, dry_run?) -> { id, removed }",
            schema: obj_schema(
                json!({
                    "id": { "type": "string" },
                    "dry_run": { "type": "boolean" },
                }),
                &["id"],
            ),
            ann: mutating(),
        },
    ];
    specs
        .into_iter()
        .fold(builder, |b, s| reg_page(b, state, s))
}

fn register_translate<A: EngineAdapter + 'static>(
    builder: InProcessProviderBuilder,
    state: &Arc<BrowserServerState<A>>,
) -> InProcessProviderBuilder {
    let specs = [
        CapSpec {
            name: BROWSER_PAGE_ACTIONS_TRANSLATE_DETECT,
            desc: "Detect the primary language of the current page.",
            sig: "(tab_id?) -> { tab_id, language }",
            schema: tab_read_schema(),
            ann: read_only(),
        },
        CapSpec {
            name: BROWSER_PAGE_ACTIONS_TRANSLATE_PAGE,
            desc: "Translate the current page into a target language.",
            sig: "(tab_id?, target_lang?, dry_run?) -> { tab_id, target_lang }",
            schema: obj_schema(
                json!({
                    "tab_id": { "type": "string" },
                    "target_lang": { "type": "string" },
                    "dry_run": { "type": "boolean" },
                }),
                &[],
            ),
            ann: mutating(),
        },
        CapSpec {
            name: BROWSER_PAGE_ACTIONS_TRANSLATE_REVERT,
            desc: "Revert a translated page back to its original language.",
            sig: "(tab_id?, dry_run?) -> { tab_id, reverted }",
            schema: tab_dry_schema(),
            ann: mutating(),
        },
        CapSpec {
            name: BROWSER_PAGE_ACTIONS_TRANSLATE_ALWAYS_SITE,
            desc: "Configure the browser to always translate this site.",
            sig: "(tab_id?, origin?, dry_run?) -> { tab_id, origin, policy }",
            schema: obj_schema(
                json!({
                    "tab_id": { "type": "string" },
                    "origin": { "type": "string" },
                    "dry_run": { "type": "boolean" },
                }),
                &[],
            ),
            ann: mutating(),
        },
        CapSpec {
            name: BROWSER_PAGE_ACTIONS_TRANSLATE_NEVER_SITE,
            desc: "Configure the browser to never translate this site.",
            sig: "(tab_id?, origin?, dry_run?) -> { tab_id, origin, policy }",
            schema: obj_schema(
                json!({
                    "tab_id": { "type": "string" },
                    "origin": { "type": "string" },
                    "dry_run": { "type": "boolean" },
                }),
                &[],
            ),
            ann: mutating(),
        },
    ];
    specs
        .into_iter()
        .fold(builder, |b, s| reg_page(b, state, s))
}

fn register_share<A: EngineAdapter + 'static>(
    builder: InProcessProviderBuilder,
    state: &Arc<BrowserServerState<A>>,
) -> InProcessProviderBuilder {
    let specs = [
        CapSpec {
            name: BROWSER_PAGE_ACTIONS_COPY_LINK_TO_HIGHLIGHT,
            desc: "Copy a URL with a text-fragment highlight for selection.",
            sig: "(tab_id?, text?, dry_run?) -> { url, copied }",
            schema: obj_schema(
                json!({
                    "tab_id": { "type": "string" },
                    "url": { "type": "string" },
                    "text": { "type": "string" },
                    "dry_run": { "type": "boolean" },
                }),
                &[],
            ),
            ann: mutating(),
        },
        CapSpec {
            name: BROWSER_PAGE_ACTIONS_SHARE_PAGE,
            desc: "Invoke the browser share sheet for the current page.",
            sig: "(tab_id?, url?, dry_run?) -> { url, shared }",
            schema: url_dry_schema(),
            ann: mutating(),
        },
        CapSpec {
            name: BROWSER_PAGE_ACTIONS_GENERATE_QR_CODE,
            desc: "Generate a QR code for the current page URL.",
            sig: "(tab_id?, url?) -> { url, format }",
            schema: obj_schema(
                json!({
                    "tab_id": { "type": "string" },
                    "url": { "type": "string" },
                }),
                &[],
            ),
            ann: read_only(),
        },
        CapSpec {
            name: BROWSER_PAGE_ACTIONS_SEND_TAB_TO_DEVICE,
            desc: "Send the current tab URL to another signed-in device.",
            sig: "(tab_id?, device_id?, dry_run?) -> { url, device_id, sent }",
            schema: obj_schema(
                json!({
                    "tab_id": { "type": "string" },
                    "url": { "type": "string" },
                    "device_id": { "type": "string" },
                    "dry_run": { "type": "boolean" },
                }),
                &[],
            ),
            ann: mutating(),
        },
    ];
    specs
        .into_iter()
        .fold(builder, |b, s| reg_page(b, state, s))
}

fn register_links_and_assets<A: EngineAdapter + 'static>(
    builder: InProcessProviderBuilder,
    state: &Arc<BrowserServerState<A>>,
) -> InProcessProviderBuilder {
    let specs = [
        CapSpec {
            name: BROWSER_PAGE_ACTIONS_OPEN_LINK_NEW_TAB,
            desc: "Open a target link in a new browser tab.",
            sig: "(url?, dry_run?) -> { url, target, opened }",
            schema: url_dry_schema(),
            ann: mutating(),
        },
        CapSpec {
            name: BROWSER_PAGE_ACTIONS_OPEN_LINK_NEW_WINDOW,
            desc: "Open a target link in a new browser window.",
            sig: "(url?, dry_run?) -> { url, target, opened }",
            schema: url_dry_schema(),
            ann: mutating(),
        },
        CapSpec {
            name: BROWSER_PAGE_ACTIONS_OPEN_LINK_INCOGNITO,
            desc: "Open a target link in a new incognito window.",
            sig: "(url?, dry_run?) -> { url, target, opened }",
            schema: url_dry_schema(),
            ann: mutating(),
        },
        CapSpec {
            name: BROWSER_PAGE_ACTIONS_OPEN_IMAGE_NEW_TAB,
            desc: "Open a target image resource in a new browser tab.",
            sig: "(url?, dry_run?) -> { url, target, opened }",
            schema: url_dry_schema(),
            ann: mutating(),
        },
        CapSpec {
            name: BROWSER_PAGE_ACTIONS_OPEN_VIDEO_NEW_TAB,
            desc: "Open a target video resource in a new browser tab.",
            sig: "(url?, dry_run?) -> { url, target, opened }",
            schema: url_dry_schema(),
            ann: mutating(),
        },
        CapSpec {
            name: BROWSER_PAGE_ACTIONS_SAVE_IMAGE_AS,
            desc: "Download and save a target image to disk.",
            sig: "(url?, path?, dry_run?) -> { id, format, path }",
            schema: obj_schema(
                json!({
                    "tab_id": { "type": "string" },
                    "url": { "type": "string" },
                    "path": { "type": "string" },
                    "dry_run": { "type": "boolean" },
                }),
                &[],
            ),
            ann: mutating(),
        },
        CapSpec {
            name: BROWSER_PAGE_ACTIONS_SAVE_AUDIO_AS,
            desc: "Download and save a target audio resource to disk.",
            sig: "(url?, path?, dry_run?) -> { id, format, path }",
            schema: obj_schema(
                json!({
                    "tab_id": { "type": "string" },
                    "url": { "type": "string" },
                    "path": { "type": "string" },
                    "dry_run": { "type": "boolean" },
                }),
                &[],
            ),
            ann: mutating(),
        },
        CapSpec {
            name: BROWSER_PAGE_ACTIONS_SAVE_VIDEO_AS,
            desc: "Download and save a target video resource to disk.",
            sig: "(url?, path?, dry_run?) -> { id, format, path }",
            schema: obj_schema(
                json!({
                    "tab_id": { "type": "string" },
                    "url": { "type": "string" },
                    "path": { "type": "string" },
                    "dry_run": { "type": "boolean" },
                }),
                &[],
            ),
            ann: mutating(),
        },
        CapSpec {
            name: BROWSER_PAGE_ACTIONS_COPY_IMAGE_URL,
            desc: "Copy a target image source URL to the clipboard.",
            sig: "(url?, dry_run?) -> { url, copied }",
            schema: url_dry_schema(),
            ann: mutating(),
        },
    ];
    specs
        .into_iter()
        .fold(builder, |b, s| reg_page(b, state, s))
}
