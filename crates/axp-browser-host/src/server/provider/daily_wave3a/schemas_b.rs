//! Schema registration (part B) for Wave 3a debugger, emulation, perf, memory, coverage, and a11y.

use std::future::Future;
use std::sync::Arc;

use axp_browser_proto::{
    BROWSER_DEVTOOLS_A11Y_TAB_ORDER_INSPECT, BROWSER_DEVTOOLS_COVERAGE_CSS_JS_START,
    BROWSER_DEVTOOLS_COVERAGE_CSS_JS_STOP, BROWSER_DEVTOOLS_DEBUGGER_BREAKPOINT_CONDITIONAL,
    BROWSER_DEVTOOLS_DEBUGGER_BREAKPOINT_REMOVE, BROWSER_DEVTOOLS_DEBUGGER_BREAKPOINT_SET,
    BROWSER_DEVTOOLS_DEBUGGER_CALL_STACK, BROWSER_DEVTOOLS_DEBUGGER_ENABLE,
    BROWSER_DEVTOOLS_DEBUGGER_EVAL_IN_FRAME, BROWSER_DEVTOOLS_DEBUGGER_PAUSE,
    BROWSER_DEVTOOLS_DEBUGGER_RESUME, BROWSER_DEVTOOLS_DEBUGGER_SCOPES_INSPECT,
    BROWSER_DEVTOOLS_DEBUGGER_STEP_INTO, BROWSER_DEVTOOLS_DEBUGGER_STEP_OUT,
    BROWSER_DEVTOOLS_DEBUGGER_STEP_OVER, BROWSER_DEVTOOLS_EMULATE_COLOR_SCHEME,
    BROWSER_DEVTOOLS_EMULATE_DEVICE, BROWSER_DEVTOOLS_EMULATE_GEOLOCATION,
    BROWSER_DEVTOOLS_EMULATE_LOCALE, BROWSER_DEVTOOLS_EMULATE_REDUCED_MOTION,
    BROWSER_DEVTOOLS_EMULATE_TIMEZONE, BROWSER_DEVTOOLS_EMULATE_USER_AGENT,
    BROWSER_DEVTOOLS_EMULATE_VIEWPORT_DPR, BROWSER_DEVTOOLS_MEMORY_COLLECT_GARBAGE,
    BROWSER_DEVTOOLS_MEMORY_HEAP_SNAPSHOT, BROWSER_DEVTOOLS_PERFORMANCE_EXPORT,
    BROWSER_DEVTOOLS_PERFORMANCE_START, BROWSER_DEVTOOLS_PERFORMANCE_STOP,
};
use axp_core::{Error as AxpError, InProcessOutput, InProcessProviderBuilder};
use axp_proto::CapabilityAnnotations;
use serde_json::{Value, json};

use crate::adapter::EngineAdapter;
use crate::server::provider::daily_wave3a::{debugger, emulation_perf};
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

fn tab_dry_schema() -> Value {
    obj_schema(
        json!({ "tab_id": { "type": "integer" }, "dry_run": { "type": "boolean" } }),
        &["tab_id"],
    )
}

fn tab_read_schema() -> Value {
    obj_schema(json!({ "tab_id": { "type": "integer" } }), &["tab_id"])
}

