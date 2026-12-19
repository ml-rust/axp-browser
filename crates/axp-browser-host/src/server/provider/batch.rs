//! `browser.batch` AXP capability handler backed by [`crate::batch::execute_bounded_batch`].

use axp_browser_ipc::WireActionOp;
use axp_core::{Error as AxpError, InProcessOutput};
use serde_json::{Value, json};

use crate::adapter::EngineAdapter;
use crate::batch::{BatchStep, MAX_BATCH_STEPS, execute_bounded_batch};
use crate::control::ControlArbiter;
use crate::server::provider::schemas::{invalid_params, map_host_err, require_str, require_u64};
use crate::server::state::{BrowserServerState, decode_hex_opaque_ref};

pub(crate) async fn handle_batch<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<InProcessOutput, AxpError> {
    let batch_op_id = require_str(params, "batch_op_id")?;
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
    let mut primary_arbiter: Option<ControlArbiter> = None;

    for raw_step in steps_raw {
        let (step, arbiter) = resolve_batch_step(state, raw_step, control_gen).await?;
        if primary_arbiter.is_none() {
            primary_arbiter = Some(arbiter);
        }
        steps.push(step);
    }

    let arbiter =
        primary_arbiter.ok_or_else(|| invalid_params("batch must contain at least one step"))?;

    let result = execute_bounded_batch(
        state.adapter(),
        state.receipts(),
        &arbiter,
        batch_op_id,
        base_op_seq,
        control_gen,
        &steps,
    )
    .await
    .map_err(map_host_err)?;

    InProcessOutput::json(&json!({
        "batch_op_id": result.batch_op_id,
        "control_generation": result.control_generation,
        "steps": result.steps,
        "stopped_early": result.stopped_early,
        "stop_reason": result.stop_reason,
    }))
}

async fn resolve_batch_step<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    item: &Value,
    control_gen: u64,
) -> Result<(BatchStep, ControlArbiter), AxpError> {
    let tab_id = require_u64(item, "tab")?;
    let ref_hex = require_str(item, "ref")?;
    let action = parse_batch_action(item)?;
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
    if payload.frame_id != tab.root_frame_id
        || payload.origin_id != tab.origin_id
        || payload.document_epoch != tab.document_epoch
    {
        return Err(invalid_params(
            "opaque_ref identity does not match live tab state",
        ));
    }
    state
        .check_tab_frame_isolation(tab_id, payload.frame_id)
        .map_err(map_host_err)?;
    tab.arbiter
        .check_agent_dispatch(Some(control_gen))
        .map_err(map_host_err)?;

    let step = BatchStep {
        frame_id: payload.frame_id,
        origin_id: payload.origin_id,
        slot_index: payload.slot_index,
        slot_generation: payload.slot_generation,
        action,
        expected_doc_epoch: payload.document_epoch,
        irreversible,
    };
    Ok((step, tab.arbiter))
}

fn parse_batch_action(item: &Value) -> Result<WireActionOp, AxpError> {
    match require_str(item, "action")? {
        "activate" => Ok(WireActionOp::Activate),
        "focus" => Ok(WireActionOp::Focus),
        "input_text" => {
            let text = require_str(item, "payload")?;
            Ok(WireActionOp::InputText {
                text: text.to_owned(),
            })
        }
        other => Err(invalid_params(format!(
            "unsupported batch action `{other}`; expected activate, focus, or input_text"
        ))),
    }
}

fn optional_bool(item: &Value, field: &str) -> Result<Option<bool>, AxpError> {
    match item.get(field) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Bool(flag)) => Ok(Some(*flag)),
        Some(_) => Err(invalid_params(format!("field `{field}` must be a boolean"))),
    }
}
