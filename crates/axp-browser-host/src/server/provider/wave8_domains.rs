//! Thin AXP handlers and strict schema registration for the 4 Wave 8 domains
//! (`prompts`, `sync`, `ai`, `recovery`).
//!
//! All state mutations and queries delegate 100% to [`BrowserCommandService`].

use std::sync::Arc;

use axp_browser_proto::{BROWSER_AI, BROWSER_PROMPTS, BROWSER_RECOVERY, BROWSER_SYNC};
use axp_core::{Error as AxpError, InProcessOutput, InProcessProviderBuilder, JobEmitter};
use axp_proto::{ApprovalDecision, CapabilityAnnotations};
use serde_json::{Value, json};

use crate::adapter::EngineAdapter;
use crate::commands::{ActorContext, ExecOptions, PromptResolution};
use crate::server::provider::mutation_safety::optional_bool;
use crate::server::provider::schemas::{
    invalid_params, map_host_err, optional_str, optional_u32, optional_u64, require_str,
};
use crate::server::state::BrowserServerState;

fn mutating_ann() -> CapabilityAnnotations {
    CapabilityAnnotations::new()
}

fn destructive_ann() -> CapabilityAnnotations {
    CapabilityAnnotations::new().with_destructive(true)
}

fn agent_actor<A: EngineAdapter + 'static>(state: &BrowserServerState<A>) -> ActorContext {
    ActorContext::Agent {
        session_id: state.active_session_id(),
    }
}

fn check_cap<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    capability: &str,
) -> Result<(), AxpError> {
    state
        .subsystems()
        .check_agent_capability(
            state.active_session_id(),
            state.default_profile_id(),
            capability,
        )
        .map_err(map_host_err)
}

fn exec_opts(params: &Value) -> Result<ExecOptions, AxpError> {
    Ok(ExecOptions {
        dry_run: optional_bool(params, "dry_run")?.unwrap_or(false),
        expected_revision: optional_u64(params, "expected_revision")?,
        idempotency_key: optional_str(params, "idempotency_key")?.map(str::to_owned),
    })
}

/// Register the 4 Wave 8 capabilities (`prompts`, `sync`, `ai`, `recovery`) on `builder`.
pub(super) fn register_wave8_capabilities<A: EngineAdapter + 'static>(
    builder: InProcessProviderBuilder,
    state: Arc<BrowserServerState<A>>,
) -> InProcessProviderBuilder {
    let builder = register_prompts(builder, Arc::clone(&state));
    let builder = register_sync(builder, Arc::clone(&state));
    let builder = register_ai(builder, Arc::clone(&state));
    register_recovery(builder, state)
}

/// Dispatch one of the 4 Wave 8 capabilities directly against `state`.
pub(super) async fn dispatch_wave8_capability<A: EngineAdapter + 'static>(
    state: &Arc<BrowserServerState<A>>,
    capability: &str,
    params: &Value,
) -> Option<Result<InProcessOutput, AxpError>> {
    match capability {
        BROWSER_PROMPTS => Some(handle_prompts(state, params).await),
        BROWSER_SYNC => Some(handle_sync(state, params).await),
        BROWSER_AI => Some(handle_ai(state, params, None).await),
        BROWSER_RECOVERY => Some(handle_recovery(state, params).await),
        _ => None,
    }
}

fn register_prompts<A: EngineAdapter + 'static>(
    builder: InProcessProviderBuilder,
    state: Arc<BrowserServerState<A>>,
) -> InProcessProviderBuilder {
    let schema = json!({
        "type": "object",
        "properties": {
            "action": { "type": "string", "enum": ["list", "queue", "allow", "allow_once", "deny", "dismiss"] },
            "request_id": { "type": "string", "minLength": 1 },
            "origin": { "type": "string", "minLength": 1 },
            "kind": { "type": "string", "enum": ["camera", "microphone", "notifications", "java_script", "clipboard_read", "clipboard_write", "geolocation", "autoplay", "web_authn", "local_network"] },
            "tab_id": { "type": "integer", "minimum": 1 },
            "profile_id": { "type": "string", "minLength": 1 },
            "dry_run": { "type": "boolean" },
            "expected_revision": { "type": "integer", "minimum": 0 },
            "idempotency_key": { "type": "string", "minLength": 1 }
        },
        "required": ["action"],
        "additionalProperties": false
    });
    builder.capability_with_meta(
        BROWSER_PROMPTS,
        "List, queue, allow, deny, or dismiss in-flight human permission prompts.",
        "browser.prompts(action, request_id?, origin?, kind?, tab_id?, profile_id?, dry_run?, expected_revision?, idempotency_key?): object",
        schema,
        None,
        Some(mutating_ann()),
        move |params, _ctx| {
            let state = Arc::clone(&state);
            Box::pin(async move { handle_prompts(&state, params).await })
        },
    )
}

