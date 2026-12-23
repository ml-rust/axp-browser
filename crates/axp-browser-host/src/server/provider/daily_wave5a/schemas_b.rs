//! Schema registration for Wave 5a `diagnostics` (12), `collaboration` (8),
//! `ai` (9), and `permissions` (5) capabilities (34 total).

use std::sync::Arc;

use axp_browser_proto::{
    BROWSER_AI_ACTIVITY_LOG_READ, BROWSER_AI_APPROVAL_QUEUE_LIST, BROWSER_AI_AUDIT_TRAIL_INSPECT,
    BROWSER_AI_COMPARE_TABS, BROWSER_AI_CONFIGURE_PROVIDERS, BROWSER_AI_EXPLAIN,
    BROWSER_AI_EXTRACT_STRUCTURED, BROWSER_AI_SUMMARIZE, BROWSER_AI_TRANSLATE,
    BROWSER_COLLABORATION_CONTROL_HANDOVER, BROWSER_COLLABORATION_CONTROL_OBSERVE,
    BROWSER_COLLABORATION_CONTROL_PAUSE, BROWSER_COLLABORATION_CONTROL_RESUME,
    BROWSER_COLLABORATION_CONTROL_REVOKE, BROWSER_COLLABORATION_CONTROL_STATUS,
    BROWSER_COLLABORATION_CRASH_RECOVER, BROWSER_COLLABORATION_SESSION_RESTORE,
    BROWSER_DIAGNOSTICS_CRASH_REPORT_INSPECT, BROWSER_DIAGNOSTICS_CRASH_REPORTS_LIST,
    BROWSER_DIAGNOSTICS_DNS_CACHE_FLUSH, BROWSER_DIAGNOSTICS_FLAGS_LIST,
    BROWSER_DIAGNOSTICS_FLAGS_SET, BROWSER_DIAGNOSTICS_GPU_INFO_INSPECT,
    BROWSER_DIAGNOSTICS_NEW_TAB_PAGE_CONFIGURE, BROWSER_DIAGNOSTICS_STARTUP_BEHAVIOR_READ,
    BROWSER_DIAGNOSTICS_STARTUP_BEHAVIOR_SET, BROWSER_DIAGNOSTICS_TASK_MANAGER_INSPECT_PROCESS,
    BROWSER_DIAGNOSTICS_TASK_MANAGER_KILL_PROCESS, BROWSER_DIAGNOSTICS_TASK_MANAGER_LIST,
    BROWSER_PERMISSIONS_GRANT, BROWSER_PERMISSIONS_INSPECT, BROWSER_PERMISSIONS_LIST,
    BROWSER_PERMISSIONS_RESET, BROWSER_PERMISSIONS_REVOKE,
};
use axp_core::{InProcessOutput, InProcessProviderBuilder};
use axp_proto::CapabilityAnnotations;
use serde_json::{Value, json};

use crate::adapter::EngineAdapter;
use crate::server::provider::daily_wave5a::{ai_perms, diagnostics_collab};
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

fn reg_diag_collab<A: EngineAdapter + 'static>(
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
                let res = diagnostics_collab::dispatch_diag_collab(&st, name, &params)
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

fn reg_ai_perms<A: EngineAdapter + 'static>(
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
                let res = ai_perms::dispatch_ai_perms(&st, name, &params)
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

/// Register all 34 `diagnostics`, `collaboration`, `ai`, and `permissions` capabilities.
pub(super) fn register_wave5a_schemas_b<A: EngineAdapter + 'static>(
    builder: InProcessProviderBuilder,
    state: &Arc<BrowserServerState<A>>,
) -> InProcessProviderBuilder {
    let builder = register_diagnostics_tasks(builder, state);
    let builder = register_diagnostics_system(builder, state);
    let builder = register_collaboration(builder, state);
    let builder = register_ai(builder, state);
    register_permissions(builder, state)
}

