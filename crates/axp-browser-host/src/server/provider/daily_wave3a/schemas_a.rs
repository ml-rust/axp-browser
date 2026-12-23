//! Self-contained schema registration for Wave 3a `browser.devtools.*` part-A (27 ops).

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use axp_browser_proto::{
    BROWSER_DEVTOOLS_A11Y_CONTRAST_AUDIT, BROWSER_DEVTOOLS_APP_CACHE_STORAGE_INSPECT,
    BROWSER_DEVTOOLS_APP_INDEXEDDB_INSPECT, BROWSER_DEVTOOLS_APP_MANIFEST_INSPECT,
    BROWSER_DEVTOOLS_APP_STORAGE_EDIT, BROWSER_DEVTOOLS_CLOSE, BROWSER_DEVTOOLS_CONSOLE_CLEAR,
    BROWSER_DEVTOOLS_CONSOLE_EVAL, BROWSER_DEVTOOLS_CONSOLE_READ, BROWSER_DEVTOOLS_CSS_EDIT,
    BROWSER_DEVTOOLS_CSS_INSPECT, BROWSER_DEVTOOLS_DOM_EDIT, BROWSER_DEVTOOLS_DOM_INSPECT,
    BROWSER_DEVTOOLS_NETWORK_BLOCK_URL, BROWSER_DEVTOOLS_NETWORK_CLEAR,
    BROWSER_DEVTOOLS_NETWORK_COPY_AS_CURL, BROWSER_DEVTOOLS_NETWORK_EXPORT_HAR,
    BROWSER_DEVTOOLS_NETWORK_INSPECT, BROWSER_DEVTOOLS_NETWORK_INTERCEPT_ENABLE,
    BROWSER_DEVTOOLS_NETWORK_LIST, BROWSER_DEVTOOLS_NETWORK_MOCK_RESPONSE,
    BROWSER_DEVTOOLS_NETWORK_REPLAY_REQUEST, BROWSER_DEVTOOLS_NETWORK_THROTTLE,
    BROWSER_DEVTOOLS_OPEN, BROWSER_DEVTOOLS_SECURITY_CERT_PANEL, BROWSER_DEVTOOLS_STORAGE_CLEAR,
    BROWSER_DEVTOOLS_STORAGE_INSPECT,
};
use axp_core::{Error as AxpError, InProcessOutput, InProcessProviderBuilder};
use axp_proto::CapabilityAnnotations;
use serde_json::{Value, json};

use super::dom_css_storage as dcs;
use super::network as net;
use super::panel_console as pc;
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

fn tab_schema() -> Value {
    obj_schema(json!({ "tab_id": { "type": "integer" } }), &["tab_id"])
}

fn tab_dry_schema() -> Value {
    obj_schema(
        json!({ "tab_id": { "type": "integer" }, "dry_run": { "type": "boolean" } }),
        &["tab_id"],
    )
}

fn to_out(res: Result<Value, AxpError>) -> Result<InProcessOutput, AxpError> {
    res.and_then(|value| InProcessOutput::json(&value))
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

/// Register all 27 Wave 3a part-A `browser.devtools.*` capabilities on `builder`.
pub(super) fn register_devtools_part_a<A: EngineAdapter + 'static>(
    builder: InProcessProviderBuilder,
    state: Arc<BrowserServerState<A>>,
) -> InProcessProviderBuilder {
    let b = reg_panel_console(builder, &state);
    let b = reg_network_a(b, &state);
    let b = reg_network_b(b, &state);
    let b = reg_dom_css_a(b, &state);
    reg_storage_sec_a(b, &state)
}

