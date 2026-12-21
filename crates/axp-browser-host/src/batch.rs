//! Crash-safe bounded action batch executor backed by `ReceiptLedger` and `ControlArbiter`.

use std::future::Future;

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
    /// When `true`, redact `outcome.detail` and persisted `ActionReceipt.reason`.
    pub redact_detail: bool,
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
                reason: if step.redact_detail {
                    Some("secret filled".to_owned())
                } else {
                    outcome.detail
                },
                document_epoch: step.expected_doc_epoch,
            },
            None,
        ),
        Ok(outcome) => (
            ActionReceipt {
                op_id: step_op_id,
                op_seq: step_op_seq,
                status: ActionStatus::Failed,
                reason: if step.redact_detail {
                    Some("secret fill failed".to_owned())
                } else {
                    outcome
                        .detail
                        .or_else(|| Some("action_not_applied".to_owned()))
                },
                document_epoch: step.expected_doc_epoch,
            },
            Some(format!("step_{step_idx}_failed")),
        ),
        Err(err) => (
            ActionReceipt {
                op_id: step_op_id,
                op_seq: step_op_seq,
                status: ActionStatus::OutcomeUnknown,
                reason: if step.redact_detail {
                    Some("secret fill failed".to_owned())
                } else {
                    Some(err.to_string())
                },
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
    execute_bounded_batch_with_guard(
        engine,
        ledger,
        batch_op_id,
        base_op_seq,
        expected_control_gen,
        steps,
        |_step_idx, _step_op_id, _step_op_seq| async move {
            arbiter.check_agent_dispatch(Some(expected_control_gen))
        },
    )
    .await
}

/// Execute a bounded action batch using a caller-supplied per-step dispatch guard.
///
/// The guard runs immediately before each step's receipt check and action dispatch. Returning
/// `HumanControlActive` or `StaleControlGeneration` stops the batch early with
/// `"control_generation_changed"`. The returned guard stays alive until the step's outcome is
/// persisted.
pub(crate) async fn execute_bounded_batch_with_guard<E, G, F, Fut>(
    engine: &E,
    ledger: &ReceiptLedger,
    batch_op_id: &str,
    base_op_seq: u64,
    expected_control_gen: u64,
    steps: &[BatchStep],
    mut acquire_step_guard: F,
) -> Result<BatchResult, HostError>
where
    E: EngineAdapter,
    F: FnMut(usize, String, u64) -> Fut,
    Fut: Future<Output = Result<G, HostError>>,
{
    validate_batch(batch_op_id, base_op_seq, steps)?;

    let mut receipts = Vec::with_capacity(steps.len());
    for (step_idx, step) in steps.iter().enumerate() {
        let step_op_id = derive_step_op_id(batch_op_id, step_idx);
        let step_op_seq = base_op_seq.checked_add(step_idx as u64).ok_or_else(|| {
            HostError::InvalidParams(format!(
                "base_op_seq ({base_op_seq}) overflows u64 at step {step_idx}"
            ))
        })?;

        let step_guard = match acquire_step_guard(step_idx, step_op_id.clone(), step_op_seq).await {
            Ok(guard) => guard,
            Err(
                HostError::HumanControlActive { .. } | HostError::StaleControlGeneration { .. },
            ) => {
                return Ok(stop_batch(
                    batch_op_id,
                    expected_control_gen,
                    receipts,
                    "control_generation_changed".to_owned(),
                ));
            }
            Err(err) => return Err(err),
        };

        let ctx = GuardedStep {
            step,
            op_id: step_op_id,
            op_seq: step_op_seq,
            expected_control_gen,
            step_idx,
        };
        let (receipt, stop_reason) = run_guarded_step(engine, ledger, ctx, step_guard).await?;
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

    Ok(BatchResult {
        batch_op_id: batch_op_id.to_owned(),
        control_generation: expected_control_gen,
        steps: receipts,
        stopped_early: false,
        stop_reason: None,
    })
}

struct GuardedStep<'a> {
    step: &'a BatchStep,
    op_id: String,
    op_seq: u64,
    expected_control_gen: u64,
    step_idx: usize,
}

async fn run_guarded_step<E: EngineAdapter, G>(
    engine: &E,
    ledger: &ReceiptLedger,
    ctx: GuardedStep<'_>,
    step_guard: G,
) -> Result<(ActionReceipt, Option<String>), HostError> {
    match ledger.begin_dispatch(&ctx.op_id, ctx.op_seq)? {
        DispatchDecision::Existing(existing) => {
            drop(step_guard);
            let reason = (existing.status != ActionStatus::Verified)
                .then(|| format!("replayed_non_verified_step_{}", ctx.step_idx));
            Ok((existing, reason))
        }
        DispatchDecision::RejectedExpired { op_seq, watermark } => {
            drop(step_guard);
            let rejected = ActionReceipt {
                op_id: ctx.op_id,
                op_seq,
                status: ActionStatus::Rejected,
                reason: Some(format!(
                    "op_seq {op_seq} is at or below evicted watermark {watermark}"
                )),
                document_epoch: ctx.step.expected_doc_epoch,
            };
            Ok((rejected, Some(format!("step_{}_expired", ctx.step_idx))))
        }
        DispatchDecision::Proceed => {
            let outcome = dispatch_fresh_step(
                engine,
                ledger,
                ctx.step,
                ctx.op_id,
                ctx.op_seq,
                ctx.expected_control_gen,
                ctx.step_idx,
            )
            .await;
            drop(step_guard);
            outcome
        }
    }
}
