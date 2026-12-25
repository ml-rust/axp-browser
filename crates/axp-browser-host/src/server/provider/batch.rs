//! `browser.batch` AXP capability handler backed by [`crate::batch::execute_bounded_batch_with_guard`].

use axp_browser_proto::BROWSER_BATCH;
use axp_core::{Error as AxpError, InProcessOutput};
use serde_json::{Value, json};

use crate::adapter::EngineAdapter;
use crate::batch::{BatchStep, MAX_BATCH_STEPS, execute_bounded_batch_with_guard};
use crate::control::InFlightOp;
use crate::server::provider::fill_secret::resolve_batch_act_op;
use crate::server::provider::mutation_safety::{
    check_expected_revision, optional_bool, resolve_idempotency_key,
};
use crate::server::provider::observe_cache::invalidate_frame_cache;
use crate::server::provider::schemas::{invalid_params, map_host_err, require_str, require_u64};
use crate::server::refs::decode_hex_opaque_ref;
use crate::server::state::BrowserServerState;

pub(crate) async fn handle_batch<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<InProcessOutput, AxpError> {
    let batch_op_id = resolve_idempotency_key(params, "batch_op_id")?.ok_or_else(|| {
        invalid_params("missing or non-string field `batch_op_id` or `idempotency_key`")
    })?;
    let dry_run = optional_bool(params, "dry_run")?.unwrap_or(false);
    let base_op_seq = require_u64(params, "op_seq")?;
    let control_gen = require_u64(params, "control_gen")?;
    let steps_raw = params
        .get("steps")
        .and_then(Value::as_array)
        .ok_or_else(|| invalid_params("missing or non-array field `steps`"))?;

    if steps_raw.is_empty() {
        return Err(invalid_params("batch must contain at least one step"));
    }
    if steps_raw.len() > MAX_BATCH_STEPS {
        return Err(invalid_params(format!(
            "batch has {} steps, exceeding MAX_BATCH_STEPS ({MAX_BATCH_STEPS})",
            steps_raw.len()
        )));
    }

    let mut steps = Vec::with_capacity(steps_raw.len());
    let mut step_tabs = Vec::with_capacity(steps_raw.len());
    let mut batch_profile_id: Option<String> = None;

    for raw_step in steps_raw {
        let (step, tab_id, profile_id) =
            resolve_batch_step(state, params, raw_step, control_gen).await?;
        if let Some(expected_profile) = batch_profile_id.as_deref() {
            if expected_profile != profile_id {
                return Err(invalid_params(format!(
                    "batch cannot mix tabs from profile `{expected_profile}` and `{profile_id}`"
                )));
            }
        } else {
            batch_profile_id = Some(profile_id);
        }
        step_tabs.push(tab_id);
        steps.push(step);
    }

    if dry_run {
        return InProcessOutput::json(&json!({
            "batch_op_id": batch_op_id,
            "control_generation": control_gen,
            "dry_run": true,
            "validated_steps": steps.len(),
            "steps": [],
            "stopped_early": false,
            "stop_reason": Value::Null,
        }));
    }

    let profile_id = batch_profile_id.unwrap_or_else(|| state.default_profile_id().to_owned());
    let receipts = state
        .receipts_for_profile(&profile_id)
        .map_err(map_host_err)?;

    let result = execute_bounded_batch_with_guard(
        state.adapter(),
        &receipts,
        batch_op_id,
        base_op_seq,
        control_gen,
        &steps,
        |step_idx, step_op_id, step_op_seq| {
            let tab_id = step_tabs[step_idx];
            async move {
                let (_tab, _gen, guard) = state
                    .try_begin_agent_dispatch(
                        tab_id,
                        Some(control_gen),
                        InFlightOp {
                            op_id: Some(step_op_id),
                            op_seq: step_op_seq,
                            control_generation: 0,
                            document_epoch: 0,
                        },
                    )
                    .await?;
                state
                    .subsystems()
                    .consume_agent_action(state.active_session_id())?;
                Ok(guard)
            }
        },
    )
    .await
    .map_err(map_host_err)?;

    sync_batch_post_execution(state, &steps, &step_tabs, &result.steps).await;

    InProcessOutput::json(&json!({
        "batch_op_id": result.batch_op_id,
        "control_generation": result.control_generation,
        "steps": result.steps,
        "stopped_early": result.stopped_early,
        "stop_reason": result.stop_reason,
    }))
}

