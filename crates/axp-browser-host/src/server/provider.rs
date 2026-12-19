//! In-process AXP `browser.*` provider registering all six `M1` capabilities.

use std::sync::Arc;
use std::time::{Duration, Instant};

use axp_browser_ipc::{MAX_NODES_PER_PATCH, WireActionOp, WireObservation};
use axp_browser_proto::{
    ActionReceipt, ActionStatus, BROWSER_ACT, BROWSER_CLOSE, BROWSER_FIND, BROWSER_OBSERVE,
    BROWSER_OPEN, BROWSER_WAIT,
};
use axp_core::{Error as AxpError, InProcessOutput, InProcessProvider, InvocationContext};
use serde_json::{Value, json};

use crate::adapter::{ActRequest, EngineAdapter};
use crate::cache::ObserveConsistency;
use crate::control::ControlArbiter;
use crate::error::HostError;
use crate::receipts::DispatchDecision;
use crate::server::state::{BrowserServerState, TabRecord, decode_hex_opaque_ref};

const DEFAULT_MAX_NODES: u32 = 256;
const DEFAULT_FIND_LIMIT: u32 = 32;
const DEFAULT_WAIT_TIMEOUT_MS: u64 = 5_000;
const MAX_WAIT_TIMEOUT_MS: u64 = 30_000;
const WAIT_POLL_INTERVAL: Duration = Duration::from_millis(25);

/// Stable `M1` capability identifiers registered by [`build_browser_provider`].
pub const M1_BROWSER_CAPABILITIES: &[&str] = &[
    BROWSER_OPEN,
    BROWSER_OBSERVE,
    BROWSER_FIND,
    BROWSER_ACT,
    BROWSER_WAIT,
    BROWSER_CLOSE,
];

/// Build the in-process `"browser"` provider wired to `state`.
pub fn build_browser_provider<A: EngineAdapter + 'static>(
    state: Arc<BrowserServerState<A>>,
) -> Result<InProcessProvider, HostError> {
    let builder = InProcessProvider::builder("browser");
    let builder = register_open(builder, Arc::clone(&state));
    let builder = register_observe(builder, Arc::clone(&state));
    let builder = register_find(builder, Arc::clone(&state));
    let builder = register_act(builder, Arc::clone(&state));
    let builder = register_wait(builder, Arc::clone(&state));
    let builder = register_close(builder, state);
    builder
        .build()
        .map_err(|err| HostError::Server(err.to_string()))
}

fn register_open<A: EngineAdapter + 'static>(
    builder: axp_core::InProcessProviderBuilder,
    state: Arc<BrowserServerState<A>>,
) -> axp_core::InProcessProviderBuilder {
    let schema = json!({
        "type": "object",
        "properties": { "url": { "type": "string" } },
        "required": ["url"],
        "additionalProperties": false
    });
    builder.capability(
        BROWSER_OPEN,
        "Open a URL in a new browser tab and return its handle.",
        "browser.open(url: string): object",
        schema,
        move |params, _ctx| {
            let state = Arc::clone(&state);
            Box::pin(async move { handle_open(&state, params).await })
        },
    )
}

fn register_observe<A: EngineAdapter + 'static>(
    builder: axp_core::InProcessProviderBuilder,
    state: Arc<BrowserServerState<A>>,
) -> axp_core::InProcessProviderBuilder {
    let schema = json!({
        "type": "object",
        "properties": {
            "tab_id": { "type": "integer", "minimum": 1 },
            "consistency": { "type": "string", "enum": ["cached", "consistent", "settled"] },
            "since_cursor": { "type": "integer", "minimum": 0 },
            "max_nodes": { "type": "integer", "minimum": 1, "maximum": 4096 }
        },
        "required": ["tab_id"],
        "additionalProperties": false
    });
    builder.capability(
        BROWSER_OBSERVE,
        "Observe bounded semantic nodes for an open browser tab.",
        "browser.observe(tab_id: integer, consistency?: string, max_nodes?: integer): object",
        schema,
        move |params, _ctx| {
            let state = Arc::clone(&state);
            Box::pin(async move { handle_observe(&state, params).await })
        },
    )
}

