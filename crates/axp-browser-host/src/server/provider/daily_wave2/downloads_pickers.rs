//! Picker, safety, and default-directory handlers for `browser.downloads.*`.

use axp_browser_proto::{
    BROWSER_DOWNLOADS_DIRECTORY_PICKER_OPEN, BROWSER_DOWNLOADS_DISCARD_DANGEROUS,
    BROWSER_DOWNLOADS_DRAG_FILE_UPLOAD, BROWSER_DOWNLOADS_FILE_PICKER_OPEN,
    BROWSER_DOWNLOADS_KEEP_DANGEROUS, BROWSER_DOWNLOADS_OPEN_DOWNLOADED_FILE,
    BROWSER_DOWNLOADS_SAVE_FILE_PICKER_OPEN, BROWSER_DOWNLOADS_SET_DEFAULT_DIR,
};
use axp_browser_store::StoredSetting;
use axp_core::{Error as AxpError, InProcessOutput};
use serde_json::{Value, json};

use super::downloads::{get_download_or_err, map_store_err};
use crate::adapter::EngineAdapter;
use crate::server::provider::handlers::check_cap;
use crate::server::provider::mutation_safety::optional_bool;
use crate::server::provider::schemas::{invalid_params, optional_str, require_str};
use crate::server::state::BrowserServerState;

fn parse_string_list(params: &Value, key: &str) -> Result<Vec<String>, AxpError> {
    match params.get(key) {
        None => Ok(Vec::new()),
        Some(Value::Array(items)) => items
            .iter()
            .map(|v| {
                v.as_str()
                    .map(str::to_owned)
                    .ok_or_else(|| invalid_params(format!("`{key}` entries must be strings")))
            })
            .collect(),
        Some(_) => Err(invalid_params(format!(
            "`{key}` must be an array of strings"
        ))),
    }
}

/// Open a file picker dialog descriptor and return validated selection metadata.
pub(crate) async fn handle_file_picker_open<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<InProcessOutput, AxpError> {
    check_cap(
        state,
        state.default_profile_id(),
        BROWSER_DOWNLOADS_FILE_PICKER_OPEN,
    )?;
    let multiple = optional_bool(params, "multiple")?.unwrap_or(false);
    let accept = parse_string_list(params, "accept")?;
    let selected_paths = parse_string_list(params, "selected_paths")?;
    let dry_run = optional_bool(params, "dry_run")?.unwrap_or(false);
    InProcessOutput::json(&json!({
        "dry_run": dry_run,
        "revision": state.daily_store().revision(),
        "picker": "file",
        "multiple": multiple,
        "accept": accept,
        "selected_paths": selected_paths,
        "status": "ready",
    }))
}

/// Open a directory picker dialog descriptor and return validated selection metadata.
pub(crate) async fn handle_directory_picker_open<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<InProcessOutput, AxpError> {
    check_cap(
        state,
        state.default_profile_id(),
        BROWSER_DOWNLOADS_DIRECTORY_PICKER_OPEN,
    )?;
    let start_in = optional_str(params, "start_in")?;
    let selected_dir = optional_str(params, "selected_dir")?;
    let dry_run = optional_bool(params, "dry_run")?.unwrap_or(false);
    InProcessOutput::json(&json!({
        "dry_run": dry_run,
        "revision": state.daily_store().revision(),
        "picker": "directory",
        "start_in": start_in,
        "selected_dir": selected_dir,
        "status": "ready",
    }))
}

/// Open a save-file picker dialog descriptor.
pub(crate) async fn handle_save_file_picker_open<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<InProcessOutput, AxpError> {
    check_cap(
        state,
        state.default_profile_id(),
        BROWSER_DOWNLOADS_SAVE_FILE_PICKER_OPEN,
    )?;
    let suggested_name = optional_str(params, "suggested_name")?.unwrap_or("untitled");
    let accept = parse_string_list(params, "accept")?;
    let save_path = optional_str(params, "save_path")?;
    let dry_run = optional_bool(params, "dry_run")?.unwrap_or(false);
    InProcessOutput::json(&json!({
        "dry_run": dry_run,
        "revision": state.daily_store().revision(),
        "picker": "save_file",
        "suggested_name": suggested_name,
        "accept": accept,
        "save_path": save_path,
        "status": "ready",
    }))
}

