//! Handlers for `browser.control` (B11 4-guarantee takeover) and `browser.transfer` (B09).

use std::path::Path;
use std::time::Duration;

use axp_browser_net::{NetError, validate_transfer_id};
use axp_core::{Error as AxpError, InProcessOutput};
use serde_json::{Value, json};

use crate::adapter::EngineAdapter;
use crate::server::provider::schemas::{
    invalid_params, map_host_err, map_net_err, require_str, require_u64,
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
    match action {
        "stage_and_commit" => {
            let transfer_id = require_str(params, "transfer_id")?;
            let filename = require_str(params, "filename")?;
            let data = require_str(params, "data")?;
            let mut broker = state.transfer_broker().lock().await;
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
            }))
        }
        "cancel" => {
            let transfer_id = require_str(params, "transfer_id")?;
            validate_transfer_id(transfer_id).map_err(map_net_err)?;
            let mut broker = state.transfer_broker().lock().await;
            match broker.cancel_download(transfer_id) {
                Ok(()) | Err(NetError::TransferNotFound { .. }) => {}
                Err(err) => return Err(map_net_err(err)),
            }
            InProcessOutput::json(&json!({
                "transfer_id": transfer_id,
                "cancelled": true,
            }))
        }
        "check_upload" => {
            if params.get("base_dir").is_some_and(|v| !v.is_null()) {
                return Err(invalid_params(
                    "caller-supplied `base_dir` is not allowed; uploads are restricted to the host upload root",
                ));
            }
            let rel_path = require_str(params, "rel_path")?;
            let broker = state.transfer_broker().lock().await;
            let (_file, receipt) = broker
                .open_approved_upload(state.upload_root(), Path::new(rel_path))
                .map_err(map_net_err)?;
            InProcessOutput::json(&json!({
                "transfer_id": receipt.transfer_id,
                "filename": receipt.filename,
                "bytes": receipt.bytes,
                "sha256_hex": receipt.sha256_hex,
            }))
        }
        other => Err(invalid_params(format!(
            "unsupported transfer action `{other}`; expected stage_and_commit, cancel, or check_upload"
        ))),
    }
}