fn reg_panel_console<A: EngineAdapter + 'static>(
    b: InProcessProviderBuilder,
    s: &Arc<BrowserServerState<A>>,
) -> InProcessProviderBuilder {
    let b = reg(
        b,
        s,
        CapSpec {
            name: BROWSER_DEVTOOLS_OPEN,
            desc: "Open developer tools for the target tab.",
            sig: "browser.devtools.open(tab_id: integer, panel?: string, dry_run?: boolean): object",
            schema: obj_schema(
                json!({ "tab_id": { "type": "integer" }, "panel": { "type": "string" }, "dry_run": { "type": "boolean" } }),
                &["tab_id"],
            ),
            ann: mutating(),
        },
        |st, p| Box::pin(async move { to_out(pc::handle_open(&st, &p)) }),
    );
    let b = reg(
        b,
        s,
        CapSpec {
            name: BROWSER_DEVTOOLS_CLOSE,
            desc: "Close developer tools for the target tab.",
            sig: "browser.devtools.close(tab_id: integer, dry_run?: boolean): object",
            schema: tab_dry_schema(),
            ann: mutating(),
        },
        |st, p| Box::pin(async move { to_out(pc::handle_close(&st, &p)) }),
    );
    let b = reg(
        b,
        s,
        CapSpec {
            name: BROWSER_DEVTOOLS_CONSOLE_READ,
            desc: "Read log, warning, and error messages from the developer console.",
            sig: "browser.devtools.console_read(tab_id: integer, level?: string): object",
            schema: obj_schema(
                json!({ "tab_id": { "type": "integer" }, "level": { "type": "string" } }),
                &["tab_id"],
            ),
            ann: read_only(),
        },
        |st, p| Box::pin(async move { to_out(pc::handle_console_read(&st, &p)) }),
    );
    let b = reg(
        b,
        s,
        CapSpec {
            name: BROWSER_DEVTOOLS_CONSOLE_CLEAR,
            desc: "Clear messages from the developer console buffer.",
            sig: "browser.devtools.console_clear(tab_id: integer, dry_run?: boolean): object",
            schema: tab_dry_schema(),
            ann: destructive(),
        },
        |st, p| Box::pin(async move { to_out(pc::handle_console_clear(&st, &p)) }),
    );
    reg(
        b,
        s,
        CapSpec {
            name: BROWSER_DEVTOOLS_CONSOLE_EVAL,
            desc: "Evaluate a JavaScript expression in the developer console.",
            sig: "browser.devtools.console_eval(tab_id: integer, expression: string, dry_run?: boolean): object",
            schema: obj_schema(
                json!({ "tab_id": { "type": "integer" }, "expression": { "type": "string" }, "dry_run": { "type": "boolean" } }),
                &["tab_id", "expression"],
            ),
            ann: mutating(),
        },
        |st, p| Box::pin(async move { to_out(pc::handle_console_eval(&st, &p)) }),
    )
}

