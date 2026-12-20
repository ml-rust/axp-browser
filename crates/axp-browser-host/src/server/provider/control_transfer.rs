//! Handlers for `browser.control` (B11 4-guarantee takeover), `browser.transfer` (B09),
//! and `browser.capture` (M3 bounded visual snapshot).

use std::path::Path;
use std::sync::{Arc, Mutex as StdMutex};
use std::time::Duration;

use axp_browser_net::{NetError, sha256_hex, validate_transfer_id};
use axp_browser_present::{
    CaptureBarrier, DEFAULT_VIEWPORT_HEIGHT, DEFAULT_VIEWPORT_WIDTH, MAX_CANVAS_DIM,
    validate_canvas_budget,
};
use axp_browser_proto::{
    ActionReceipt, ActionStatus, BROWSER_CAPTURE, BROWSER_CONTROL, BROWSER_TRANSFER, ControlOwner,
    ModalityKind,
};
use axp_core::{Error as AxpError, InProcessOutput};
use serde_json::{Value, json};

use crate::adapter::EngineAdapter;
use crate::control::{TabInFlightTracker, TakeoverPhase};
use crate::error::HostError;
use crate::profile_registry::validate_profile_id_or_ephemeral;
use crate::receipts::OutcomeWrite;
use crate::server::provider::schemas::{
    invalid_params, map_host_err, map_net_err, optional_str, optional_u64, require_str, require_u64,
};
use crate::server::state::{BrowserServerState, mint_surface_token};

pub(crate) async fn handle_control<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<InProcessOutput, AxpError> {
    let tab_id = require_u64(params, "tab_id")?;
    let action = require_str(params, "action")?;
    let tab = state.get_tab(tab_id).await.map_err(map_host_err)?;
    state
        .subsystems()
        .check_agent_capability(state.session_id(), &tab.profile_id, BROWSER_CONTROL)
        .map_err(map_host_err)?;

    match action {
        "watch" => {
            let (owner, control_generation) = state
                .mutate_tab(tab_id, |tab| {
                    tab.arbiter.watch();
                    (tab.arbiter.owner(), tab.arbiter.control_generation())
                })
                .await
                .map_err(map_host_err)?;
            InProcessOutput::json(&json!({
                "tab_id": tab_id,
                "owner": owner,
                "control_generation": control_generation,
            }))
        }
        "detach" => {
            let (owner, control_generation) = state
                .mutate_tab(tab_id, |tab| {
                    tab.arbiter.detach();
                    tab.surface_token = None;
                    (tab.arbiter.owner(), tab.arbiter.control_generation())
                })
                .await
                .map_err(map_host_err)?;
            InProcessOutput::json(&json!({
                "tab_id": tab_id,
                "owner": owner,
                "control_generation": control_generation,
            }))
        }
        "request_control" => handle_request_control(state, tab_id).await,
        "pause" => handle_pause(state, tab_id).await,
        "resume" => handle_resume(state, tab_id).await,
        other => Err(invalid_params(format!(
            "unsupported control action `{other}`; expected watch, request_control, pause, resume, or detach"
        ))),
    }
}

async fn handle_request_control<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    tab_id: u64,
) -> Result<InProcessOutput, AxpError> {
    let surface_token = mint_surface_token().map_err(map_host_err)?;
    let (new_gen, drain_ms, tracker, profile_id, document_epoch) = state
        .mutate_tab(tab_id, |tab| {
            let new_gen = tab.arbiter.request_human_control();
            tab.surface_token = Some(surface_token.clone());
            (
                new_gen,
                tab.arbiter.takeover_drain_ms(),
                Arc::clone(&tab.in_flight),
                tab.profile_id.clone(),
                tab.document_epoch,
            )
        })
        .await
        .map_err(map_host_err)?;

    let (renderer_synced, renderer_warning, disclosed_unknowns, unresolved_untracked_ops) =
        run_takeover_drain(
            state,
            new_gen,
            drain_ms,
            tracker,
            &profile_id,
            document_epoch,
        )
        .await?;
    let owner = state
        .mutate_tab(tab_id, |tab| {
            if tab.arbiter.takeover_phase() == TakeoverPhase::TakeoverDraining
                && tab.arbiter.control_generation() == new_gen
            {
                tab.arbiter.finish_takeover();
            }
            tab.arbiter.owner()
        })
        .await
        .map_err(map_host_err)?;

    let mut payload = json!({
        "tab_id": tab_id,
        "owner": owner,
        "control_generation": new_gen,
        "surface_token": surface_token,
        "renderer_synced": renderer_synced,
        "disclosed_unknowns": disclosed_unknowns,
        "unresolved_untracked_ops": unresolved_untracked_ops,
    });
    if let (Some(warning), Some(obj)) = (renderer_warning, payload.as_object_mut()) {
        obj.insert("renderer_warning".to_owned(), Value::String(warning));
    }
    InProcessOutput::json(&payload)
}

