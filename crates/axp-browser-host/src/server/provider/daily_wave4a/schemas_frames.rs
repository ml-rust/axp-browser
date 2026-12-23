//! Schema registration for Wave 4a `browser.frames.*` capabilities (25 ops).

use std::sync::Arc;

use axp_browser_proto::{
    BROWSER_FRAMES_CHILD_WINDOW_CLOSE, BROWSER_FRAMES_CHILD_WINDOW_FOCUS,
    BROWSER_FRAMES_CHILD_WINDOW_INSPECT, BROWSER_FRAMES_CHILD_WINDOW_LIST,
    BROWSER_FRAMES_IFRAME_EVALUATE, BROWSER_FRAMES_IFRAME_FOCUS, BROWSER_FRAMES_IFRAME_INSPECT,
    BROWSER_FRAMES_IFRAME_LIST, BROWSER_FRAMES_POPUP_ALLOW_ORIGIN,
    BROWSER_FRAMES_POPUP_BLOCK_ORIGIN, BROWSER_FRAMES_POPUP_LIST_BLOCKED,
    BROWSER_FRAMES_POPUP_OPEN_BLOCKED, BROWSER_FRAMES_SERVICE_WORKER_BYPASS_FOR_NETWORK,
    BROWSER_FRAMES_SERVICE_WORKER_INSPECT, BROWSER_FRAMES_SERVICE_WORKER_LIST,
    BROWSER_FRAMES_SERVICE_WORKER_UNREGISTER, BROWSER_FRAMES_SERVICE_WORKER_UPDATE,
    BROWSER_FRAMES_SHADOW_DOM_EVALUATE, BROWSER_FRAMES_SHADOW_DOM_FOCUS,
    BROWSER_FRAMES_SHADOW_DOM_INSPECT, BROWSER_FRAMES_SHADOW_DOM_LIST,
    BROWSER_FRAMES_SSE_INSPECT_EVENTS, BROWSER_FRAMES_SSE_LIST,
    BROWSER_FRAMES_WEBSOCKET_INSPECT_FRAMES, BROWSER_FRAMES_WEBSOCKET_LIST,
};
use axp_core::{InProcessOutput, InProcessProviderBuilder};
use axp_proto::CapabilityAnnotations;
use serde_json::{Value, json};

use crate::adapter::EngineAdapter;
use crate::server::provider::daily_wave4a::frames;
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

fn tab_schema() -> Value {
    obj_schema(json!({ "tab_id": { "type": "string" } }), &[])
}

fn reg<A: EngineAdapter + 'static>(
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
                let res = frames::dispatch_frames(&st, name, &params)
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

/// Register all 25 `browser.frames.*` capabilities on `builder`.
pub(super) fn register_frames_schemas<A: EngineAdapter + 'static>(
    builder: InProcessProviderBuilder,
    state: &Arc<BrowserServerState<A>>,
) -> InProcessProviderBuilder {
    let builder = register_iframes(builder, state);
    let builder = register_shadow_dom(builder, state);
    let builder = register_popups(builder, state);
    let builder = register_child_windows(builder, state);
    let builder = register_service_workers(builder, state);
    register_streams(builder, state)
}

