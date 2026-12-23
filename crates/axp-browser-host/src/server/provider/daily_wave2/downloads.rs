//! Core handlers for `browser.downloads.*` Wave 2a daily-driver capabilities.

use axp_browser_proto::{
    BROWSER_DOWNLOADS_CANCEL, BROWSER_DOWNLOADS_CLEAR_COMPLETED, BROWSER_DOWNLOADS_INSPECT,
    BROWSER_DOWNLOADS_LIST, BROWSER_DOWNLOADS_LOCATE, BROWSER_DOWNLOADS_PAUSE,
    BROWSER_DOWNLOADS_REMOVE_ENTRY, BROWSER_DOWNLOADS_RESUME, BROWSER_DOWNLOADS_RETRY,
    BROWSER_DOWNLOADS_START,
};
use axp_browser_store::{DownloadRecord, StoreError};
use axp_core::{Error as AxpError, InProcessOutput};
use serde_json::{Value, json};

use crate::adapter::EngineAdapter;
use crate::server::provider::handlers::check_cap;
use crate::server::provider::mutation_safety::optional_bool;
use crate::server::provider::schemas::{invalid_params, optional_str, require_str};
use crate::server::state::BrowserServerState;

pub(super) fn map_store_err(err: StoreError) -> AxpError {
    AxpError::ExecutionFailed {
        reason: err.to_string(),
    }
}

pub(super) fn get_download_or_err<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    id: &str,
) -> Result<DownloadRecord, AxpError> {
    state
        .daily_store()
        .store()
        .get_download(id)
        .map_err(map_store_err)?
        .ok_or_else(|| invalid_params(format!("unknown download id `{id}`")))
}

/// List stored downloads, optionally filtered by `status`.
pub(crate) async fn handle_downloads_list<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<InProcessOutput, AxpError> {
    check_cap(state, state.default_profile_id(), BROWSER_DOWNLOADS_LIST)?;
    let status_filter = optional_str(params, "status")?;
    let downloads: Vec<DownloadRecord> = state
        .daily_store()
        .store()
        .list_downloads()
        .map_err(map_store_err)?
        .into_iter()
        .filter(|d| status_filter.is_none_or(|s| d.status == s))
        .collect();
    InProcessOutput::json(&json!({
        "revision": state.daily_store().revision(),
        "count": downloads.len(),
        "downloads": downloads,
    }))
}