fn reg_network_a<A: EngineAdapter + 'static>(
    b: InProcessProviderBuilder,
    s: &Arc<BrowserServerState<A>>,
) -> InProcessProviderBuilder {
    let b = reg(
        b,
        s,
        CapSpec {
            name: BROWSER_DEVTOOLS_NETWORK_LIST,
            desc: "List captured network requests and active interception rules.",
            sig: "browser.devtools.network_list(tab_id: integer): object",
            schema: tab_schema(),
            ann: read_only(),
        },
        |st, p| Box::pin(async move { to_out(net::handle_network_list(&st, &p)) }),
    );
    let b = reg(
        b,
        s,
        CapSpec {
            name: BROWSER_DEVTOOLS_NETWORK_INSPECT,
            desc: "Inspect headers, timing, and body of a captured network request.",
            sig: "browser.devtools.network_inspect(tab_id: integer, request_id?: string): object",
            schema: obj_schema(
                json!({ "tab_id": { "type": "integer" }, "request_id": { "type": "string" } }),
                &["tab_id"],
            ),
            ann: read_only(),
        },
        |st, p| Box::pin(async move { to_out(net::handle_network_inspect(&st, &p)) }),
    );
    let b = reg(
        b,
        s,
        CapSpec {
            name: BROWSER_DEVTOOLS_NETWORK_CLEAR,
            desc: "Clear the captured network request log for the target tab.",
            sig: "browser.devtools.network_clear(tab_id: integer, dry_run?: boolean): object",
            schema: tab_dry_schema(),
            ann: destructive(),
        },
        |st, p| Box::pin(async move { to_out(net::handle_network_clear(&st, &p)) }),
    );
    let b = reg(
        b,
        s,
        CapSpec {
            name: BROWSER_DEVTOOLS_NETWORK_THROTTLE,
            desc: "Apply simulated network bandwidth and latency throttling.",
            sig: "browser.devtools.network_throttle(tab_id: integer, profile?: string, dry_run?: boolean): object",
            schema: obj_schema(
                json!({ "tab_id": { "type": "integer" }, "profile": { "type": "string" }, "dry_run": { "type": "boolean" } }),
                &["tab_id"],
            ),
            ann: mutating(),
        },
        |st, p| Box::pin(async move { to_out(net::handle_network_throttle(&st, &p)) }),
    );
    reg(
        b,
        s,
        CapSpec {
            name: BROWSER_DEVTOOLS_NETWORK_INTERCEPT_ENABLE,
            desc: "Enable or disable network request interception for the tab.",
            sig: "browser.devtools.network_intercept_enable(tab_id: integer, enabled?: boolean, dry_run?: boolean): object",
            schema: obj_schema(
                json!({ "tab_id": { "type": "integer" }, "enabled": { "type": "boolean" }, "dry_run": { "type": "boolean" } }),
                &["tab_id"],
            ),
            ann: mutating(),
        },
        |st, p| Box::pin(async move { to_out(net::handle_network_intercept_enable(&st, &p)) }),
    )
}

fn reg_network_b<A: EngineAdapter + 'static>(
    b: InProcessProviderBuilder,
    s: &Arc<BrowserServerState<A>>,
) -> InProcessProviderBuilder {
    let b = reg(
        b,
        s,
        CapSpec {
            name: BROWSER_DEVTOOLS_NETWORK_MOCK_RESPONSE,
            desc: "Mock network responses for requests matching a URL pattern.",
            sig: "browser.devtools.network_mock_response(tab_id: integer, url_pattern: string, status_code?: integer, body?: string, headers?: object, dry_run?: boolean): object",
            schema: obj_schema(
                json!({ "tab_id": { "type": "integer" }, "url_pattern": { "type": "string" }, "status_code": { "type": "integer" }, "body": { "type": "string" }, "headers": { "type": "object" }, "dry_run": { "type": "boolean" } }),
                &["tab_id", "url_pattern"],
            ),
            ann: mutating(),
        },
        |st, p| Box::pin(async move { to_out(net::handle_network_mock_response(&st, &p)) }),
    );
    let b = reg(
        b,
        s,
        CapSpec {
            name: BROWSER_DEVTOOLS_NETWORK_BLOCK_URL,
            desc: "Block matching URL patterns in the network panel.",
            sig: "browser.devtools.network_block_url(tab_id: integer, url_pattern: string, dry_run?: boolean): object",
            schema: obj_schema(
                json!({ "tab_id": { "type": "integer" }, "url_pattern": { "type": "string" }, "dry_run": { "type": "boolean" } }),
                &["tab_id", "url_pattern"],
            ),
            ann: mutating(),
        },
        |st, p| Box::pin(async move { to_out(net::handle_network_block_url(&st, &p)) }),
    );
    let b = reg(
        b,
        s,
        CapSpec {
            name: BROWSER_DEVTOOLS_NETWORK_REPLAY_REQUEST,
            desc: "Replay a captured network request for debugging.",
            sig: "browser.devtools.network_replay_request(tab_id: integer, request_id?: string, dry_run?: boolean): object",
            schema: obj_schema(
                json!({ "tab_id": { "type": "integer" }, "request_id": { "type": "string" }, "dry_run": { "type": "boolean" } }),
                &["tab_id"],
            ),
            ann: mutating(),
        },
        |st, p| Box::pin(async move { to_out(net::handle_network_replay_request(&st, &p)) }),
    );
    let b = reg(
        b,
        s,
        CapSpec {
            name: BROWSER_DEVTOOLS_NETWORK_EXPORT_HAR,
            desc: "Export captured network traffic as a HAR archive object.",
            sig: "browser.devtools.network_export_har(tab_id: integer): object",
            schema: tab_schema(),
            ann: read_only(),
        },
        |st, p| Box::pin(async move { to_out(net::handle_network_export_har(&st, &p)) }),
    );
    reg(
        b,
        s,
        CapSpec {
            name: BROWSER_DEVTOOLS_NETWORK_COPY_AS_CURL,
            desc: "Format a captured network request as a cURL command.",
            sig: "browser.devtools.network_copy_as_curl(tab_id: integer, request_id?: string): object",
            schema: obj_schema(
                json!({ "tab_id": { "type": "integer" }, "request_id": { "type": "string" } }),
                &["tab_id"],
            ),
            ann: read_only(),
        },
        |st, p| Box::pin(async move { to_out(net::handle_network_copy_as_curl(&st, &p)) }),
    )
}