fn register_diagnostics_tasks<A: EngineAdapter + 'static>(
    builder: InProcessProviderBuilder,
    state: &Arc<BrowserServerState<A>>,
) -> InProcessProviderBuilder {
    let specs = vec![
        CapSpec {
            name: BROWSER_DIAGNOSTICS_TASK_MANAGER_LIST,
            desc: "List browser processes shown in the task manager.",
            sig: "() -> {processes, count}",
            schema: obj_schema(json!({}), &[]),
            ann: read_only(),
        },
        CapSpec {
            name: BROWSER_DIAGNOSTICS_TASK_MANAGER_INSPECT_PROCESS,
            desc: "Inspect resource metrics for a browser process.",
            sig: "(pid) -> {pid, kind, status}",
            schema: obj_schema(json!({ "pid": { "type": "integer" } }), &["pid"]),
            ann: read_only(),
        },
        CapSpec {
            name: BROWSER_DIAGNOSTICS_TASK_MANAGER_KILL_PROCESS,
            desc: "Terminate a browser process via the task manager.",
            sig: "(pid, dry_run?) -> {pid, killed, dry_run}",
            schema: obj_schema(
                json!({ "pid": { "type": "integer" }, "dry_run": { "type": "boolean" } }),
                &["pid"],
            ),
            ann: mutating(),
        },
        CapSpec {
            name: BROWSER_DIAGNOSTICS_FLAGS_LIST,
            desc: "List available browser feature flags and their values.",
            sig: "() -> {flags}",
            schema: obj_schema(json!({}), &[]),
            ann: read_only(),
        },
        CapSpec {
            name: BROWSER_DIAGNOSTICS_FLAGS_SET,
            desc: "Set a browser feature flag value.",
            sig: "(flag, value, dry_run?) -> {flag, value, dry_run}",
            schema: obj_schema(
                json!({
                    "flag": { "type": "string" },
                    "value": {},
                    "dry_run": { "type": "boolean" }
                }),
                &["flag", "value"],
            ),
            ann: mutating(),
        },
        CapSpec {
            name: BROWSER_DIAGNOSTICS_CRASH_REPORTS_LIST,
            desc: "List recorded browser crash reports.",
            sig: "() -> {reports, count}",
            schema: obj_schema(json!({}), &[]),
            ann: read_only(),
        },
    ];
    specs
        .into_iter()
        .fold(builder, |b, s| reg_diag_collab(b, state, s))
}

fn register_diagnostics_system<A: EngineAdapter + 'static>(
    builder: InProcessProviderBuilder,
    state: &Arc<BrowserServerState<A>>,
) -> InProcessProviderBuilder {
    let specs = vec![
        CapSpec {
            name: BROWSER_DIAGNOSTICS_CRASH_REPORT_INSPECT,
            desc: "Inspect details of a specific crash report.",
            sig: "(id) -> {report}",
            schema: obj_schema(json!({ "id": { "type": "string" } }), &["id"]),
            ann: read_only(),
        },
        CapSpec {
            name: BROWSER_DIAGNOSTICS_GPU_INFO_INSPECT,
            desc: "Inspect GPU and graphics backend information.",
            sig: "() -> {backend, hardware_accelerated, status}",
            schema: obj_schema(json!({}), &[]),
            ann: read_only(),
        },
        CapSpec {
            name: BROWSER_DIAGNOSTICS_DNS_CACHE_FLUSH,
            desc: "Flush the browser DNS cache.",
            sig: "(dry_run?) -> {flushed, dry_run, at_ms}",
            schema: obj_schema(json!({ "dry_run": { "type": "boolean" } }), &[]),
            ann: mutating(),
        },
        CapSpec {
            name: BROWSER_DIAGNOSTICS_STARTUP_BEHAVIOR_READ,
            desc: "Read the configured browser startup behavior.",
            sig: "() -> {startup_behavior}",
            schema: obj_schema(json!({}), &[]),
            ann: read_only(),
        },
        CapSpec {
            name: BROWSER_DIAGNOSTICS_STARTUP_BEHAVIOR_SET,
            desc: "Set the browser startup behavior and optional URLs.",
            sig: "(mode, urls?, dry_run?) -> {startup_behavior, dry_run}",
            schema: obj_schema(
                json!({
                    "mode": { "type": "string" },
                    "urls": { "type": "array", "items": { "type": "string" } },
                    "dry_run": { "type": "boolean" }
                }),
                &["mode"],
            ),
            ann: mutating(),
        },
        CapSpec {
            name: BROWSER_DIAGNOSTICS_NEW_TAB_PAGE_CONFIGURE,
            desc: "Configure new tab page layout and preferences.",
            sig: "(layout?, show_shortcuts?, show_feed?, dry_run?) -> {new_tab_page, dry_run}",
            schema: obj_schema(
                json!({
                    "layout": { "type": "string" },
                    "show_shortcuts": { "type": "boolean" },
                    "show_feed": { "type": "boolean" },
                    "dry_run": { "type": "boolean" }
                }),
                &[],
            ),
            ann: mutating(),
        },
    ];
    specs
        .into_iter()
        .fold(builder, |b, s| reg_diag_collab(b, state, s))
}