fn register_sync<A: EngineAdapter + 'static>(
    builder: InProcessProviderBuilder,
    state: Arc<BrowserServerState<A>>,
) -> InProcessProviderBuilder {
    let schema = json!({
        "type": "object",
        "properties": {
            "action": { "type": "string", "enum": ["status", "push", "pull"] },
            "dry_run": { "type": "boolean" },
            "expected_revision": { "type": "integer", "minimum": 0 },
            "idempotency_key": { "type": "string", "minLength": 1 }
        },
        "required": ["action"],
        "additionalProperties": false
    });
    builder.capability_with_meta(
        BROWSER_SYNC,
        "Inspect status, push, or pull encrypted CRDT sync deltas.",
        "browser.sync(action, dry_run?, expected_revision?, idempotency_key?): object",
        schema,
        None,
        Some(mutating_ann()),
        move |params, _ctx| {
            let state = Arc::clone(&state);
            Box::pin(async move { handle_sync(&state, params).await })
        },
    )
}

fn register_ai<A: EngineAdapter + 'static>(
    builder: InProcessProviderBuilder,
    state: Arc<BrowserServerState<A>>,
) -> InProcessProviderBuilder {
    let schema = json!({
        "type": "object",
        "properties": {
            "action": { "type": "string", "enum": ["status", "summarize_text", "stage_approval", "approve", "reject", "clear_approvals"] },
            "text": { "type": "string", "minLength": 1 },
            "origin": { "type": "string" },
            "title": { "type": "string" },
            "max_tokens": { "type": "integer", "minimum": 1, "maximum": 4096 },
            "approval_id": { "type": "string", "minLength": 1 },
            "summary": { "type": "string", "minLength": 1 },
            "requested_action": { "type": "string" },
            "wait_for_decision": { "type": "boolean" },
            "dry_run": { "type": "boolean" },
            "expected_revision": { "type": "integer", "minimum": 0 },
            "idempotency_key": { "type": "string", "minLength": 1 }
        },
        "required": ["action"],
        "additionalProperties": false
    });
    builder.capability_with_meta(
        BROWSER_AI,
        "Inspect AI router mode, summarize untrusted text, or manage AI approval queue.",
        "browser.ai(action, text?, origin?, title?, max_tokens?, approval_id?, summary?, requested_action?, wait_for_decision?, dry_run?, expected_revision?, idempotency_key?): object",
        schema,
        None,
        Some(mutating_ann()),
        move |params, ctx| {
            let state = Arc::clone(&state);
            Box::pin(async move { handle_ai(&state, params, ctx.emitter).await })
        },
    )
}

fn register_recovery<A: EngineAdapter + 'static>(
    builder: InProcessProviderBuilder,
    state: Arc<BrowserServerState<A>>,
) -> InProcessProviderBuilder {
    let schema = json!({
        "type": "object",
        "properties": {
            "action": { "type": "string", "enum": ["list_crashes", "inspect_receipts", "record_crash", "clear_crashes"] },
            "report_id": { "type": "string", "minLength": 1 },
            "kind": { "type": "string", "enum": ["host_panic", "renderer_exit", "renderer_task_panic", "renderer_hang", "ipc_protocol_error"] },
            "message": { "type": "string", "minLength": 1 },
            "url": { "type": "string", "minLength": 1 },
            "dry_run": { "type": "boolean" },
            "expected_revision": { "type": "integer", "minimum": 0 },
            "idempotency_key": { "type": "string", "minLength": 1 }
        },
        "required": ["action"],
        "additionalProperties": false
    });
    builder.capability_with_meta(
        BROWSER_RECOVERY,
        "List or clear crash reports and inspect durable action receipts.",
        "browser.recovery(action, dry_run?, expected_revision?, idempotency_key?): object",
        schema,
        None,
        Some(destructive_ann()),
        move |params, _ctx| {
            let state = Arc::clone(&state);
            Box::pin(async move { handle_recovery(&state, params).await })
        },
    )
}