fn register_iframes<A: EngineAdapter + 'static>(
    builder: InProcessProviderBuilder,
    state: &Arc<BrowserServerState<A>>,
) -> InProcessProviderBuilder {
    let b = reg(
        builder,
        state,
        CapSpec {
            name: BROWSER_FRAMES_IFRAME_LIST,
            desc: "List all iframes attached to the current page.",
            sig: "browser.frames.iframe_list(tab_id?)",
            schema: tab_schema(),
            ann: read_only(),
        },
    );
    let b = reg(
        b,
        state,
        CapSpec {
            name: BROWSER_FRAMES_IFRAME_FOCUS,
            desc: "Switch interaction context to a specific iframe.",
            sig: "browser.frames.iframe_focus(tab_id?, iframe_id?, dry_run?)",
            schema: obj_schema(
                json!({
                    "tab_id": { "type": "string" },
                    "iframe_id": { "type": "string" },
                    "dry_run": { "type": "boolean" },
                }),
                &[],
            ),
            ann: mutating(),
        },
    );
    let b = reg(
        b,
        state,
        CapSpec {
            name: BROWSER_FRAMES_IFRAME_INSPECT,
            desc: "Inspect the URL, origin, sandbox flags, and summary of an iframe.",
            sig: "browser.frames.iframe_inspect(tab_id?, iframe_id?)",
            schema: obj_schema(
                json!({
                    "tab_id": { "type": "string" },
                    "iframe_id": { "type": "string" },
                }),
                &[],
            ),
            ann: read_only(),
        },
    );
    reg(
        b,
        state,
        CapSpec {
            name: BROWSER_FRAMES_IFRAME_EVALUATE,
            desc: "Evaluate a script expression inside an iframe.",
            sig: "browser.frames.iframe_evaluate(tab_id?, iframe_id?, expression?, dry_run?)",
            schema: obj_schema(
                json!({
                    "tab_id": { "type": "string" },
                    "iframe_id": { "type": "string" },
                    "expression": { "type": "string" },
                    "dry_run": { "type": "boolean" },
                }),
                &[],
            ),
            ann: mutating(),
        },
    )
}

fn register_shadow_dom<A: EngineAdapter + 'static>(
    builder: InProcessProviderBuilder,
    state: &Arc<BrowserServerState<A>>,
) -> InProcessProviderBuilder {
    let b = reg(
        builder,
        state,
        CapSpec {
            name: BROWSER_FRAMES_SHADOW_DOM_LIST,
            desc: "List shadow roots present in the current document.",
            sig: "browser.frames.shadow_dom_list(tab_id?)",
            schema: tab_schema(),
            ann: read_only(),
        },
    );
    let b = reg(
        b,
        state,
        CapSpec {
            name: BROWSER_FRAMES_SHADOW_DOM_FOCUS,
            desc: "Scope interaction and queries to a specific shadow root.",
            sig: "browser.frames.shadow_dom_focus(tab_id?, shadow_root_id?, dry_run?)",
            schema: obj_schema(
                json!({
                    "tab_id": { "type": "string" },
                    "shadow_root_id": { "type": "string" },
                    "dry_run": { "type": "boolean" },
                }),
                &[],
            ),
            ann: mutating(),
        },
    );
    let b = reg(
        b,
        state,
        CapSpec {
            name: BROWSER_FRAMES_SHADOW_DOM_INSPECT,
            desc: "Inspect the mode, host element, and subtree of a shadow root.",
            sig: "browser.frames.shadow_dom_inspect(tab_id?, shadow_root_id?)",
            schema: obj_schema(
                json!({
                    "tab_id": { "type": "string" },
                    "shadow_root_id": { "type": "string" },
                }),
                &[],
            ),
            ann: read_only(),
        },
    );
    reg(
        b,
        state,
        CapSpec {
            name: BROWSER_FRAMES_SHADOW_DOM_EVALUATE,
            desc: "Evaluate a script expression within a shadow root.",
            sig: "browser.frames.shadow_dom_evaluate(tab_id?, shadow_root_id?, expression?, dry_run?)",
            schema: obj_schema(
                json!({
                    "tab_id": { "type": "string" },
                    "shadow_root_id": { "type": "string" },
                    "expression": { "type": "string" },
                    "dry_run": { "type": "boolean" },
                }),
                &[],
            ),
            ann: mutating(),
        },
    )
}