async fn handle_pause<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    tab_id: u64,
) -> Result<InProcessOutput, AxpError> {
    let (new_gen, drain_ms, tracker, profile_id, document_epoch) = state
        .mutate_tab(tab_id, |tab| {
            let new_gen = tab.arbiter.request_human_control();
            (
                new_gen,
                tab.arbiter.takeover_drain_ms(),
                Arc::clone(&tab.in_flight),
                tab.profile_id.clone(),
                tab.document_epoch,
            )
        })
        .await
        .map_err(map_host_err)?;

    let (renderer_synced, renderer_warning, disclosed_unknowns, unresolved_untracked_ops) =
        run_takeover_drain(
            state,
            new_gen,
            drain_ms,
            tracker,
            &profile_id,
            document_epoch,
        )
        .await?;
    let owner = state
        .mutate_tab(tab_id, |tab| {
            if tab.arbiter.takeover_phase() == TakeoverPhase::TakeoverDraining
                && tab.arbiter.control_generation() == new_gen
            {
                tab.arbiter.finish_takeover();
            }
            tab.arbiter.owner()
        })
        .await
        .map_err(map_host_err)?;

    let mut payload = json!({
        "tab_id": tab_id,
        "owner": owner,
        "control_generation": new_gen,
        "renderer_synced": renderer_synced,
        "disclosed_unknowns": disclosed_unknowns,
        "unresolved_untracked_ops": unresolved_untracked_ops,
    });
    if let (Some(warning), Some(obj)) = (renderer_warning, payload.as_object_mut()) {
        obj.insert("renderer_warning".to_owned(), Value::String(warning));
    }
    InProcessOutput::json(&payload)
}

async fn handle_resume<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    tab_id: u64,
) -> Result<InProcessOutput, AxpError> {
    let (keep_watching, next_gen, drain_ms) = state
        .mutate_tab(tab_id, |tab| {
            if tab.arbiter.owner() != ControlOwner::Human
                || tab.arbiter.takeover_phase() != TakeoverPhase::HumanLive
            {
                return Err(HostError::InvalidParams(format!(
                    "tab {tab_id} cannot resume in phase {:?}",
                    tab.arbiter.takeover_phase()
                )));
            }
            tab.arbiter.begin_resume();
            let next_gen = tab.arbiter.control_generation().saturating_add(1);
            let keep_watching = tab.surface_token.is_some();
            Ok((keep_watching, next_gen, tab.arbiter.takeover_drain_ms()))
        })
        .await
        .map_err(map_host_err)?
        .map_err(map_host_err)?;

    let (renderer_synced, renderer_warning) =
        push_generation_bounded(state, next_gen, Duration::from_millis(drain_ms)).await;
    let (owner, final_gen) = state
        .mutate_tab(tab_id, |tab| {
            let phase_matches = tab.arbiter.takeover_phase() == TakeoverPhase::AgentResuming
                && tab.arbiter.control_generation().saturating_add(1) == next_gen;
            if phase_matches {
                if renderer_synced {
                    tab.arbiter.release_human_control(keep_watching);
                } else {
                    tab.arbiter.finish_takeover();
                }
            }
            (tab.arbiter.owner(), tab.arbiter.control_generation())
        })
        .await
        .map_err(map_host_err)?;

    let mut payload = json!({
        "tab_id": tab_id,
        "owner": owner,
        "control_generation": final_gen,
        "renderer_synced": renderer_synced,
    });
    if let (Some(warning), Some(obj)) = (renderer_warning, payload.as_object_mut()) {
        obj.insert("renderer_warning".to_owned(), Value::String(warning));
    }
    InProcessOutput::json(&payload)
}