fn register_find<A: EngineAdapter + 'static>(
    builder: axp_core::InProcessProviderBuilder,
    state: Arc<BrowserServerState<A>>,
) -> axp_core::InProcessProviderBuilder {
    let schema = json!({
        "type": "object",
        "properties": {
            "tab_id": { "type": "integer", "minimum": 1 },
            "query": { "type": "string" },
            "limit": { "type": "integer", "minimum": 1, "maximum": 256 }
        },
        "required": ["tab_id", "query"],
        "additionalProperties": false
    });
    builder.capability(
        BROWSER_FIND,
        "Search semantic nodes in a tab and return opaque element refs.",
        "browser.find(tab_id: integer, query: string, limit?: integer): object",
        schema,
        move |params, _ctx| {
            let state = Arc::clone(&state);
            Box::pin(async move { handle_find(&state, params).await })
        },
    )
}

fn register_act<A: EngineAdapter + 'static>(
    builder: axp_core::InProcessProviderBuilder,
    state: Arc<BrowserServerState<A>>,
) -> axp_core::InProcessProviderBuilder {
    let schema = json!({
        "type": "object",
        "properties": {
            "opaque_ref": { "type": "string" },
            "action": { "type": "string", "enum": ["activate", "focus", "input_text"] },
            "text": { "type": "string" },
            "expected_control_generation": { "type": "integer", "minimum": 0 },
            "op_id": { "type": "string" },
            "op_seq": { "type": "integer", "minimum": 0 }
        },
        "required": ["opaque_ref", "action"],
        "additionalProperties": false
    });
    builder.capability(
        BROWSER_ACT,
        "Execute an authenticated action on a sealed opaque element ref.",
        "browser.act(opaque_ref: string, action: string, text?: string): object",
        schema,
        move |params, _ctx| {
            let state = Arc::clone(&state);
            Box::pin(async move { handle_act(&state, params).await })
        },
    )
}

fn register_wait<A: EngineAdapter + 'static>(
    builder: axp_core::InProcessProviderBuilder,
    state: Arc<BrowserServerState<A>>,
) -> axp_core::InProcessProviderBuilder {
    let schema = json!({
        "type": "object",
        "properties": {
            "tab_id": { "type": "integer", "minimum": 1 },
            "min_mutation_seq": { "type": "integer", "minimum": 0 },
            "query": { "type": "string" },
            "timeout_ms": { "type": "integer", "minimum": 0, "maximum": 30000 }
        },
        "required": ["tab_id"],
        "additionalProperties": false
    });
    builder.capability(
        BROWSER_WAIT,
        "Wait until a tab reaches a mutation sequence or query match.",
        "browser.wait(tab_id: integer, min_mutation_seq?: integer, query?: string): object",
        schema,
        move |params, ctx| {
            let state = Arc::clone(&state);
            Box::pin(async move { handle_wait(&state, params, ctx).await })
        },
    )
}

fn register_close<A: EngineAdapter + 'static>(
    builder: axp_core::InProcessProviderBuilder,
    state: Arc<BrowserServerState<A>>,
) -> axp_core::InProcessProviderBuilder {
    let schema = json!({
        "type": "object",
        "properties": {
            "tab_id": { "type": "integer", "minimum": 1 }
        },
        "required": ["tab_id"],
        "additionalProperties": false
    });
    builder.capability(
        BROWSER_CLOSE,
        "Close an open browser tab and discard its host state.",
        "browser.close(tab_id: integer): object",
        schema,
        move |params, _ctx| {
            let state = Arc::clone(&state);
            Box::pin(async move { handle_close(&state, params).await })
        },
    )
}