fn str_dry_schema(key: &str) -> Value {
    obj_schema(
        json!({
            "tab_id": { "type": "integer" },
            key: { "type": "string" },
            "dry_run": { "type": "boolean" }
        }),
        &["tab_id", key],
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

/// Register all 55 Wave 3a `browser.devtools.*` capabilities (part A + part B).
pub(crate) fn register_daily_wave3a_capabilities<A: EngineAdapter + 'static>(
    builder: InProcessProviderBuilder,
    state: Arc<BrowserServerState<A>>,
) -> InProcessProviderBuilder {
    let b = super::schemas_a::register_devtools_part_a(builder, Arc::clone(&state));
    let b = register_debugger_a(b, &state);
    let b = register_debugger_b(b, &state);
    let b = register_debugger_c(b, &state);
    let b = register_emulation_a(b, &state);
    let b = register_emulation_b(b, &state);
    let b = register_perf_a(b, &state);
    register_perf_b(b, &state)
}

fn register_debugger_a<A: EngineAdapter + 'static>(
    b: InProcessProviderBuilder,
    s: &Arc<BrowserServerState<A>>,
) -> InProcessProviderBuilder {
    let b = reg(
        b,
        s,
        CapSpec {
            name: BROWSER_DEVTOOLS_DEBUGGER_ENABLE,
            desc: "Enable the JavaScript debugger for the target tab.",
            sig: "browser.devtools.debugger_enable(tab_id: integer, dry_run?: boolean): object",
            schema: tab_dry_schema(),
            ann: mutating(),
        },
        |st, p| Box::pin(async move { debugger::handle_enable(&st, &p).await }),
    );
    let b = reg(
        b,
        s,
        CapSpec {
            name: BROWSER_DEVTOOLS_DEBUGGER_BREAKPOINT_SET,
            desc: "Set a debugger breakpoint at a script location.",
            sig: "browser.devtools.debugger_breakpoint_set(tab_id: integer, url: string, line: integer, column?: integer, dry_run?: boolean): object",
            schema: obj_schema(
                json!({
                    "tab_id": { "type": "integer" }, "url": { "type": "string" },
                    "line": { "type": "integer" }, "column": { "type": "integer" },
                    "condition": { "type": "string" }, "dry_run": { "type": "boolean" }
                }),
                &["tab_id", "url", "line"],
            ),
            ann: mutating(),
        },
        |st, p| Box::pin(async move { debugger::handle_bp_set(&st, &p, false).await }),
    );
    let b = reg(
        b,
        s,
        CapSpec {
            name: BROWSER_DEVTOOLS_DEBUGGER_BREAKPOINT_CONDITIONAL,
            desc: "Set a conditional debugger breakpoint at a script location.",
            sig: "browser.devtools.debugger_breakpoint_conditional(tab_id: integer, url: string, line: integer, condition: string, column?: integer, dry_run?: boolean): object",
            schema: obj_schema(
                json!({
                    "tab_id": { "type": "integer" }, "url": { "type": "string" },
                    "line": { "type": "integer" }, "column": { "type": "integer" },
                    "condition": { "type": "string" }, "dry_run": { "type": "boolean" }
                }),
                &["tab_id", "url", "line", "condition"],
            ),
            ann: mutating(),
        },
        |st, p| Box::pin(async move { debugger::handle_bp_set(&st, &p, true).await }),
    );
    reg(
        b,
        s,
        CapSpec {
            name: BROWSER_DEVTOOLS_DEBUGGER_BREAKPOINT_REMOVE,
            desc: "Remove an existing debugger breakpoint by identifier.",
            sig: "browser.devtools.debugger_breakpoint_remove(tab_id: integer, id: string, dry_run?: boolean): object",
            schema: str_dry_schema("id"),
            ann: mutating(),
        },
        |st, p| Box::pin(async move { debugger::handle_bp_remove(&st, &p).await }),
    )
}

fn register_debugger_b<A: EngineAdapter + 'static>(
    b: InProcessProviderBuilder,
    s: &Arc<BrowserServerState<A>>,
) -> InProcessProviderBuilder {
    let b = reg(
        b,
        s,
        CapSpec {
            name: BROWSER_DEVTOOLS_DEBUGGER_PAUSE,
            desc: "Pause JavaScript execution in the target tab.",
            sig: "browser.devtools.debugger_pause(tab_id: integer, dry_run?: boolean): object",
            schema: tab_dry_schema(),
            ann: mutating(),
        },
        |st, p| Box::pin(async move { debugger::handle_pause_state(&st, &p, true).await }),
    );
    let b = reg(
        b,
        s,
        CapSpec {
            name: BROWSER_DEVTOOLS_DEBUGGER_RESUME,
            desc: "Resume paused JavaScript execution in the target tab.",
            sig: "browser.devtools.debugger_resume(tab_id: integer, dry_run?: boolean): object",
            schema: tab_dry_schema(),
            ann: mutating(),
        },
        |st, p| Box::pin(async move { debugger::handle_pause_state(&st, &p, false).await }),
    );
    let b = reg(
        b,
        s,
        CapSpec {
            name: BROWSER_DEVTOOLS_DEBUGGER_STEP_OVER,
            desc: "Step over the current statement in the debugger.",
            sig: "browser.devtools.debugger_step_over(tab_id: integer, dry_run?: boolean): object",
            schema: tab_dry_schema(),
            ann: mutating(),
        },
        |st, p| Box::pin(async move { debugger::handle_step(&st, &p, "over").await }),
    );
    reg(
        b,
        s,
        CapSpec {
            name: BROWSER_DEVTOOLS_DEBUGGER_STEP_INTO,
            desc: "Step into the current function call in the debugger.",
            sig: "browser.devtools.debugger_step_into(tab_id: integer, dry_run?: boolean): object",
            schema: tab_dry_schema(),
            ann: mutating(),
        },
        |st, p| Box::pin(async move { debugger::handle_step(&st, &p, "into").await }),
    )
}