/// Validate and stage local files for drag-and-drop upload.
pub(crate) async fn handle_drag_file_upload<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<InProcessOutput, AxpError> {
    check_cap(
        state,
        state.default_profile_id(),
        BROWSER_DOWNLOADS_DRAG_FILE_UPLOAD,
    )?;
    let paths = parse_string_list(params, "paths")?;
    if paths.is_empty() {
        return Err(invalid_params(
            "`paths` must contain at least one file path",
        ));
    }
    let target = optional_str(params, "target")?;
    let dry_run = optional_bool(params, "dry_run")?.unwrap_or(false);
    InProcessOutput::json(&json!({
        "dry_run": dry_run,
        "revision": state.daily_store().revision(),
        "target": target,
        "paths": paths,
        "count": paths.len(),
        "status": "staged",
    }))
}

async fn set_dangerous_decision<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    cap: &str,
    params: &Value,
    decision: &str,
    next_status: Option<&str>,
) -> Result<InProcessOutput, AxpError> {
    check_cap(state, state.default_profile_id(), cap)?;
    let id = require_str(params, "id")?;
    let dry_run = optional_bool(params, "dry_run")?.unwrap_or(false);
    let daily = state.daily_store();
    let mut record = get_download_or_err(state, id)?;
    record.dangerous_decision = Some(decision.to_owned());
    if let Some(status) = next_status {
        record.status = status.to_owned();
    }
    record.updated_at_ms = daily.now_millis();
    if dry_run {
        return InProcessOutput::json(&json!({
            "dry_run": true,
            "revision": daily.revision(),
            "download": record,
        }));
    }
    daily.store().put_download(&record).map_err(map_store_err)?;
    let revision = daily.bump_revision();
    InProcessOutput::json(&json!({ "revision": revision, "download": record }))
}

/// Keep a download flagged as dangerous.
pub(crate) async fn handle_keep_dangerous<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<InProcessOutput, AxpError> {
    set_dangerous_decision(
        state,
        BROWSER_DOWNLOADS_KEEP_DANGEROUS,
        params,
        "keep",
        None,
    )
    .await
}

/// Discard a download flagged as dangerous.
pub(crate) async fn handle_discard_dangerous<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<InProcessOutput, AxpError> {
    set_dangerous_decision(
        state,
        BROWSER_DOWNLOADS_DISCARD_DANGEROUS,
        params,
        "discard",
        Some("canceled"),
    )
    .await
}

/// Return open-handler metadata for a completed downloaded file.
pub(crate) async fn handle_open_downloaded_file<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<InProcessOutput, AxpError> {
    check_cap(
        state,
        state.default_profile_id(),
        BROWSER_DOWNLOADS_OPEN_DOWNLOADED_FILE,
    )?;
    let id = require_str(params, "id")?;
    let dry_run = optional_bool(params, "dry_run")?.unwrap_or(false);
    let record = get_download_or_err(state, id)?;
    InProcessOutput::json(&json!({
        "dry_run": dry_run,
        "revision": state.daily_store().revision(),
        "id": record.id,
        "save_path": record.save_path,
        "mime_type": record.mime_type,
        "opened": !dry_run,
    }))
}

/// Persist `downloads.default_dir` in the settings store.
pub(crate) async fn handle_set_default_dir<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<InProcessOutput, AxpError> {
    check_cap(
        state,
        state.default_profile_id(),
        BROWSER_DOWNLOADS_SET_DEFAULT_DIR,
    )?;
    let dir = require_str(params, "dir")?;
    if dir.trim().is_empty() {
        return Err(invalid_params("`dir` must not be empty"));
    }
    let dry_run = optional_bool(params, "dry_run")?.unwrap_or(false);
    let daily = state.daily_store();
    if dry_run {
        return InProcessOutput::json(&json!({
            "dry_run": true,
            "revision": daily.revision(),
            "key": "downloads.default_dir",
            "dir": dir,
        }));
    }
    let entry = StoredSetting {
        key: "downloads.default_dir".to_owned(),
        value: Value::String(dir.to_owned()),
        category: "downloads".to_owned(),
        updated_at_millis: daily.now_millis(),
    };
    daily.store().set_setting(&entry).map_err(map_store_err)?;
    let revision = daily.bump_revision();
    InProcessOutput::json(&json!({
        "revision": revision,
        "key": entry.key,
        "dir": dir,
    }))
}