async fn handle_open<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<InProcessOutput, AxpError> {
    let url = require_str(params, "url")?;
    let tab_id = state.alloc_tab_id();
    let nav = state
        .adapter()
        .open_url(tab_id, url)
        .await
        .map_err(map_host_err)?;
    if nav.tab_id != tab_id {
        return Err(map_host_err(HostError::Protocol(format!(
            "renderer returned mismatched tab_id {} for requested tab_id {tab_id}",
            nav.tab_id
        ))));
    }
    let arbiter = ControlArbiter::default();
    let control_generation = arbiter.control_generation();
    let record = TabRecord {
        tab_id: nav.tab_id,
        root_frame_id: nav.frame_id,
        origin_id: nav.origin_id,
        document_epoch: nav.document_epoch,
        url: nav.url.clone(),
        mutation_seq: 1,
        cursor: 0,
        arbiter,
    };
    state.upsert_tab(record).await;
    InProcessOutput::json(&json!({
        "tab_id": nav.tab_id,
        "frame_id": nav.frame_id,
        "origin_id": nav.origin_id,
        "document_epoch": nav.document_epoch,
        "url": nav.url,
        "control_generation": control_generation,
    }))
}

async fn handle_observe<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<InProcessOutput, AxpError> {
    let tab_id = require_u64(params, "tab_id")?;
    let consistency = parse_consistency(params)?;
    let since_cursor = optional_u64(params, "since_cursor")?;
    let max_nodes = optional_u32(params, "max_nodes")?
        .unwrap_or(DEFAULT_MAX_NODES)
        .min(MAX_NODES_PER_PATCH as u32);
    let tab = state.get_tab(tab_id).await.map_err(map_host_err)?;

    let effective_since = match consistency {
        ObserveConsistency::Cached => {
            since_cursor.or_else(|| (tab.cursor > 0).then_some(tab.cursor))
        }
        ObserveConsistency::Consistent | ObserveConsistency::Settled => since_cursor,
    };
    let observation = state
        .adapter()
        .observe(tab.root_frame_id, effective_since, max_nodes)
        .await
        .map_err(map_host_err)?;

    match observation {
        WireObservation::ResetRequired {
            frame_id,
            document_epoch,
        } => InProcessOutput::json(&json!({
            "tab_id": tab_id,
            "frame_id": frame_id,
            "document_epoch": document_epoch,
            "reset_required": true,
            "unchanged": false,
            "nodes": [],
        })),
        WireObservation::Unchanged {
            frame_id,
            cursor,
            mutation_seq,
        } => {
            state
                .update_tab_watermark(tab_id, tab.document_epoch, mutation_seq, Some(cursor))
                .await;
            InProcessOutput::json(&json!({
                "tab_id": tab_id,
                "frame_id": frame_id,
                "document_epoch": tab.document_epoch,
                "mutation_seq": mutation_seq,
                "cursor": cursor,
                "unchanged": true,
                "nodes": [],
            }))
        }
        WireObservation::Patch(patch) => {
            state
                .update_tab_watermark(
                    tab_id,
                    patch.document_epoch,
                    patch.mutation_seq,
                    Some(patch.cursor),
                )
                .await;
            let mut nodes = Vec::with_capacity(patch.nodes.len());
            for node in &patch.nodes {
                let opaque_ref = state
                    .seal_ref(
                        tab_id,
                        patch.frame_id,
                        patch.origin_id,
                        patch.document_epoch,
                        node.slot_index,
                        node.slot_generation,
                    )
                    .map_err(map_host_err)?;
                nodes.push(json!({
                    "opaque_ref": opaque_ref,
                    "role": node.role,
                    "label": node.label,
                    "value": node.value,
                    "bounds": node.bounds,
                }));
            }
            InProcessOutput::json(&json!({
                "tab_id": tab_id,
                "frame_id": patch.frame_id,
                "document_epoch": patch.document_epoch,
                "mutation_seq": patch.mutation_seq,
                "cursor": patch.cursor,
                "unchanged": false,
                "nodes": nodes,
            }))
        }
    }
}