fn register_debugger_c<A: EngineAdapter + 'static>(
    b: InProcessProviderBuilder,
    s: &Arc<BrowserServerState<A>>,
) -> InProcessProviderBuilder {
    let b = reg(
        b,
        s,
        CapSpec {
            name: BROWSER_DEVTOOLS_DEBUGGER_STEP_OUT,
            desc: "Step out of the current call frame in the debugger.",
            sig: "browser.devtools.debugger_step_out(tab_id: integer, dry_run?: boolean): object",
            schema: tab_dry_schema(),
            ann: mutating(),
        },
        |st, p| Box::pin(async move { debugger::handle_step(&st, &p, "out").await }),
    );
    let b = reg(
        b,
        s,
        CapSpec {
            name: BROWSER_DEVTOOLS_DEBUGGER_CALL_STACK,
            desc: "Inspect the active debugger call stack while paused.",
            sig: "browser.devtools.debugger_call_stack(tab_id: integer): object",
            schema: tab_read_schema(),
            ann: read_only(),
        },
        |st, p| Box::pin(async move { debugger::handle_call_stack(&st, &p).await }),
    );
    let b = reg(
        b,
        s,
        CapSpec {
            name: BROWSER_DEVTOOLS_DEBUGGER_SCOPES_INSPECT,
            desc: "Inspect local, closure, and global scopes for a call frame.",
            sig: "browser.devtools.debugger_scopes_inspect(tab_id: integer, frame_id?: string): object",
            schema: obj_schema(
                json!({ "tab_id": { "type": "integer" }, "frame_id": { "type": "string" } }),
                &["tab_id"],
            ),
            ann: read_only(),
        },
        |st, p| Box::pin(async move { debugger::handle_scopes_inspect(&st, &p).await }),
    );
    reg(
        b,
        s,
        CapSpec {
            name: BROWSER_DEVTOOLS_DEBUGGER_EVAL_IN_FRAME,
            desc: "Evaluate a JavaScript expression in a paused stack frame.",
            sig: "browser.devtools.debugger_eval_in_frame(tab_id: integer, expression: string, frame_id?: string, dry_run?: boolean): object",
            schema: obj_schema(
                json!({
                    "tab_id": { "type": "integer" }, "expression": { "type": "string" },
                    "frame_id": { "type": "string" }, "dry_run": { "type": "boolean" }
                }),
                &["tab_id", "expression"],
            ),
            ann: mutating(),
        },
        |st, p| Box::pin(async move { debugger::handle_eval_in_frame(&st, &p).await }),
    )
}