async fn handle_prompts<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<InProcessOutput, AxpError> {
    check_cap(state, BROWSER_PROMPTS)?;
    let action = require_str(params, "action")?;
    let svc = state.commands();
    let payload = match action {
        "list" => {
            let prompts = svc.list_permission_prompts().map_err(map_host_err)?;
            json!({ "prompts": prompts, "total_count": prompts.len() })
        }
        "queue" => {
            let origin = require_str(params, "origin")?;
            let request_id = optional_str(params, "request_id")?;
            let tab_id = optional_u64(params, "tab_id")?.unwrap_or(1);
            let profile_id = optional_str(params, "profile_id")?;
            let kind = match optional_str(params, "kind")? {
                Some(raw) => serde_json::from_value(json!(raw)).map_err(|err| {
                    invalid_params(format!("invalid permission kind `{raw}`: {err}"))
                })?,
                None => axp_browser_proto::PermissionKind::Geolocation,
            };
            let summary = svc
                .queue_permission_prompt(
                    request_id,
                    tab_id,
                    profile_id,
                    origin,
                    kind,
                    &exec_opts(params)?,
                )
                .map_err(map_host_err)?;
            serde_json::to_value(summary).map_err(|err| invalid_params(err.to_string()))?
        }
        "allow" | "allow_once" | "deny" | "dismiss" => {
            let request_id = require_str(params, "request_id")?;
            let resolution = match action {
                "allow" => PromptResolution::Allow,
                "allow_once" => PromptResolution::AllowOnce,
                "deny" => PromptResolution::Deny,
                _ => PromptResolution::Dismiss,
            };
            let result = svc
                .respond_permission_prompt(
                    &agent_actor(state),
                    request_id,
                    resolution,
                    &exec_opts(params)?,
                )
                .map_err(map_host_err)?;
            serde_json::to_value(result).map_err(|err| invalid_params(err.to_string()))?
        }
        other => return Err(invalid_params(format!("unknown prompts action `{other}`"))),
    };
    InProcessOutput::json(&payload)
}

async fn handle_sync<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<InProcessOutput, AxpError> {
    check_cap(state, BROWSER_SYNC)?;
    let action = require_str(params, "action")?;
    let svc = state.commands();
    let payload = match action {
        "status" => {
            let status = svc.sync_status().map_err(map_host_err)?;
            serde_json::to_value(status).map_err(|err| invalid_params(err.to_string()))?
        }
        "push" => {
            let result = svc
                .sync_push(&agent_actor(state), &exec_opts(params)?)
                .map_err(map_host_err)?;
            serde_json::to_value(result).map_err(|err| invalid_params(err.to_string()))?
        }
        "pull" => {
            let result = svc
                .sync_pull(&agent_actor(state), &exec_opts(params)?)
                .map_err(map_host_err)?;
            serde_json::to_value(result).map_err(|err| invalid_params(err.to_string()))?
        }
        other => return Err(invalid_params(format!("unknown sync action `{other}`"))),
    };
    InProcessOutput::json(&payload)
}