async fn handle_find<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<InProcessOutput, AxpError> {
    let tab_id = require_u64(params, "tab_id")?;
    let query = require_str(params, "query")?;
    let limit = optional_u32(params, "limit")?.unwrap_or(DEFAULT_FIND_LIMIT);
    let tab = state.get_tab(tab_id).await.map_err(map_host_err)?;

    let refs = state
        .adapter()
        .find(tab.root_frame_id, query, limit)
        .await
        .map_err(map_host_err)?;
    let mut matches = Vec::with_capacity(refs.len());
    for node_ref in &refs {
        let opaque_ref = state
            .seal_ref(
                tab_id,
                node_ref.frame_id,
                node_ref.origin_id,
                node_ref.document_epoch,
                node_ref.slot_index,
                node_ref.slot_generation,
            )
            .map_err(map_host_err)?;
        matches.push(json!({
            "opaque_ref": opaque_ref,
            "slot_index": node_ref.slot_index,
            "slot_generation": node_ref.slot_generation,
        }));
    }
    let total_count = matches.len();
    InProcessOutput::json(&json!({
        "tab_id": tab_id,
        "frame_id": tab.root_frame_id,
        "total_count": total_count,
        "next_cursor": Value::Null,
        "matches": matches,
    }))
}

async fn handle_act<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<InProcessOutput, AxpError> {
    let ref_hex = require_str(params, "opaque_ref")?;
    let op = parse_action_op(params)?;
    let expected_control_gen = optional_u64(params, "expected_control_generation")?;
    let op_id = optional_str(params, "op_id")?;
    let op_seq = optional_u64(params, "op_seq")?.unwrap_or(0);

    let token = decode_hex_opaque_ref(ref_hex).map_err(map_host_err)?;
    let payload = token
        .open(state.session_key())
        .map_err(|err| invalid_params(format!("invalid opaque_ref signature: {err}")))?;
    if payload.session_id != state.session_id() {
        return Err(invalid_params("opaque_ref belongs to a different session"));
    }

    let tab = state.get_tab(payload.tab_id).await.map_err(map_host_err)?;
    if payload.frame_id != tab.root_frame_id
        || payload.origin_id != tab.origin_id
        || payload.document_epoch != tab.document_epoch
    {
        return Err(invalid_params(
            "opaque_ref identity does not match live tab state",
        ));
    }
    tab.arbiter
        .check_agent_dispatch(expected_control_gen)
        .map_err(map_host_err)?;

    let request = ActRequest {
        frame_id: payload.frame_id,
        origin_id: payload.origin_id,
        document_epoch: payload.document_epoch,
        control_generation: tab.arbiter.control_generation(),
        slot_index: payload.slot_index,
        slot_generation: payload.slot_generation,
        op,
    };

    if let Some(op_id) = op_id {
        return execute_act_with_receipt(state, &tab, request, op_id, op_seq).await;
    }

    let outcome = state.adapter().act(request).await.map_err(map_host_err)?;
    state
        .update_tab_watermark(tab.tab_id, tab.document_epoch, outcome.mutation_seq, None)
        .await;
    InProcessOutput::json(&json!({
        "applied": outcome.applied,
        "mutation_seq": outcome.mutation_seq,
        "detail": outcome.detail,
    }))
}