async fn sync_batch_post_execution<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    steps: &[BatchStep],
    step_tabs: &[u64],
    receipts: &[axp_browser_proto::ActionReceipt],
) {
    let mut invalidated = std::collections::HashSet::new();
    for (idx, step) in steps.iter().enumerate() {
        if invalidated.insert(step.frame_id) {
            invalidate_frame_cache(state, step.frame_id);
        }
        if let (Some(&tab_id), Some(receipt)) = (step_tabs.get(idx), receipts.get(idx))
            && receipt.status == axp_browser_proto::ActionStatus::Verified
            && let Ok(tab) = state.get_tab(tab_id).await
        {
            if let Ok(wm) = state.adapter().watermark(step.frame_id).await
                && (wm.document_epoch != tab.document_epoch
                    || wm.mutation_seq != tab.mutation_seq
                    || wm.cursor != tab.cursor)
            {
                state
                    .update_tab_watermark(
                        tab_id,
                        wm.document_epoch,
                        wm.mutation_seq,
                        Some(wm.cursor),
                    )
                    .await;
            }
            state.refresh_devtools_snapshot(tab_id, step.frame_id).await;
        }
    }
}

async fn resolve_batch_step<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    top_params: &Value,
    item: &Value,
    control_gen: u64,
) -> Result<(BatchStep, u64, String), AxpError> {
    let tab_id = require_u64(item, "tab")?;
    let ref_hex = require_str(item, "ref")?;
    let irreversible = optional_bool(item, "irreversible")?.unwrap_or(false);

    let token = decode_hex_opaque_ref(ref_hex).map_err(map_host_err)?;
    let payload = token
        .open(state.session_key())
        .map_err(|err| invalid_params(format!("invalid opaque_ref signature: {err}")))?;
    if payload.session_id != state.session_id() {
        return Err(invalid_params("opaque_ref belongs to a different session"));
    }
    if payload.tab_id != tab_id {
        return Err(invalid_params(format!(
            "opaque_ref tab_id {} does not match step tab {tab_id}",
            payload.tab_id
        )));
    }

    let tab = state.get_tab(tab_id).await.map_err(map_host_err)?;
    state
        .subsystems()
        .check_agent_capability(state.active_session_id(), &tab.profile_id, BROWSER_BATCH)
        .map_err(map_host_err)?;
    check_expected_revision(top_params, tab.mutation_seq)?;
    check_expected_revision(item, tab.mutation_seq)?;
    state
        .validate_tab_frame_ref(
            &tab,
            payload.frame_id,
            payload.origin_id,
            payload.document_epoch,
        )
        .map_err(map_host_err)?;
    state
        .check_tab_subtree_frame_isolation(tab_id, tab.root_frame_id, payload.frame_id)
        .map_err(map_host_err)?;
    tab.arbiter
        .check_agent_dispatch(Some(control_gen))
        .map_err(map_host_err)?;

    let (action, redact_detail) = resolve_batch_act_op(state, &tab, &payload, item)?;
    let step = BatchStep {
        frame_id: payload.frame_id,
        origin_id: payload.origin_id,
        slot_index: payload.slot_index,
        slot_generation: payload.slot_generation,
        action,
        expected_doc_epoch: payload.document_epoch,
        irreversible,
        redact_detail,
    };
    Ok((step, tab_id, tab.profile_id))
}