fn register_emulation_a<A: EngineAdapter + 'static>(
    b: InProcessProviderBuilder,
    s: &Arc<BrowserServerState<A>>,
) -> InProcessProviderBuilder {
    let b = reg(
        b,
        s,
        CapSpec {
            name: BROWSER_DEVTOOLS_EMULATE_DEVICE,
            desc: "Emulate a named device profile for the target tab.",
            sig: "browser.devtools.emulate_device(tab_id: integer, device: string, dry_run?: boolean): object",
            schema: str_dry_schema("device"),
            ann: mutating(),
        },
        |st, p| {
            Box::pin(async move {
                emulation_perf::handle_emulate_str(&st, &p, "device", "device").await
            })
        },
    );
    let b = reg(
        b,
        s,
        CapSpec {
            name: BROWSER_DEVTOOLS_EMULATE_VIEWPORT_DPR,
            desc: "Override viewport dimensions and device pixel ratio.",
            sig: "browser.devtools.emulate_viewport_dpr(tab_id: integer, width: number, height: number, dpr?: number, dry_run?: boolean): object",
            schema: obj_schema(
                json!({
                    "tab_id": { "type": "integer" }, "width": { "type": "number" },
                    "height": { "type": "number" }, "dpr": { "type": "number" },
                    "dry_run": { "type": "boolean" }
                }),
                &["tab_id", "width", "height"],
            ),
            ann: mutating(),
        },
        |st, p| Box::pin(async move { emulation_perf::handle_emulate_viewport(&st, &p).await }),
    );
    let b = reg(
        b,
        s,
        CapSpec {
            name: BROWSER_DEVTOOLS_EMULATE_USER_AGENT,
            desc: "Override the User-Agent string for the target tab.",
            sig: "browser.devtools.emulate_user_agent(tab_id: integer, user_agent: string, dry_run?: boolean): object",
            schema: str_dry_schema("user_agent"),
            ann: mutating(),
        },
        |st, p| {
            Box::pin(async move {
                emulation_perf::handle_emulate_str(&st, &p, "user_agent", "user_agent").await
            })
        },
    );
    reg(
        b,
        s,
        CapSpec {
            name: BROWSER_DEVTOOLS_EMULATE_GEOLOCATION,
            desc: "Override reported geolocation coordinates for the target tab.",
            sig: "browser.devtools.emulate_geolocation(tab_id: integer, latitude: number, longitude: number, accuracy?: number, dry_run?: boolean): object",
            schema: obj_schema(
                json!({
                    "tab_id": { "type": "integer" }, "latitude": { "type": "number" },
                    "longitude": { "type": "number" }, "accuracy": { "type": "number" },
                    "dry_run": { "type": "boolean" }
                }),
                &["tab_id", "latitude", "longitude"],
            ),
            ann: mutating(),
        },
        |st, p| Box::pin(async move { emulation_perf::handle_emulate_geolocation(&st, &p).await }),
    )
}

fn register_emulation_b<A: EngineAdapter + 'static>(
    b: InProcessProviderBuilder,
    s: &Arc<BrowserServerState<A>>,
) -> InProcessProviderBuilder {
    let b = reg(
        b,
        s,
        CapSpec {
            name: BROWSER_DEVTOOLS_EMULATE_TIMEZONE,
            desc: "Override the timezone identifier reported to the page.",
            sig: "browser.devtools.emulate_timezone(tab_id: integer, timezone: string, dry_run?: boolean): object",
            schema: str_dry_schema("timezone"),
            ann: mutating(),
        },
        |st, p| {
            Box::pin(async move {
                emulation_perf::handle_emulate_str(&st, &p, "timezone", "timezone").await
            })
        },
    );
    let b = reg(
        b,
        s,
        CapSpec {
            name: BROWSER_DEVTOOLS_EMULATE_LOCALE,
            desc: "Override the locale identifier reported to the page.",
            sig: "browser.devtools.emulate_locale(tab_id: integer, locale: string, dry_run?: boolean): object",
            schema: str_dry_schema("locale"),
            ann: mutating(),
        },
        |st, p| {
            Box::pin(async move {
                emulation_perf::handle_emulate_str(&st, &p, "locale", "locale").await
            })
        },
    );
    let b = reg(
        b,
        s,
        CapSpec {
            name: BROWSER_DEVTOOLS_EMULATE_COLOR_SCHEME,
            desc: "Emulate prefers-color-scheme light or dark media features.",
            sig: "browser.devtools.emulate_color_scheme(tab_id: integer, scheme: string, dry_run?: boolean): object",
            schema: str_dry_schema("scheme"),
            ann: mutating(),
        },
        |st, p| {
            Box::pin(async move {
                emulation_perf::handle_emulate_str(&st, &p, "scheme", "color_scheme").await
            })
        },
    );
    reg(
        b,
        s,
        CapSpec {
            name: BROWSER_DEVTOOLS_EMULATE_REDUCED_MOTION,
            desc: "Emulate the prefers-reduced-motion media feature.",
            sig: "browser.devtools.emulate_reduced_motion(tab_id: integer, preference: string, dry_run?: boolean): object",
            schema: str_dry_schema("preference"),
            ann: mutating(),
        },
        |st, p| {
            Box::pin(async move {
                emulation_perf::handle_emulate_str(&st, &p, "preference", "reduced_motion").await
            })
        },
    )
}