fn reg_dom_css_a<A: EngineAdapter + 'static>(
    b: InProcessProviderBuilder,
    s: &Arc<BrowserServerState<A>>,
) -> InProcessProviderBuilder {
    let sel_schema = || {
        obj_schema(
            json!({ "tab_id": { "type": "integer" }, "selector": { "type": "string" } }),
            &["tab_id"],
        )
    };
    let sel_dry = || {
        obj_schema(
            json!({ "tab_id": { "type": "integer" }, "selector": { "type": "string" }, "dry_run": { "type": "boolean" } }),
            &["tab_id"],
        )
    };
    let b = reg(
        b,
        s,
        CapSpec {
            name: BROWSER_DEVTOOLS_DOM_INSPECT,
            desc: "Inspect live DOM nodes and their attributes.",
            sig: "browser.devtools.dom_inspect(tab_id: integer, selector?: string): object",
            schema: sel_schema(),
            ann: read_only(),
        },
        |st, p| Box::pin(async move { to_out(dcs::handle_dom_inspect(&st, &p)) }),
    );
    let b = reg(
        b,
        s,
        CapSpec {
            name: BROWSER_DEVTOOLS_DOM_EDIT,
            desc: "Edit DOM node attributes or structure for debugging.",
            sig: "browser.devtools.dom_edit(tab_id: integer, selector?: string, dry_run?: boolean): object",
            schema: sel_dry(),
            ann: mutating(),
        },
        |st, p| Box::pin(async move { to_out(dcs::handle_dom_edit(&st, &p)) }),
    );
    let b = reg(
        b,
        s,
        CapSpec {
            name: BROWSER_DEVTOOLS_CSS_INSPECT,
            desc: "Inspect computed and matched CSS rules for an element.",
            sig: "browser.devtools.css_inspect(tab_id: integer, selector?: string): object",
            schema: sel_schema(),
            ann: read_only(),
        },
        |st, p| Box::pin(async move { to_out(dcs::handle_css_inspect(&st, &p)) }),
    );
    let b = reg(
        b,
        s,
        CapSpec {
            name: BROWSER_DEVTOOLS_CSS_EDIT,
            desc: "Modify CSS declarations live for debugging.",
            sig: "browser.devtools.css_edit(tab_id: integer, selector?: string, dry_run?: boolean): object",
            schema: sel_dry(),
            ann: mutating(),
        },
        |st, p| Box::pin(async move { to_out(dcs::handle_css_edit(&st, &p)) }),
    );
    let b = reg(
        b,
        s,
        CapSpec {
            name: BROWSER_DEVTOOLS_STORAGE_INSPECT,
            desc: "Inspect localStorage, sessionStorage, and IndexedDB entries.",
            sig: "browser.devtools.storage_inspect(tab_id: integer): object",
            schema: tab_schema(),
            ann: read_only(),
        },
        |st, p| Box::pin(async move { to_out(dcs::handle_storage_inspect(&st, &p)) }),
    );
    reg(
        b,
        s,
        CapSpec {
            name: BROWSER_DEVTOOLS_STORAGE_CLEAR,
            desc: "Clear origin storage for the target tab.",
            sig: "browser.devtools.storage_clear(tab_id: integer, dry_run?: boolean): object",
            schema: tab_dry_schema(),
            ann: destructive(),
        },
        |st, p| Box::pin(async move { to_out(dcs::handle_storage_clear(&st, &p)) }),
    )
}