/// Start a new download record.
pub(crate) async fn handle_downloads_start<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<InProcessOutput, AxpError> {
    check_cap(state, state.default_profile_id(), BROWSER_DOWNLOADS_START)?;
    let url = require_str(params, "url")?;
    let filename = optional_str(params, "filename")?.unwrap_or("download.bin");
    let daily = state.daily_store();
    let default_dir = daily
        .store()
        .get_setting("downloads.default_dir")
        .map_err(map_store_err)?
        .and_then(|s| s.value.as_str().map(str::to_owned))
        .unwrap_or_else(|| "/tmp".to_owned());
    let save_path = optional_str(params, "save_path")?
        .map(str::to_owned)
        .unwrap_or_else(|| format!("{}/{}", default_dir.trim_end_matches('/'), filename));
    let mime_type = optional_str(params, "mime_type")?.unwrap_or("application/octet-stream");
    let referrer = optional_str(params, "referrer")?.map(str::to_owned);
    let dangerous = optional_bool(params, "dangerous")?.unwrap_or(false);
    let dry_run = optional_bool(params, "dry_run")?.unwrap_or(false);
    let now = daily.now_millis();
    let record = DownloadRecord {
        id: daily.next_id("dl"),
        url: url.to_owned(),
        filename: filename.to_owned(),
        save_path,
        mime_type: mime_type.to_owned(),
        status: "in_progress".to_owned(),
        bytes_received: 0,
        total_bytes: params.get("total_bytes").and_then(Value::as_u64),
        sha256: None,
        referrer,
        dangerous,
        dangerous_decision: None,
        created_at_ms: now,
        updated_at_ms: now,
    };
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

async fn transition_download_status<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    cap: &str,
    params: &Value,
    target_status: &str,
) -> Result<InProcessOutput, AxpError> {
    check_cap(state, state.default_profile_id(), cap)?;
    let id = require_str(params, "id")?;
    let dry_run = optional_bool(params, "dry_run")?.unwrap_or(false);
    let daily = state.daily_store();
    let mut record = get_download_or_err(state, id)?;
    record.status = target_status.to_owned();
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

/// Pause an in-progress download.
pub(crate) async fn handle_downloads_pause<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<InProcessOutput, AxpError> {
    transition_download_status(state, BROWSER_DOWNLOADS_PAUSE, params, "paused").await
}

/// Resume a paused download.
pub(crate) async fn handle_downloads_resume<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<InProcessOutput, AxpError> {
    transition_download_status(state, BROWSER_DOWNLOADS_RESUME, params, "in_progress").await
}

/// Cancel an active or paused download.
pub(crate) async fn handle_downloads_cancel<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<InProcessOutput, AxpError> {
    transition_download_status(state, BROWSER_DOWNLOADS_CANCEL, params, "canceled").await
}

/// Retry a failed or canceled download.
pub(crate) async fn handle_downloads_retry<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<InProcessOutput, AxpError> {
    transition_download_status(state, BROWSER_DOWNLOADS_RETRY, params, "in_progress").await
}

/// Reveal a downloaded file's location on disk.
pub(crate) async fn handle_downloads_locate<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<InProcessOutput, AxpError> {
    check_cap(state, state.default_profile_id(), BROWSER_DOWNLOADS_LOCATE)?;
    let id = require_str(params, "id")?;
    let record = get_download_or_err(state, id)?;
    InProcessOutput::json(&json!({
        "revision": state.daily_store().revision(),
        "id": record.id,
        "save_path": record.save_path,
        "filename": record.filename,
    }))
}

/// Inspect full metadata for a download entry.
pub(crate) async fn handle_downloads_inspect<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<InProcessOutput, AxpError> {
    check_cap(state, state.default_profile_id(), BROWSER_DOWNLOADS_INSPECT)?;
    let id = require_str(params, "id")?;
    let record = get_download_or_err(state, id)?;
    InProcessOutput::json(&json!({
        "revision": state.daily_store().revision(),
        "download": record,
    }))
}

/// Remove a download entry from the store.
pub(crate) async fn handle_downloads_remove_entry<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<InProcessOutput, AxpError> {
    check_cap(
        state,
        state.default_profile_id(),
        BROWSER_DOWNLOADS_REMOVE_ENTRY,
    )?;
    let id = require_str(params, "id")?;
    let dry_run = optional_bool(params, "dry_run")?.unwrap_or(false);
    let daily = state.daily_store();
    let existing = get_download_or_err(state, id)?;
    if dry_run {
        return InProcessOutput::json(&json!({
            "dry_run": true,
            "revision": daily.revision(),
            "removed": existing,
        }));
    }
    let removed = daily.store().delete_download(id).map_err(map_store_err)?;
    let revision = daily.bump_revision();
    InProcessOutput::json(&json!({ "revision": revision, "removed": removed }))
}

/// Clear all completed download entries from the store.
pub(crate) async fn handle_downloads_clear_completed<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<InProcessOutput, AxpError> {
    check_cap(
        state,
        state.default_profile_id(),
        BROWSER_DOWNLOADS_CLEAR_COMPLETED,
    )?;
    let dry_run = optional_bool(params, "dry_run")?.unwrap_or(false);
    let daily = state.daily_store();
    if dry_run {
        let count = daily
            .store()
            .list_downloads()
            .map_err(map_store_err)?
            .into_iter()
            .filter(|d| d.status == "completed")
            .count();
        return InProcessOutput::json(&json!({
            "dry_run": true,
            "revision": daily.revision(),
            "cleared_count": count,
        }));
    }
    let cleared_count = daily
        .store()
        .clear_completed_downloads()
        .map_err(map_store_err)?;
    let revision = daily.bump_revision();
    InProcessOutput::json(&json!({
        "revision": revision,
        "cleared_count": cleared_count,
    }))
}
