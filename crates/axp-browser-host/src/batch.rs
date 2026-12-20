//! Crash-safe bounded action batch executor backed by `ReceiptLedger` and `ControlArbiter`.

use axp_browser_ipc::WireActionOp;
use axp_browser_net::sha256_hex;
use axp_browser_proto::{ActionReceipt, ActionStatus};

use crate::adapter::{ActRequest, EngineAdapter};
use crate::control::ControlArbiter;
use crate::error::HostError;
use crate::receipts::{DispatchDecision, OutcomeWrite, ReceiptLedger};

/// Maximum number of steps permitted in a single bounded action batch.
pub const MAX_BATCH_STEPS: usize = 8;

/// Single step in a crash-safe bounded action batch.
#[derive(Debug, Clone, PartialEq)]
pub struct BatchStep {
    /// Target frame identifier.
    pub frame_id: u64,
    /// Expected origin identifier for the target frame.
    pub origin_id: u64,
    /// Target node slot index.
    pub slot_index: u32,
    /// Target node slot generation.
    pub slot_generation: u32,
    /// Semantic action operation payload.
    pub action: WireActionOp,
    /// Expected committed document epoch for the target frame.
    pub expected_doc_epoch: u64,
    /// Marks steps that cross an irreversible approval boundary and must run alone.
    pub irreversible: bool,
}

/// Terminal or stopped-early result returned by [`execute_bounded_batch`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BatchResult {
    /// Caller-supplied batch idempotency identifier.
    pub batch_op_id: String,
    /// Control generation checked before each step in the batch.
    pub control_generation: u64,
    /// Persisted receipts for steps attempted or replayed in order.
    pub steps: Vec<ActionReceipt>,
    /// `true` when execution stopped before all steps completed with `Verified`.
    pub stopped_early: bool,
    /// Machine-readable reason describing why execution stopped early.
    pub stop_reason: Option<String>,
}

/// Deterministically derive a step `op_id` as `SHA-256("axp-batch-v1:" || batch_op_id || ":" || step_idx)`.
#[must_use]
pub fn derive_step_op_id(batch_op_id: &str, step_idx: usize) -> String {
    let preimage = format!("axp-batch-v1:{batch_op_id}:{step_idx}");
    sha256_hex(preimage.as_bytes())
}

fn validate_batch(
    batch_op_id: &str,
    base_op_seq: u64,
    steps: &[BatchStep],
) -> Result<(), HostError> {
    if batch_op_id.trim().is_empty() {
        return Err(HostError::InvalidParams(
            "batch_op_id must not be empty".to_owned(),
        ));
    }
    if steps.is_empty() {
        return Err(HostError::InvalidParams(
            "batch must contain at least one step".to_owned(),
        ));
    }
    if steps.len() > MAX_BATCH_STEPS {
        return Err(HostError::InvalidParams(format!(
            "batch has {} steps, exceeding MAX_BATCH_STEPS ({MAX_BATCH_STEPS})",
            steps.len()
        )));
    }
    if steps.len() > 1 && steps.iter().any(|step| step.irreversible) {
        return Err(HostError::InvalidParams(
            "irreversible step must execute alone and cannot be batched with other steps"
                .to_owned(),
        ));
    }
    let last_offset = (steps.len() - 1) as u64;
    if base_op_seq.checked_add(last_offset).is_none() {
        return Err(HostError::InvalidParams(format!(
            "base_op_seq ({base_op_seq}) overflows u64 across {} steps",
            steps.len()
        )));
    }
    Ok(())
}

fn stop_batch(
    batch_op_id: &str,
    control_generation: u64,
    receipts: Vec<ActionReceipt>,
    reason: String,
) -> BatchResult {
    BatchResult {
        batch_op_id: batch_op_id.to_owned(),
        control_generation,
        steps: receipts,
        stopped_early: true,
        stop_reason: Some(reason),
    }
}