fn register_collaboration<A: EngineAdapter + 'static>(
    builder: InProcessProviderBuilder,
    state: &Arc<BrowserServerState<A>>,
) -> InProcessProviderBuilder {
    let reason_schema = obj_schema(
        json!({ "reason": { "type": "string" }, "dry_run": { "type": "boolean" } }),
        &[],
    );
    let specs = vec![
        CapSpec {
            name: BROWSER_COLLABORATION_SESSION_RESTORE,
            desc: "Restore a previous browsing session.",
            sig: "(dry_run?) -> {restorable_closed_tabs, open_tabs, dry_run}",
            schema: obj_schema(json!({ "dry_run": { "type": "boolean" } }), &[]),
            ann: mutating(),
        },
        CapSpec {
            name: BROWSER_COLLABORATION_CRASH_RECOVER,
            desc: "Recover tabs and state after a browser crash.",
            sig: "(dry_run?) -> {recovered, closed_tabs_available, active_tabs, dry_run}",
            schema: obj_schema(json!({ "dry_run": { "type": "boolean" } }), &[]),
            ann: mutating(),
        },
        CapSpec {
            name: BROWSER_COLLABORATION_CONTROL_STATUS,
            desc: "Read the current human and agent control status.",
            sig: "() -> {owner, mode, tab_count}",
            schema: obj_schema(json!({}), &[]),
            ann: read_only(),
        },
        CapSpec {
            name: BROWSER_COLLABORATION_CONTROL_PAUSE,
            desc: "Pause automated control of the browser session.",
            sig: "(reason?, dry_run?) -> {mode, reason, dry_run}",
            schema: reason_schema.clone(),
            ann: mutating(),
        },
        CapSpec {
            name: BROWSER_COLLABORATION_CONTROL_HANDOVER,
            desc: "Hand control of the browser session to the user.",
            sig: "(reason?, dry_run?) -> {mode, reason, dry_run}",
            schema: reason_schema.clone(),
            ann: mutating(),
        },
        CapSpec {
            name: BROWSER_COLLABORATION_CONTROL_OBSERVE,
            desc: "Enter observe-only mode on the browser session.",
            sig: "(reason?, dry_run?) -> {mode, reason, dry_run}",
            schema: reason_schema.clone(),
            ann: mutating(),
        },
        CapSpec {
            name: BROWSER_COLLABORATION_CONTROL_RESUME,
            desc: "Resume automated control of the browser session.",
            sig: "(reason?, dry_run?) -> {mode, reason, dry_run}",
            schema: reason_schema.clone(),
            ann: mutating(),
        },
        CapSpec {
            name: BROWSER_COLLABORATION_CONTROL_REVOKE,
            desc: "Revoke automated control grants for the session.",
            sig: "(reason?, dry_run?) -> {mode, reason, dry_run}",
            schema: reason_schema,
            ann: mutating(),
        },
    ];
    specs
        .into_iter()
        .fold(builder, |b, s| reg_diag_collab(b, state, s))
}