fn register_popups<A: EngineAdapter + 'static>(
    builder: InProcessProviderBuilder,
    state: &Arc<BrowserServerState<A>>,
) -> InProcessProviderBuilder {
    let b = reg(
        builder,
        state,
        CapSpec {
            name: BROWSER_FRAMES_POPUP_LIST_BLOCKED,
            desc: "List popups blocked by the popup blocker for the current tab.",
            sig: "browser.frames.popup_list_blocked(tab_id?)",
            schema: tab_schema(),
            ann: read_only(),
        },
    );
    let b = reg(
        b,
        state,
        CapSpec {
            name: BROWSER_FRAMES_POPUP_ALLOW_ORIGIN,
            desc: "Allow popups for a specified origin.",
            sig: "browser.frames.popup_allow_origin(tab_id?, origin?, dry_run?)",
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
    );
    let b = reg(
        b,
        state,
        CapSpec {
            name: BROWSER_FRAMES_POPUP_BLOCK_ORIGIN,
            desc: "Block popups from a specified origin.",
            sig: "browser.frames.popup_block_origin(tab_id?, origin?, dry_run?)",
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
    );
    reg(
        b,
        state,
        CapSpec {
            name: BROWSER_FRAMES_POPUP_OPEN_BLOCKED,
            desc: "Open a blocked popup URL.",
            sig: "browser.frames.popup_open_blocked(tab_id?, url?, dry_run?)",
            schema: obj_schema(
                json!({
                    "tab_id": { "type": "string" },
                    "url": { "type": "string" },
                    "dry_run": { "type": "boolean" },
                }),
                &[],
            ),
            ann: mutating(),
        },
    )
}

fn register_child_windows<A: EngineAdapter + 'static>(
    builder: InProcessProviderBuilder,
    state: &Arc<BrowserServerState<A>>,
) -> InProcessProviderBuilder {
    let b = reg(
        builder,
        state,
        CapSpec {
            name: BROWSER_FRAMES_CHILD_WINDOW_LIST,
            desc: "List child windows opened via window.open from the current tab.",
            sig: "browser.frames.child_window_list(tab_id?)",
            schema: tab_schema(),
            ann: read_only(),
        },
    );
    let b = reg(
        b,
        state,
        CapSpec {
            name: BROWSER_FRAMES_CHILD_WINDOW_INSPECT,
            desc: "Inspect the URL, opener relationship, and dimensions of a child window.",
            sig: "browser.frames.child_window_inspect(tab_id?, window_id?)",
            schema: obj_schema(
                json!({
                    "tab_id": { "type": "string" },
                    "window_id": { "type": "string" },
                }),
                &[],
            ),
            ann: read_only(),
        },
    );
    let b = reg(
        b,
        state,
        CapSpec {
            name: BROWSER_FRAMES_CHILD_WINDOW_FOCUS,
            desc: "Focus a tracked child window.",
            sig: "browser.frames.child_window_focus(tab_id?, window_id?, dry_run?)",
            schema: obj_schema(
                json!({
                    "tab_id": { "type": "string" },
                    "window_id": { "type": "string" },
                    "dry_run": { "type": "boolean" },
                }),
                &[],
            ),
            ann: mutating(),
        },
    );
    reg(
        b,
        state,
        CapSpec {
            name: BROWSER_FRAMES_CHILD_WINDOW_CLOSE,
            desc: "Close a tracked child window.",
            sig: "browser.frames.child_window_close(tab_id?, window_id?, dry_run?)",
            schema: obj_schema(
                json!({
                    "tab_id": { "type": "string" },
                    "window_id": { "type": "string" },
                    "dry_run": { "type": "boolean" },
                }),
                &[],
            ),
            ann: mutating(),
        },
    )
}

fn register_service_workers<A: EngineAdapter + 'static>(
    builder: InProcessProviderBuilder,
    state: &Arc<BrowserServerState<A>>,
) -> InProcessProviderBuilder {
    let b = reg(
        builder,
        state,
        CapSpec {
            name: BROWSER_FRAMES_SERVICE_WORKER_LIST,
            desc: "List registered Service Workers for the active origin or profile.",
            sig: "browser.frames.service_worker_list(tab_id?)",
            schema: tab_schema(),
            ann: read_only(),
        },
    );
    let b = reg(
        b,
        state,
        CapSpec {
            name: BROWSER_FRAMES_SERVICE_WORKER_INSPECT,
            desc: "Inspect the scope, script URL, and lifecycle state of a Service Worker.",
            sig: "browser.frames.service_worker_inspect(tab_id?, scope?)",
            schema: obj_schema(
                json!({
                    "tab_id": { "type": "string" },
                    "scope": { "type": "string" },
                }),
                &[],
            ),
            ann: read_only(),
        },
    );
    let b = reg(
        b,
        state,
        CapSpec {
            name: BROWSER_FRAMES_SERVICE_WORKER_UNREGISTER,
            desc: "Unregister a Service Worker for its scope.",
            sig: "browser.frames.service_worker_unregister(tab_id?, scope?, dry_run?)",
            schema: obj_schema(
                json!({
                    "tab_id": { "type": "string" },
                    "scope": { "type": "string" },
                    "dry_run": { "type": "boolean" },
                }),
                &[],
            ),
            ann: mutating(),
        },
    );
    let b = reg(
        b,
        state,
        CapSpec {
            name: BROWSER_FRAMES_SERVICE_WORKER_UPDATE,
            desc: "Trigger an update check for a registered Service Worker.",
            sig: "browser.frames.service_worker_update(tab_id?, scope?, dry_run?)",
            schema: obj_schema(
                json!({
                    "tab_id": { "type": "string" },
                    "scope": { "type": "string" },
                    "dry_run": { "type": "boolean" },
                }),
                &[],
            ),
            ann: mutating(),
        },
    );
    reg(
        b,
        state,
        CapSpec {
            name: BROWSER_FRAMES_SERVICE_WORKER_BYPASS_FOR_NETWORK,
            desc: "Toggle bypassing the Service Worker to fetch directly from the network.",
            sig: "browser.frames.service_worker_bypass_for_network(tab_id?, enabled?, dry_run?)",
            schema: obj_schema(
                json!({
                    "tab_id": { "type": "string" },
                    "enabled": { "type": "boolean" },
                    "dry_run": { "type": "boolean" },
                }),
                &[],
            ),
            ann: mutating(),
        },
    )
}