async fn run_takeover_drain<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    new_gen: u64,
    drain_ms: u64,
    tracker: Arc<StdMutex<TabInFlightTracker>>,
    profile_id: &str,
    document_epoch: u64,
) -> Result<(bool, Option<String>, Vec<ActionReceipt>, usize), AxpError> {
    let deadline = Duration::from_millis(drain_ms);
    let ((renderer_synced, renderer_warning), ()) = tokio::join!(
        push_generation_bounded(state, new_gen, deadline),
        wait_for_in_flight_drain(Arc::clone(&tracker), deadline),
    );
    let unresolved = tracker
        .lock()
        .map_or_else(|_| Vec::new(), |guard| guard.snapshot_unresolved());
    let mut disclosed_unknowns = Vec::new();
    let mut unresolved_untracked_ops = 0usize;
    let mut ops_with_id = Vec::new();
    for op in unresolved {
        if let Some(op_id) = op.op_id {
            ops_with_id.push((op_id, op.op_seq, op.document_epoch));
        } else {
            unresolved_untracked_ops = unresolved_untracked_ops.saturating_add(1);
        }
    }
    if !ops_with_id.is_empty() {
        let receipts = state
            .receipts_for_profile(profile_id)
            .map_err(map_host_err)?;
        for (op_id, op_seq, op_epoch) in ops_with_id {
            let unknown = ActionReceipt {
                op_id,
                op_seq,
                status: ActionStatus::OutcomeUnknown,
                reason: Some("takeover drain deadline exceeded".to_owned()),
                document_epoch: if op_epoch > 0 {
                    op_epoch
                } else {
                    document_epoch
                },
            };
            match receipts
                .record_outcome(unknown.clone())
                .map_err(map_host_err)?
            {
                OutcomeWrite::Applied => disclosed_unknowns.push(unknown),
                OutcomeWrite::AlreadyTerminal(existing)
                    if existing.status == ActionStatus::OutcomeUnknown =>
                {
                    disclosed_unknowns.push(existing);
                }
                OutcomeWrite::AlreadyTerminal(_) => {}
            }
        }
    }
    Ok((
        renderer_synced,
        renderer_warning,
        disclosed_unknowns,
        unresolved_untracked_ops,
    ))
}

async fn wait_for_in_flight_drain(tracker: Arc<StdMutex<TabInFlightTracker>>, deadline: Duration) {
    let notify = match tracker.lock() {
        Ok(guard) => {
            if guard.is_empty() {
                return;
            }
            guard.drain_notify()
        }
        Err(_) => return,
    };
    let _ = tokio::time::timeout(deadline, async {
        loop {
            let notified = notify.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            let empty = tracker.lock().is_ok_and(|guard| guard.is_empty());
            if empty {
                return;
            }
            notified.await;
        }
    })
    .await;
}

async fn push_generation_bounded<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    new_gen: u64,
    deadline: Duration,
) -> (bool, Option<String>) {
    match tokio::time::timeout(deadline, state.adapter().push_control_generation(new_gen)).await {
        Ok(Ok(ack)) if ack >= new_gen => (true, None),
        Ok(Ok(ack)) => (
            false,
            Some(format!(
                "renderer acknowledged stale control_generation {ack} (expected >= {new_gen})"
            )),
        ),
        Ok(Err(err)) => (false, Some(err.to_string())),
        Err(_) => (
            false,
            Some(format!(
                "push_control_generation({new_gen}) timed out after {}ms",
                deadline.as_millis()
            )),
        ),
    }
}

pub(crate) async fn handle_transfer<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<InProcessOutput, AxpError> {
    let action = require_str(params, "action")?;
    let profile_id = resolve_transfer_profile_id(state, params).await?;
    state
        .subsystems()
        .check_agent_capability(state.session_id(), &profile_id, BROWSER_TRANSFER)
        .map_err(map_host_err)?;
    let (broker_lock, upload_root) = state
        .transfer_for_profile(&profile_id)
        .map_err(map_host_err)?;
    match action {
        "stage_and_commit" => {
            let transfer_id = require_str(params, "transfer_id")?;
            let filename = require_str(params, "filename")?;
            let data = require_str(params, "data")?;
            let mut broker = broker_lock.lock().await;
            broker
                .begin_download(transfer_id, filename)
                .map_err(map_net_err)?;
            if let Err(err) = broker.write_chunk(transfer_id, data.as_bytes()) {
                let _ = broker.cancel_download(transfer_id);
                return Err(map_net_err(err));
            }
            let receipt = broker.finish_download(transfer_id).map_err(map_net_err)?;
            InProcessOutput::json(&json!({
                "transfer_id": receipt.transfer_id,
                "filename": receipt.filename,
                "bytes": receipt.bytes,
                "sha256_hex": receipt.sha256_hex,
                "path": receipt.path.display().to_string(),
                "profile_id": profile_id,
            }))
        }
        "cancel" => {
            let transfer_id = require_str(params, "transfer_id")?;
            validate_transfer_id(transfer_id).map_err(map_net_err)?;
            let mut broker = broker_lock.lock().await;
            match broker.cancel_download(transfer_id) {
                Ok(()) | Err(NetError::TransferNotFound { .. }) => {}
                Err(err) => return Err(map_net_err(err)),
            }
            InProcessOutput::json(&json!({
                "transfer_id": transfer_id,
                "cancelled": true,
                "profile_id": profile_id,
            }))
        }
        "check_upload" => {
            if params.get("base_dir").is_some_and(|v| !v.is_null()) {
                return Err(invalid_params(
                    "caller-supplied `base_dir` is not allowed; uploads are restricted to the host upload root",
                ));
            }
            let rel_path = require_str(params, "rel_path")?;
            let broker = broker_lock.lock().await;
            let (_file, receipt) = broker
                .open_approved_upload(&upload_root, Path::new(rel_path))
                .map_err(map_net_err)?;
            InProcessOutput::json(&json!({
                "transfer_id": receipt.transfer_id,
                "filename": receipt.filename,
                "bytes": receipt.bytes,
                "sha256_hex": receipt.sha256_hex,
                "profile_id": profile_id,
            }))
        }
        other => Err(invalid_params(format!(
            "unsupported transfer action `{other}`; expected stage_and_commit, cancel, or check_upload"
        ))),
    }
}