async fn handle_ai<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
    emitter: Option<JobEmitter>,
) -> Result<InProcessOutput, AxpError> {
    check_cap(state, BROWSER_AI)?;
    let action = require_str(params, "action")?;
    let svc = state.commands();
    let payload = match action {
        "status" => {
            let status = svc.ai_status().map_err(map_host_err)?;
            serde_json::to_value(status).map_err(|err| invalid_params(err.to_string()))?
        }
        "summarize_text" => {
            let text = require_str(params, "text")?;
            let origin = optional_str(params, "origin")?.unwrap_or("about:blank");
            let title = optional_str(params, "title")?.unwrap_or("");
            let max_tokens = optional_u32(params, "max_tokens")?;
            let summary = svc
                .ai_summarize_text(text, origin, title, max_tokens)
                .await
                .map_err(map_host_err)?;
            serde_json::to_value(summary).map_err(|err| invalid_params(err.to_string()))?
        }
        "stage_approval" => {
            let summary = require_str(params, "summary")?;
            let requested_action = optional_str(params, "requested_action")?;
            let wait_for_decision = optional_bool(params, "wait_for_decision")?.unwrap_or(false);
            if wait_for_decision && let Some(emitter) = emitter {
                let resp = emitter
                    .request_approval(
                        summary,
                        requested_action.unwrap_or("ai.stage_approval"),
                        None,
                    )
                    .await
                    .map_err(|err| AxpError::ExecutionFailed {
                        reason: err.to_string(),
                    })?;
                if !matches!(resp.decision, ApprovalDecision::Approve) {
                    return InProcessOutput::json(&json!({
                        "status": "rejected",
                        "summary": summary,
                        "applied": false
                    }));
                }
            }
            svc.ai_stage_approval(
                summary,
                requested_action,
                &agent_actor(state),
                &exec_opts(params)?,
            )
            .map_err(map_host_err)?
        }
        "approve" | "reject" => {
            let approval_id = require_str(params, "approval_id")?;
            let approve = action == "approve";
            svc.ai_respond_approval(
                approval_id,
                approve,
                &agent_actor(state),
                &exec_opts(params)?,
            )
            .map_err(map_host_err)?
        }
        "clear_approvals" => svc
            .ai_clear_approvals(&agent_actor(state), &exec_opts(params)?)
            .map_err(map_host_err)?,
        other => return Err(invalid_params(format!("unknown ai action `{other}`"))),
    };
    InProcessOutput::json(&payload)
}

async fn handle_recovery<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<InProcessOutput, AxpError> {
    check_cap(state, BROWSER_RECOVERY)?;
    let action = require_str(params, "action")?;
    let svc = state.commands();
    let payload = match action {
        "list_crashes" => {
            let crashes = svc.list_crashes().map_err(map_host_err)?;
            json!({ "crashes": crashes, "total_count": crashes.len() })
        }
        "inspect_receipts" => {
            let inspection = svc.inspect_receipts().map_err(map_host_err)?;
            serde_json::to_value(inspection).map_err(|err| invalid_params(err.to_string()))?
        }
        "record_crash" => {
            let kind = match optional_str(params, "kind")?.unwrap_or("renderer_exit") {
                "host_panic" => axp_browser_proto::CrashKind::HostPanic,
                "renderer_exit" => axp_browser_proto::CrashKind::RendererExit {
                    exit_code: Some(1),
                    signal: None,
                },
                "renderer_task_panic" => axp_browser_proto::CrashKind::RendererTaskPanic,
                "renderer_hang" => axp_browser_proto::CrashKind::RendererHang {
                    unresponsive_ms: 5_000,
                },
                "ipc_protocol_error" => axp_browser_proto::CrashKind::IpcProtocolError,
                other => {
                    return Err(invalid_params(format!("unknown crash kind `{other}`")));
                }
            };
            let message = optional_str(params, "message")?.unwrap_or("recorded crash report");
            let report = svc
                .record_crash(
                    optional_str(params, "report_id")?,
                    kind,
                    message,
                    optional_str(params, "url")?,
                    &exec_opts(params)?,
                )
                .map_err(map_host_err)?;
            serde_json::to_value(report).map_err(|err| invalid_params(err.to_string()))?
        }
        "clear_crashes" => {
            let result = svc
                .clear_crashes(&agent_actor(state), &exec_opts(params)?)
                .map_err(map_host_err)?;
            serde_json::to_value(result).map_err(|err| invalid_params(err.to_string()))?
        }
        other => return Err(invalid_params(format!("unknown recovery action `{other}`"))),
    };
    InProcessOutput::json(&payload)
}