fn register_ai<A: EngineAdapter + 'static>(
    builder: InProcessProviderBuilder,
    state: &Arc<BrowserServerState<A>>,
) -> InProcessProviderBuilder {
    let tab_text_schema = obj_schema(
        json!({ "tab_id": { "type": "integer" }, "text": { "type": "string" } }),
        &[],
    );
    let specs = vec![
        CapSpec {
            name: BROWSER_AI_SUMMARIZE,
            desc: "Summarize the current page or selected content.",
            sig: "(tab_id?, text?) -> {op, tab_id, url, status}",
            schema: tab_text_schema.clone(),
            ann: read_only(),
        },
        CapSpec {
            name: BROWSER_AI_EXPLAIN,
            desc: "Explain the current page or selected content.",
            sig: "(tab_id?, text?) -> {op, tab_id, url, status}",
            schema: tab_text_schema,
            ann: read_only(),
        },
        CapSpec {
            name: BROWSER_AI_TRANSLATE,
            desc: "Translate the current page or selected content.",
            sig: "(target_language, tab_id?) -> {tab_id, url, target_language, status}",
            schema: obj_schema(
                json!({
                    "target_language": { "type": "string" },
                    "tab_id": { "type": "integer" }
                }),
                &["target_language"],
            ),
            ann: read_only(),
        },
        CapSpec {
            name: BROWSER_AI_COMPARE_TABS,
            desc: "Compare content across multiple open browser tabs.",
            sig: "(tab_ids?) -> {tabs, count, status}",
            schema: obj_schema(
                json!({ "tab_ids": { "type": "array", "items": { "type": "integer" } } }),
                &[],
            ),
            ann: read_only(),
        },
        CapSpec {
            name: BROWSER_AI_EXTRACT_STRUCTURED,
            desc: "Extract structured data from the current page.",
            sig: "(tab_id?, schema?) -> {tab_id, url, schema, status}",
            schema: obj_schema(
                json!({ "tab_id": { "type": "integer" }, "schema": {} }),
                &[],
            ),
            ann: read_only(),
        },
        CapSpec {
            name: BROWSER_AI_CONFIGURE_PROVIDERS,
            desc: "Configure AI provider endpoints and preferences.",
            sig: "(providers, dry_run?) -> {providers, dry_run}",
            schema: obj_schema(
                json!({ "providers": {}, "dry_run": { "type": "boolean" } }),
                &["providers"],
            ),
            ann: mutating(),
        },
        CapSpec {
            name: BROWSER_AI_ACTIVITY_LOG_READ,
            desc: "Read the AI assistant activity log entries.",
            sig: "() -> {entries, count}",
            schema: obj_schema(json!({}), &[]),
            ann: read_only(),
        },
        CapSpec {
            name: BROWSER_AI_AUDIT_TRAIL_INSPECT,
            desc: "Inspect the AI assistant audit trail events.",
            sig: "() -> {events, count}",
            schema: obj_schema(json!({}), &[]),
            ann: read_only(),
        },
        CapSpec {
            name: BROWSER_AI_APPROVAL_QUEUE_LIST,
            desc: "List pending AI approval queue items.",
            sig: "() -> {items, count}",
            schema: obj_schema(json!({}), &[]),
            ann: read_only(),
        },
    ];
    specs
        .into_iter()
        .fold(builder, |b, s| reg_ai_perms(b, state, s))
}

fn register_permissions<A: EngineAdapter + 'static>(
    builder: InProcessProviderBuilder,
    state: &Arc<BrowserServerState<A>>,
) -> InProcessProviderBuilder {
    let specs = vec![
        CapSpec {
            name: BROWSER_PERMISSIONS_LIST,
            desc: "List site permissions across origins.",
            sig: "(origin?) -> {permissions, count}",
            schema: obj_schema(json!({ "origin": { "type": "string" } }), &[]),
            ann: read_only(),
        },
        CapSpec {
            name: BROWSER_PERMISSIONS_INSPECT,
            desc: "Inspect a site permission by key or origin.",
            sig: "(key?, origin?, permission?) -> {key, permission}",
            schema: obj_schema(
                json!({
                    "key": { "type": "string" },
                    "origin": { "type": "string" },
                    "permission": { "type": "string" }
                }),
                &[],
            ),
            ann: read_only(),
        },
        CapSpec {
            name: BROWSER_PERMISSIONS_GRANT,
            desc: "Grant or set a permission decision for an origin.",
            sig: "(origin, permission, decision?, dry_run?) -> {permission, dry_run}",
            schema: obj_schema(
                json!({
                    "origin": { "type": "string" },
                    "permission": { "type": "string" },
                    "decision": { "type": "string" },
                    "dry_run": { "type": "boolean" }
                }),
                &["origin", "permission"],
            ),
            ann: mutating(),
        },
        CapSpec {
            name: BROWSER_PERMISSIONS_REVOKE,
            desc: "Revoke a permission for an origin or key.",
            sig: "(key?, origin?, permission?, dry_run?) -> {key, removed, dry_run}",
            schema: obj_schema(
                json!({
                    "key": { "type": "string" },
                    "origin": { "type": "string" },
                    "permission": { "type": "string" },
                    "dry_run": { "type": "boolean" }
                }),
                &[],
            ),
            ann: mutating(),
        },
        CapSpec {
            name: BROWSER_PERMISSIONS_RESET,
            desc: "Reset site permissions for an origin or globally.",
            sig: "(origin?, dry_run?) -> {origin, cleared, dry_run}",
            schema: obj_schema(
                json!({ "origin": { "type": "string" }, "dry_run": { "type": "boolean" } }),
                &[],
            ),
            ann: mutating(),
        },
    ];
    specs
        .into_iter()
        .fold(builder, |b, s| reg_ai_perms(b, state, s))
}