async fn execute_act_with_receipt<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    tab: &TabRecord,
    request: ActRequest,
    op_id: &str,
    op_seq: u64,
) -> Result<InProcessOutput, AxpError> {
    match state
        .receipts()
        .begin_dispatch(op_id, op_seq)
        .map_err(map_host_err)?
    {
        DispatchDecision::Existing(receipt) => {
            return InProcessOutput::json(&json!({
                "applied": receipt.status == ActionStatus::Verified,
                "mutation_seq": tab.mutation_seq,
                "detail": receipt.reason,
                "replayed": true,
                "receipt": receipt,
            }));
        }
        DispatchDecision::RejectedExpired { op_seq, watermark } => {
            return Err(invalid_params(format!(
                "expired op_seq {op_seq} <= evicted watermark {watermark}"
            )));
        }
        DispatchDecision::Proceed => {}
    }

    match state.adapter().act(request).await {
        Ok(outcome) => {
            state
                .update_tab_watermark(tab.tab_id, tab.document_epoch, outcome.mutation_seq, None)
                .await;
            let status = if outcome.applied {
                ActionStatus::Verified
            } else {
                ActionStatus::Failed
            };
            let receipt = ActionReceipt {
                op_id: op_id.to_owned(),
                op_seq,
                status,
                reason: outcome.detail.clone(),
                document_epoch: tab.document_epoch,
            };
            state
                .receipts()
                .record_outcome(receipt.clone())
                .map_err(map_host_err)?;
            InProcessOutput::json(&json!({
                "applied": outcome.applied,
                "mutation_seq": outcome.mutation_seq,
                "detail": outcome.detail,
                "replayed": false,
                "receipt": receipt,
            }))
        }
        Err(HostError::TransportClosed) => {
            let reason = HostError::TransportClosed.to_string();
            let receipt = ActionReceipt {
                op_id: op_id.to_owned(),
                op_seq,
                status: ActionStatus::OutcomeUnknown,
                reason: Some(reason.clone()),
                document_epoch: tab.document_epoch,
            };
            state
                .receipts()
                .record_outcome(receipt.clone())
                .map_err(map_host_err)?;
            InProcessOutput::json(&json!({
                "applied": false,
                "mutation_seq": tab.mutation_seq,
                "detail": reason,
                "replayed": false,
                "receipt": receipt,
            }))
        }
        Err(err) => {
            let receipt = ActionReceipt {
                op_id: op_id.to_owned(),
                op_seq,
                status: ActionStatus::Failed,
                reason: Some(err.to_string()),
                document_epoch: tab.document_epoch,
            };
            state
                .receipts()
                .record_outcome(receipt)
                .map_err(map_host_err)?;
            Err(map_host_err(err))
        }
    }
}

async fn handle_wait<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
    ctx: InvocationContext,
) -> Result<InProcessOutput, AxpError> {
    let tab_id = require_u64(params, "tab_id")?;
    let min_mutation_seq = optional_u64(params, "min_mutation_seq")?;
    let query = optional_str(params, "query")?;
    let timeout_ms = optional_u64(params, "timeout_ms")?
        .unwrap_or(DEFAULT_WAIT_TIMEOUT_MS)
        .min(MAX_WAIT_TIMEOUT_MS);
    let tab = state.get_tab(tab_id).await.map_err(map_host_err)?;
    let deadline = Instant::now() + Duration::from_millis(timeout_ms);

    loop {
        if ctx.cancel_token.is_cancelled() {
            return Err(AxpError::JobCancelled);
        }
        let wm = state
            .adapter()
            .watermark(tab.root_frame_id)
            .await
            .map_err(map_host_err)?;
        let seq_ok = min_mutation_seq.is_none_or(|target| wm.mutation_seq >= target);
        let query_ok = match query {
            Some(q) => !state
                .adapter()
                .find(tab.root_frame_id, q, 1)
                .await
                .map_err(map_host_err)?
                .is_empty(),
            None => true,
        };
        if seq_ok && query_ok {
            state
                .update_tab_watermark(tab_id, wm.document_epoch, wm.mutation_seq, Some(wm.cursor))
                .await;
            return InProcessOutput::json(&json!({
                "tab_id": tab_id,
                "satisfied": true,
                "mutation_seq": wm.mutation_seq,
                "cursor": wm.cursor,
            }));
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return InProcessOutput::json(&json!({
                "tab_id": tab_id,
                "satisfied": false,
                "mutation_seq": wm.mutation_seq,
                "cursor": wm.cursor,
            }));
        }
        let sleep_dur = remaining.min(WAIT_POLL_INTERVAL);
        tokio::select! {
            biased;
            () = ctx.cancel_token.cancelled() => return Err(AxpError::JobCancelled),
            () = tokio::time::sleep(sleep_dur) => {}
        }
    }
}