fn reg_storage_sec_a<A: EngineAdapter + 'static>(
    b: InProcessProviderBuilder,
    s: &Arc<BrowserServerState<A>>,
) -> InProcessProviderBuilder {
    let b = reg(
        b,
        s,
        CapSpec {
            name: BROWSER_DEVTOOLS_APP_INDEXEDDB_INSPECT,
            desc: "Inspect IndexedDB databases, object stores, and records.",
            sig: "browser.devtools.app_indexeddb_inspect(tab_id: integer): object",
            schema: tab_schema(),
            ann: read_only(),
        },
        |st, p| Box::pin(async move { to_out(dcs::handle_app_indexeddb_inspect(&st, &p)) }),
    );
    let b = reg(
        b,
        s,
        CapSpec {
            name: BROWSER_DEVTOOLS_APP_CACHE_STORAGE_INSPECT,
            desc: "Inspect Cache Storage entries for the current origin.",
            sig: "browser.devtools.app_cache_storage_inspect(tab_id: integer): object",
            schema: tab_schema(),
            ann: read_only(),
        },
        |st, p| Box::pin(async move { to_out(dcs::handle_app_cache_storage_inspect(&st, &p)) }),
    );
    let b = reg(
        b,
        s,
        CapSpec {
            name: BROWSER_DEVTOOLS_APP_MANIFEST_INSPECT,
            desc: "Inspect the web app manifest and its validation warnings.",
            sig: "browser.devtools.app_manifest_inspect(tab_id: integer): object",
            schema: tab_schema(),
            ann: read_only(),
        },
        |st, p| Box::pin(async move { to_out(dcs::handle_app_manifest_inspect(&st, &p)) }),
    );
    let b = reg(
        b,
        s,
        CapSpec {
            name: BROWSER_DEVTOOLS_APP_STORAGE_EDIT,
            desc: "Edit origin storage entries for the target tab.",
            sig: "browser.devtools.app_storage_edit(tab_id: integer, key?: string, value?: string, dry_run?: boolean): object",
            schema: obj_schema(
                json!({ "tab_id": { "type": "integer" }, "key": { "type": "string" }, "value": { "type": "string" }, "dry_run": { "type": "boolean" } }),
                &["tab_id"],
            ),
            ann: mutating(),
        },
        |st, p| Box::pin(async move { to_out(dcs::handle_app_storage_edit(&st, &p)) }),
    );
    let b = reg(
        b,
        s,
        CapSpec {
            name: BROWSER_DEVTOOLS_SECURITY_CERT_PANEL,
            desc: "Inspect TLS certificate and connection security details.",
            sig: "browser.devtools.security_cert_panel(tab_id: integer): object",
            schema: tab_schema(),
            ann: read_only(),
        },
        |st, p| Box::pin(async move { to_out(dcs::handle_security_cert_panel(&st, &p)) }),
    );
    reg(
        b,
        s,
        CapSpec {
            name: BROWSER_DEVTOOLS_A11Y_CONTRAST_AUDIT,
            desc: "Audit text and UI color contrast ratios on the page.",
            sig: "browser.devtools.a11y_contrast_audit(tab_id: integer): object",
            schema: tab_schema(),
            ann: read_only(),
        },
        |st, p| Box::pin(async move { to_out(dcs::handle_a11y_contrast_audit(&st, &p)) }),
    )
}