fn register_perf_a<A: EngineAdapter + 'static>(
    b: InProcessProviderBuilder,
    s: &Arc<BrowserServerState<A>>,
) -> InProcessProviderBuilder {
    let b = reg(
        b,
        s,
        CapSpec {
            name: BROWSER_DEVTOOLS_PERFORMANCE_START,
            desc: "Start a performance trace recording for the target tab.",
            sig: "browser.devtools.performance_start(tab_id: integer, dry_run?: boolean): object",
            schema: tab_dry_schema(),
            ann: mutating(),
        },
        |st, p| Box::pin(async move { emulation_perf::handle_perf_toggle(&st, &p, true).await }),
    );
    let b = reg(
        b,
        s,
        CapSpec {
            name: BROWSER_DEVTOOLS_PERFORMANCE_STOP,
            desc: "Stop an active performance trace recording.",
            sig: "browser.devtools.performance_stop(tab_id: integer, dry_run?: boolean): object",
            schema: tab_dry_schema(),
            ann: mutating(),
        },
        |st, p| Box::pin(async move { emulation_perf::handle_perf_toggle(&st, &p, false).await }),
    );
    let b = reg(
        b,
        s,
        CapSpec {
            name: BROWSER_DEVTOOLS_PERFORMANCE_EXPORT,
            desc: "Export a recorded performance trace to a file path.",
            sig: "browser.devtools.performance_export(tab_id: integer, path?: string): object",
            schema: obj_schema(
                json!({ "tab_id": { "type": "integer" }, "path": { "type": "string" } }),
                &["tab_id"],
            ),
            ann: read_only(),
        },
        |st, p| Box::pin(async move { emulation_perf::handle_perf_export(&st, &p).await }),
    );
    reg(
        b,
        s,
        CapSpec {
            name: BROWSER_DEVTOOLS_MEMORY_HEAP_SNAPSHOT,
            desc: "Capture a JavaScript heap snapshot for memory inspection.",
            sig: "browser.devtools.memory_heap_snapshot(tab_id: integer, dry_run?: boolean): object",
            schema: tab_dry_schema(),
            ann: mutating(),
        },
        |st, p| Box::pin(async move { emulation_perf::handle_heap_snapshot(&st, &p).await }),
    )
}

fn register_perf_b<A: EngineAdapter + 'static>(
    b: InProcessProviderBuilder,
    s: &Arc<BrowserServerState<A>>,
) -> InProcessProviderBuilder {
    let b = reg(
        b,
        s,
        CapSpec {
            name: BROWSER_DEVTOOLS_MEMORY_COLLECT_GARBAGE,
            desc: "Trigger garbage collection in the target tab.",
            sig: "browser.devtools.memory_collect_garbage(tab_id: integer, dry_run?: boolean): object",
            schema: tab_dry_schema(),
            ann: mutating(),
        },
        |st, p| Box::pin(async move { emulation_perf::handle_collect_gc(&st, &p).await }),
    );
    let b = reg(
        b,
        s,
        CapSpec {
            name: BROWSER_DEVTOOLS_COVERAGE_CSS_JS_START,
            desc: "Start CSS and JavaScript code coverage recording.",
            sig: "browser.devtools.coverage_css_js_start(tab_id: integer, dry_run?: boolean): object",
            schema: tab_dry_schema(),
            ann: mutating(),
        },
        |st, p| {
            Box::pin(async move { emulation_perf::handle_coverage_toggle(&st, &p, true).await })
        },
    );
    let b = reg(
        b,
        s,
        CapSpec {
            name: BROWSER_DEVTOOLS_COVERAGE_CSS_JS_STOP,
            desc: "Stop and report CSS and JavaScript code coverage.",
            sig: "browser.devtools.coverage_css_js_stop(tab_id: integer, dry_run?: boolean): object",
            schema: tab_dry_schema(),
            ann: mutating(),
        },
        |st, p| {
            Box::pin(async move { emulation_perf::handle_coverage_toggle(&st, &p, false).await })
        },
    );
    reg(
        b,
        s,
        CapSpec {
            name: BROWSER_DEVTOOLS_A11Y_TAB_ORDER_INSPECT,
            desc: "Inspect keyboard focus and tab order across the page.",
            sig: "browser.devtools.a11y_tab_order_inspect(tab_id: integer): object",
            schema: tab_read_schema(),
            ann: read_only(),
        },
        |st, p| Box::pin(async move { emulation_perf::handle_a11y_tab_order(&st, &p).await }),
    )
}