async fn handle_close<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<InProcessOutput, AxpError> {
    let tab_id = require_u64(params, "tab_id")?;
    let _ = state.get_tab(tab_id).await.map_err(map_host_err)?;
    if let Err(err) = state.adapter().close(tab_id).await {
        if matches!(err, HostError::TransportClosed) {
            state.remove_tab(tab_id).await;
        }
        return Err(map_host_err(err));
    }
    state.remove_tab(tab_id).await;
    InProcessOutput::json(&json!({
        "tab_id": tab_id,
        "closed": true,
    }))
}

fn parse_consistency(params: &Value) -> Result<ObserveConsistency, AxpError> {
    match optional_str(params, "consistency")? {
        None | Some("consistent") => Ok(ObserveConsistency::Consistent),
        Some("cached") => Ok(ObserveConsistency::Cached),
        Some("settled") => Ok(ObserveConsistency::Settled),
        Some(other) => Err(invalid_params(format!(
            "unsupported consistency `{other}`; expected cached, consistent, or settled"
        ))),
    }
}

fn parse_action_op(params: &Value) -> Result<WireActionOp, AxpError> {
    match require_str(params, "action")? {
        "activate" => Ok(WireActionOp::Activate),
        "focus" => Ok(WireActionOp::Focus),
        "input_text" => {
            let text = require_str(params, "text")?;
            Ok(WireActionOp::InputText {
                text: text.to_owned(),
            })
        }
        other => Err(invalid_params(format!(
            "unsupported action `{other}`; expected activate, focus, or input_text"
        ))),
    }
}

fn require_str<'a>(params: &'a Value, field: &str) -> Result<&'a str, AxpError> {
    params
        .get(field)
        .and_then(Value::as_str)
        .ok_or_else(|| invalid_params(format!("missing or non-string field `{field}`")))
}

fn optional_str<'a>(params: &'a Value, field: &str) -> Result<Option<&'a str>, AxpError> {
    match params.get(field) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) => Ok(Some(s.as_str())),
        Some(_) => Err(invalid_params(format!("field `{field}` must be a string"))),
    }
}

fn require_u64(params: &Value, field: &str) -> Result<u64, AxpError> {
    params
        .get(field)
        .and_then(Value::as_u64)
        .ok_or_else(|| invalid_params(format!("missing or non-integer field `{field}`")))
}

fn optional_u64(params: &Value, field: &str) -> Result<Option<u64>, AxpError> {
    match params.get(field) {
        None | Some(Value::Null) => Ok(None),
        Some(val) => val.as_u64().map(Some).ok_or_else(|| {
            invalid_params(format!("field `{field}` must be a non-negative integer"))
        }),
    }
}

fn optional_u32(params: &Value, field: &str) -> Result<Option<u32>, AxpError> {
    match optional_u64(params, field)? {
        None => Ok(None),
        Some(raw) => u32::try_from(raw)
            .map(Some)
            .map_err(|_| invalid_params(format!("field `{field}` exceeds u32::MAX"))),
    }
}

fn invalid_params(reason: impl Into<String>) -> AxpError {
    AxpError::InvalidParams {
        reason: reason.into(),
    }
}

fn map_host_err(err: HostError) -> AxpError {
    match err {
        HostError::InvalidParams(reason) | HostError::Protocol(reason) => {
            AxpError::InvalidParams { reason }
        }
        other => AxpError::ExecutionFailed {
            reason: other.to_string(),
        },
    }
}