async fn resolve_transfer_profile_id<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<String, AxpError> {
    if let Some(profile_id) = optional_str(params, "profile_id")? {
        validate_profile_id_or_ephemeral(profile_id).map_err(map_host_err)?;
        return Ok(profile_id.to_owned());
    }
    if let Some(tab_id) = optional_u64(params, "tab_id")? {
        let tab = state.get_tab(tab_id).await.map_err(map_host_err)?;
        return Ok(tab.profile_id);
    }
    Ok(state.default_profile_id().to_owned())
}

pub(crate) async fn handle_capture<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<InProcessOutput, AxpError> {
    let tab_id = require_u64(params, "tab_id")?;
    let expected_viewport_rev = optional_u64(params, "expected_viewport_rev")?;
    let scale = parse_capture_scale(params)?;

    let tab = state.get_tab(tab_id).await.map_err(map_host_err)?;
    state
        .subsystems()
        .check_agent_capability(state.session_id(), &tab.profile_id, BROWSER_CAPTURE)
        .map_err(map_host_err)?;
    state
        .subsystems()
        .check_agent_modality(
            state.session_id(),
            tab_id,
            &tab.profile_id,
            ModalityKind::Image,
        )
        .map_err(map_host_err)?;
    let pinned_rev = expected_viewport_rev.unwrap_or(tab.viewport_rev);
    let mut barrier = CaptureBarrier::new(pinned_rev);
    barrier
        .begin_display_lists()
        .map_err(|err| AxpError::ExecutionFailed {
            reason: err.to_string(),
        })?;
    barrier
        .display_lists_ready(tab.viewport_rev)
        .map_err(|err| AxpError::ExecutionFailed {
            reason: err.to_string(),
        })?;

    let (max_width, max_height) = scaled_canvas_bounds(scale);
    validate_canvas_budget(max_width, max_height).map_err(|err| AxpError::ExecutionFailed {
        reason: err.to_string(),
    })?;

    let captured = state
        .adapter()
        .capture(tab.root_frame_id, max_width, max_height)
        .await
        .map_err(map_host_err)?;
    barrier
        .frame_ready(tab.viewport_rev)
        .map_err(|err| AxpError::ExecutionFailed {
            reason: err.to_string(),
        })?;

    let expected_bytes =
        validate_canvas_budget(captured.width, captured.height).map_err(|err| {
            AxpError::ExecutionFailed {
                reason: err.to_string(),
            }
        })?;
    if captured.rgba.len() as u64 != expected_bytes {
        return Err(AxpError::ExecutionFailed {
            reason: format!(
                "capture buffer size mismatch: expected {expected_bytes} bytes, got {}",
                captured.rgba.len()
            ),
        });
    }

    let digest_hex = sha256_hex(&captured.rgba);
    InProcessOutput::json(&json!({
        "tab_id": tab_id,
        "frame_id": tab.root_frame_id,
        "document_epoch": tab.document_epoch,
        "viewport_rev": tab.viewport_rev,
        "width": captured.width,
        "height": captured.height,
        "digest_hex": digest_hex,
    }))
}

fn parse_capture_scale(params: &Value) -> Result<f64, AxpError> {
    let scale = match params.get("scale") {
        None | Some(Value::Null) => 1.0,
        Some(value) => value
            .as_f64()
            .ok_or_else(|| invalid_params("field `scale` must be a finite number"))?,
    };
    if !scale.is_finite() || !(0.25..=4.0).contains(&scale) {
        return Err(invalid_params(format!(
            "field `scale` must be within 0.25..=4.0, got {scale}"
        )));
    }
    Ok(scale)
}

#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
fn scaled_canvas_bounds(scale: f64) -> (u32, u32) {
    let raw_w = f64::from(DEFAULT_VIEWPORT_WIDTH) * scale;
    let raw_h = f64::from(DEFAULT_VIEWPORT_HEIGHT) * scale;
    let max_dim = f64::from(MAX_CANVAS_DIM);
    let factor = (max_dim / raw_w).min(max_dim / raw_h).min(1.0);
    let width = ((raw_w * factor).round() as u32).clamp(1, MAX_CANVAS_DIM);
    let height = ((raw_h * factor).round() as u32).clamp(1, MAX_CANVAS_DIM);
    (width, height)
}