async fn dispatch_fresh_step<E: EngineAdapter>(
    engine: &E,
    ledger: &ReceiptLedger,
    step: &BatchStep,
    step_op_id: String,
    step_op_seq: u64,
    expected_control_gen: u64,
    step_idx: usize,
) -> Result<(ActionReceipt, Option<String>), HostError> {
    let request = ActRequest {
        frame_id: step.frame_id,
        origin_id: step.origin_id,
        document_epoch: step.expected_doc_epoch,
        control_generation: expected_control_gen,
        slot_index: step.slot_index,
        slot_generation: step.slot_generation,
        op: step.action.clone(),
    };

    let (receipt, stop_reason) = match engine.act(request).await {
        Ok(outcome) if outcome.applied => (
            ActionReceipt {
                op_id: step_op_id,
                op_seq: step_op_seq,
                status: ActionStatus::Verified,
                reason: outcome.detail,
                document_epoch: step.expected_doc_epoch,
            },
            None,
        ),
        Ok(outcome) => (
            ActionReceipt {
                op_id: step_op_id,
                op_seq: step_op_seq,
                status: ActionStatus::Failed,
                reason: outcome
                    .detail
                    .or_else(|| Some("action_not_applied".to_owned())),
                document_epoch: step.expected_doc_epoch,
            },
            Some(format!("step_{step_idx}_failed")),
        ),
        Err(err) => (
            ActionReceipt {
                op_id: step_op_id,
                op_seq: step_op_seq,
                status: ActionStatus::OutcomeUnknown,
                reason: Some(err.to_string()),
                document_epoch: step.expected_doc_epoch,
            },
            Some(format!("step_{step_idx}_outcome_unknown")),
        ),
    };

    let (final_receipt, final_stop_reason) = match ledger.record_outcome(receipt.clone())? {
        OutcomeWrite::Applied => (receipt, stop_reason),
        OutcomeWrite::AlreadyTerminal(existing) => {
            let reason = match existing.status {
                ActionStatus::Verified => None,
                ActionStatus::OutcomeUnknown => Some(format!("step_{step_idx}_outcome_unknown")),
                ActionStatus::Failed => Some(format!("step_{step_idx}_failed")),
                ActionStatus::Rejected => Some(format!("step_{step_idx}_rejected")),
                ActionStatus::Dispatched => Some(format!("step_{step_idx}_already_terminal")),
            };
            (existing, reason)
        }
    };
    Ok((final_receipt, final_stop_reason))
}

/// Execute up to [`MAX_BATCH_STEPS`] actions sequentially with write-ahead `ReceiptLedger`
/// persistence, deterministic per-step `op_id` derivation, and `control_generation` fencing.
///
/// Before each step, this checks `arbiter.check_agent_dispatch(Some(expected_control_gen))`.
/// On replay of an existing `step_op_id`, the persisted receipt is returned without re-dispatch.
/// If any step is non-`Verified` (replayed or fresh), execution stops immediately and returns all
/// receipts collected through that step.
pub async fn execute_bounded_batch<E: EngineAdapter>(
    engine: &E,
    ledger: &ReceiptLedger,
    arbiter: &ControlArbiter,
    batch_op_id: &str,
    base_op_seq: u64,
    expected_control_gen: u64,
    steps: &[BatchStep],
) -> Result<BatchResult, HostError> {
    validate_batch(batch_op_id, base_op_seq, steps)?;

    let mut receipts = Vec::with_capacity(steps.len());
    for (step_idx, step) in steps.iter().enumerate() {
        if arbiter
            .check_agent_dispatch(Some(expected_control_gen))
            .is_err()
        {
            return Ok(stop_batch(
                batch_op_id,
                expected_control_gen,
                receipts,
                "control_generation_changed".to_owned(),
            ));
        }

        let step_op_id = derive_step_op_id(batch_op_id, step_idx);
        let step_op_seq = base_op_seq.checked_add(step_idx as u64).ok_or_else(|| {
            HostError::InvalidParams(format!(
                "base_op_seq ({base_op_seq}) overflows u64 at step {step_idx}"
            ))
        })?;

        match ledger.begin_dispatch(&step_op_id, step_op_seq)? {
            DispatchDecision::Existing(existing) => {
                let status = existing.status;
                receipts.push(existing);
                if status != ActionStatus::Verified {
                    return Ok(stop_batch(
                        batch_op_id,
                        expected_control_gen,
                        receipts,
                        format!("replayed_non_verified_step_{step_idx}"),
                    ));
                }
            }
            DispatchDecision::RejectedExpired { op_seq, watermark } => {
                let rejected = ActionReceipt {
                    op_id: step_op_id,
                    op_seq,
                    status: ActionStatus::Rejected,
                    reason: Some(format!(
                        "op_seq {op_seq} is at or below evicted watermark {watermark}"
                    )),
                    document_epoch: step.expected_doc_epoch,
                };
                receipts.push(rejected);
                return Ok(stop_batch(
                    batch_op_id,
                    expected_control_gen,
                    receipts,
                    format!("step_{step_idx}_expired"),
                ));
            }
            DispatchDecision::Proceed => {
                let (receipt, stop_reason) = dispatch_fresh_step(
                    engine,
                    ledger,
                    step,
                    step_op_id,
                    step_op_seq,
                    expected_control_gen,
                    step_idx,
                )
                .await?;
                receipts.push(receipt);
                if let Some(reason) = stop_reason {
                    return Ok(stop_batch(
                        batch_op_id,
                        expected_control_gen,
                        receipts,
                        reason,
                    ));
                }
            }
        }
    }

    Ok(BatchResult {
        batch_op_id: batch_op_id.to_owned(),
        control_generation: expected_control_gen,
        steps: receipts,
        stopped_early: false,
        stop_reason: None,
    })
}