fn register_streams<A: EngineAdapter + 'static>(
    builder: InProcessProviderBuilder,
    state: &Arc<BrowserServerState<A>>,
) -> InProcessProviderBuilder {
    let b = reg(
        builder,
        state,
        CapSpec {
            name: BROWSER_FRAMES_WEBSOCKET_LIST,
            desc: "List active WebSocket connections for the current tab.",
            sig: "browser.frames.websocket_list(tab_id?)",
            schema: tab_schema(),
            ann: read_only(),
        },
    );
    let b = reg(
        b,
        state,
        CapSpec {
            name: BROWSER_FRAMES_WEBSOCKET_INSPECT_FRAMES,
            desc: "Inspect live sent and received frames on a WebSocket connection.",
            sig: "browser.frames.websocket_inspect_frames(tab_id?, connection_id?)",
            schema: obj_schema(
                json!({
                    "tab_id": { "type": "string" },
                    "connection_id": { "type": "string" },
                }),
                &[],
            ),
            ann: read_only(),
        },
    );
    let b = reg(
        b,
        state,
        CapSpec {
            name: BROWSER_FRAMES_SSE_LIST,
            desc: "List active Server-Sent Events streams for the current tab.",
            sig: "browser.frames.sse_list(tab_id?)",
            schema: tab_schema(),
            ann: read_only(),
        },
    );
    reg(
        b,
        state,
        CapSpec {
            name: BROWSER_FRAMES_SSE_INSPECT_EVENTS,
            desc: "Inspect live events received on a Server-Sent Events stream.",
            sig: "browser.frames.sse_inspect_events(tab_id?, stream_id?)",
            schema: obj_schema(
                json!({
                    "tab_id": { "type": "string" },
                    "stream_id": { "type": "string" },
                }),
                &[],
            ),
            ann: read_only(),
        },
    )
}
