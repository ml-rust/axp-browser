//! Handlers for `browser.control` (B11 4-guarantee takeover), `browser.transfer` (B09),
//! and `browser.capture` (M3 bounded visual snapshot).

use std::path::Path;
use std::time::Duration;

use axp_browser_net::{NetError, sha256_hex, validate_transfer_id};
use axp_browser_present::{
    CaptureBarrier, DEFAULT_VIEWPORT_HEIGHT, DEFAULT_VIEWPORT_WIDTH, MAX_CANVAS_DIM,
    validate_canvas_budget,
};
use axp_core::{Error as AxpError, InProcessOutput};
use serde_json::{Value, json};

use crate::adapter::EngineAdapter;
use crate::profile_registry::validate_profile_id_or_ephemeral;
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
    let (owner, new_gen, drain_ms) = state
        .mutate_tab(tab_id, |tab| {
            let new_gen = tab.arbiter.request_human_control();
            tab.surface_token = Some(surface_token.clone());
            (
                tab.arbiter.owner(),
                new_gen,
                tab.arbiter.takeover_drain_ms(),
            )
        })
        .await
        .map_err(map_host_err)?;

    let renderer_synced = push_generation_bounded(state, new_gen, drain_ms).await;
    InProcessOutput::json(&json!({
        "tab_id": tab_id,
        "owner": owner,
        "control_generation": new_gen,
        "surface_token": surface_token,
        "renderer_synced": renderer_synced,
    }))
}

async fn handle_pause<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    tab_id: u64,
) -> Result<InProcessOutput, AxpError> {
    let (owner, new_gen, drain_ms) = state
        .mutate_tab(tab_id, |tab| {
            let new_gen = tab.arbiter.request_human_control();
            (
                tab.arbiter.owner(),
                new_gen,
                tab.arbiter.takeover_drain_ms(),
            )
        })
        .await
        .map_err(map_host_err)?;

    let renderer_synced = push_generation_bounded(state, new_gen, drain_ms).await;
    InProcessOutput::json(&json!({
        "tab_id": tab_id,
        "owner": owner,
        "control_generation": new_gen,
        "renderer_synced": renderer_synced,
    }))
}

async fn handle_resume<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    tab_id: u64,
) -> Result<InProcessOutput, AxpError> {
    let (owner, new_gen, drain_ms) = state
        .mutate_tab(tab_id, |tab| {
            let keep_watching = tab.surface_token.is_some();
            let new_gen = tab.arbiter.release_human_control(keep_watching);
            (
                tab.arbiter.owner(),
                new_gen,
                tab.arbiter.takeover_drain_ms(),
            )
        })
        .await
        .map_err(map_host_err)?;

    let renderer_synced = push_generation_bounded(state, new_gen, drain_ms).await;
    InProcessOutput::json(&json!({
        "tab_id": tab_id,
        "owner": owner,
        "control_generation": new_gen,
        "renderer_synced": renderer_synced,
    }))
}

async fn push_generation_bounded<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    new_gen: u64,
    drain_ms: u64,
) -> bool {
    let deadline = Duration::from_millis(drain_ms);
    matches!(
        tokio::time::timeout(deadline, state.adapter().push_control_generation(new_gen)).await,
        Ok(Ok(ack)) if ack >= new_gen
    )
}

pub(crate) async fn handle_transfer<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<InProcessOutput, AxpError> {
    let action = require_str(params, "action")?;
    let profile_id = resolve_transfer_profile_id(state, params).await?;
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
