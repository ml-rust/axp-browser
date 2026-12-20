//! Core `M1` capability handlers (`open`, `observe`, `find`, `act`, `wait`, `close`).

use std::time::{Duration, Instant};

use axp_browser_ipc::{MAX_NODES_PER_PATCH, WireActionOp, WireObservation};
use axp_browser_proto::{ActionReceipt, ActionStatus};
use axp_core::{Error as AxpError, InProcessOutput, InvocationContext};
use serde_json::{Value, json};

use crate::adapter::{ActRequest, EngineAdapter};
use crate::cache::ObserveConsistency;
use crate::control::ControlArbiter;
use crate::error::HostError;
use crate::receipts::{DispatchDecision, OutcomeWrite};
use crate::server::provider::schemas::{
    invalid_params, map_host_err, optional_str, optional_u32, optional_u64, require_str,
    require_u64,
};
use crate::server::state::{BrowserServerState, TabRecord, decode_hex_opaque_ref};

const DEFAULT_MAX_NODES: u32 = 256;
const DEFAULT_FIND_LIMIT: u32 = 32;
const DEFAULT_WAIT_TIMEOUT_MS: u64 = 5_000;
const MAX_WAIT_TIMEOUT_MS: u64 = 30_000;
const WAIT_POLL_INTERVAL: Duration = Duration::from_millis(25);

pub(crate) async fn handle_open<A: EngineAdapter + 'static>(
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
    let swap = state
        .bind_tab_site_isolation(
            nav.tab_id,
            nav.frame_id,
            nav.origin_id,
            nav.document_epoch,
            &nav.url,
        )
        .map_err(map_host_err)?;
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
        viewport_rev: 0,
        arbiter,
        surface_token: None,
    };
    state.upsert_tab(record).await;
    InProcessOutput::json(&json!({
        "tab_id": nav.tab_id,
        "frame_id": nav.frame_id,
        "origin_id": nav.origin_id,
        "document_epoch": nav.document_epoch,
        "url": nav.url,
        "control_generation": control_generation,
        "process_slot": swap.active_slot.as_u64(),
    }))
}

pub(crate) async fn handle_observe<A: EngineAdapter + 'static>(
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

pub(crate) async fn handle_find<A: EngineAdapter + 'static>(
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

pub(crate) async fn handle_act<A: EngineAdapter + 'static>(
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
    state
        .check_tab_frame_isolation(tab.tab_id, payload.frame_id)
        .map_err(map_host_err)?;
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
            return format_replayed_receipt(tab.mutation_seq, receipt);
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
            record_and_format_receipt(
                state,
                tab.mutation_seq,
                outcome.applied,
                outcome.mutation_seq,
                outcome.detail,
                receipt,
            )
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
            record_and_format_receipt(
                state,
                tab.mutation_seq,
                false,
                tab.mutation_seq,
                Some(reason),
                receipt,
            )
        }
        Err(err) => {
            let receipt = ActionReceipt {
                op_id: op_id.to_owned(),
                op_seq,
                status: ActionStatus::Failed,
                reason: Some(err.to_string()),
                document_epoch: tab.document_epoch,
            };
            match state
                .receipts()
                .record_outcome(receipt)
                .map_err(map_host_err)?
            {
                OutcomeWrite::Applied => Err(map_host_err(err)),
                OutcomeWrite::AlreadyTerminal(existing) => {
                    format_replayed_receipt(tab.mutation_seq, existing)
                }
            }
        }
    }
}

fn record_and_format_receipt<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    fallback_mutation_seq: u64,
    applied: bool,
    mutation_seq: u64,
    detail: Option<String>,
    receipt: ActionReceipt,
) -> Result<InProcessOutput, AxpError> {
    match state
        .receipts()
        .record_outcome(receipt.clone())
        .map_err(map_host_err)?
    {
        OutcomeWrite::Applied => InProcessOutput::json(&json!({
            "applied": applied,
            "mutation_seq": mutation_seq,
            "detail": detail,
            "replayed": false,
            "receipt": receipt,
        })),
        OutcomeWrite::AlreadyTerminal(existing) => {
            format_replayed_receipt(fallback_mutation_seq, existing)
        }
    }
}

fn format_replayed_receipt(
    mutation_seq: u64,
    receipt: ActionReceipt,
) -> Result<InProcessOutput, AxpError> {
    InProcessOutput::json(&json!({
        "applied": receipt.status == ActionStatus::Verified,
        "mutation_seq": mutation_seq,
        "detail": receipt.reason.clone(),
        "replayed": true,
        "receipt": receipt,
    }))
}

pub(crate) async fn handle_wait<A: EngineAdapter + 'static>(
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

pub(crate) async fn handle_close<A: EngineAdapter + 'static>(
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
