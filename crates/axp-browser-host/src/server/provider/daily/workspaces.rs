//! Handlers for `browser.workspaces.*` Wave 1 daily-driver capabilities.

use axp_browser_proto::{
    BROWSER_WORKSPACES_CREATE, BROWSER_WORKSPACES_DELETE, BROWSER_WORKSPACES_LIST,
    BROWSER_WORKSPACES_ORGANIZE, BROWSER_WORKSPACES_RENAME, BROWSER_WORKSPACES_RESTORE,
    BROWSER_WORKSPACES_SAVE, BROWSER_WORKSPACES_SWITCH,
};
use axp_browser_store::{StoreError, StoredWorkspace};
use axp_core::{Error as AxpError, InProcessOutput};
use serde_json::{Value, json};

use crate::adapter::EngineAdapter;
use crate::server::provider::handlers::check_cap;
use crate::server::provider::mutation_safety::optional_bool;
use crate::server::provider::schemas::{invalid_params, require_str};
use crate::server::state::BrowserServerState;

fn map_store_err(err: StoreError) -> AxpError {
    AxpError::ExecutionFailed {
        reason: err.to_string(),
    }
}

fn load_workspace<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    id: &str,
) -> Result<StoredWorkspace, AxpError> {
    state
        .daily_store()
        .store()
        .get_workspace(id)
        .map_err(map_store_err)?
        .ok_or_else(|| invalid_params(format!("unknown workspace id `{id}`")))
}

fn parse_u64_list(params: &Value, field: &str) -> Result<Option<Vec<u64>>, AxpError> {
    let Some(val) = params.get(field) else {
        return Ok(None);
    };
    serde_json::from_value(val.clone())
        .map(Some)
        .map_err(|err| invalid_params(format!("invalid `{field}`: {err}")))
}

fn parse_string_list(params: &Value, field: &str) -> Result<Option<Vec<String>>, AxpError> {
    let Some(val) = params.get(field) else {
        return Ok(None);
    };
    serde_json::from_value(val.clone())
        .map(Some)
        .map_err(|err| invalid_params(format!("invalid `{field}`: {err}")))
}

fn save_or_preview_workspace<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    workspace: &StoredWorkspace,
    dry_run: bool,
) -> Result<InProcessOutput, AxpError> {
    let daily = state.daily_store();
    if dry_run {
        return InProcessOutput::json(&json!({
            "dry_run": true, "revision": daily.revision(), "workspace": workspace,
        }));
    }
    daily
        .store()
        .save_workspace(workspace)
        .map_err(map_store_err)?;
    let revision = daily.bump_revision();
    InProcessOutput::json(&json!({ "revision": revision, "workspace": workspace }))
}

/// List all stored browser workspaces.
pub(crate) async fn handle_workspaces_list<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    _params: &Value,
) -> Result<InProcessOutput, AxpError> {
    check_cap(state, state.default_profile_id(), BROWSER_WORKSPACES_LIST)?;
    let workspaces = state
        .daily_store()
        .store()
        .list_workspaces()
        .map_err(map_store_err)?;
    InProcessOutput::json(&json!({
        "revision": state.daily_store().revision(),
        "count": workspaces.len(),
        "workspaces": workspaces,
    }))
}

/// Create a new browser workspace.
pub(crate) async fn handle_workspaces_create<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<InProcessOutput, AxpError> {
    check_cap(state, state.default_profile_id(), BROWSER_WORKSPACES_CREATE)?;
    let name = require_str(params, "name")?;
    let tab_ids = parse_u64_list(params, "tab_ids")?.unwrap_or_default();
    let group_ids = parse_string_list(params, "group_ids")?.unwrap_or_default();
    let dry_run = optional_bool(params, "dry_run")?.unwrap_or(false);
    let daily = state.daily_store();
    let workspace = StoredWorkspace {
        id: daily.next_id("ws"),
        name: name.to_owned(),
        active: false,
        tab_ids,
        group_ids,
        saved: false,
        updated_at_millis: daily.now_millis(),
    };
    save_or_preview_workspace(state, &workspace, dry_run)
}

/// Rename an existing workspace.
pub(crate) async fn handle_workspaces_rename<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<InProcessOutput, AxpError> {
    check_cap(state, state.default_profile_id(), BROWSER_WORKSPACES_RENAME)?;
    let id = require_str(params, "id")?;
    let name = require_str(params, "name")?;
    let dry_run = optional_bool(params, "dry_run")?.unwrap_or(false);
    let mut workspace = load_workspace(state, id)?;
    workspace.name = name.to_owned();
    workspace.updated_at_millis = state.daily_store().now_millis();
    save_or_preview_workspace(state, &workspace, dry_run)
}

/// Switch the active workspace to `id`.
pub(crate) async fn handle_workspaces_switch<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<InProcessOutput, AxpError> {
    check_cap(state, state.default_profile_id(), BROWSER_WORKSPACES_SWITCH)?;
    let id = require_str(params, "id")?;
    let dry_run = optional_bool(params, "dry_run")?.unwrap_or(false);
    let mut existing = load_workspace(state, id)?;
    let daily = state.daily_store();
    if dry_run {
        existing.active = true;
        return InProcessOutput::json(&json!({
            "dry_run": true, "revision": daily.revision(), "workspace": existing,
        }));
    }
    let workspace = daily
        .store()
        .set_active_workspace(id)
        .map_err(map_store_err)?
        .ok_or_else(|| invalid_params(format!("unknown workspace id `{id}`")))?;
    let revision = daily.bump_revision();
    InProcessOutput::json(&json!({ "revision": revision, "workspace": workspace }))
}

/// Organize a workspace by updating its ordered `tab_ids` and/or `group_ids`.
pub(crate) async fn handle_workspaces_organize<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<InProcessOutput, AxpError> {
    check_cap(
        state,
        state.default_profile_id(),
        BROWSER_WORKSPACES_ORGANIZE,
    )?;
    let id = require_str(params, "id")?;
    let tab_ids = parse_u64_list(params, "tab_ids")?;
    let group_ids = parse_string_list(params, "group_ids")?;
    let dry_run = optional_bool(params, "dry_run")?.unwrap_or(false);
    let mut workspace = load_workspace(state, id)?;
    if let Some(tabs) = tab_ids {
        workspace.tab_ids = tabs;
    }
    if let Some(groups) = group_ids {
        workspace.group_ids = groups;
    }
    workspace.updated_at_millis = state.daily_store().now_millis();
    save_or_preview_workspace(state, &workspace, dry_run)
}

/// Mark a workspace as saved for later restore.
pub(crate) async fn handle_workspaces_save<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<InProcessOutput, AxpError> {
    check_cap(state, state.default_profile_id(), BROWSER_WORKSPACES_SAVE)?;
    let id = require_str(params, "id")?;
    let dry_run = optional_bool(params, "dry_run")?.unwrap_or(false);
    let mut workspace = load_workspace(state, id)?;
    workspace.saved = true;
    workspace.updated_at_millis = state.daily_store().now_millis();
    save_or_preview_workspace(state, &workspace, dry_run)
}

/// Restore a saved workspace and mark it active.
pub(crate) async fn handle_workspaces_restore<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<InProcessOutput, AxpError> {
    check_cap(
        state,
        state.default_profile_id(),
        BROWSER_WORKSPACES_RESTORE,
    )?;
    let id = require_str(params, "id")?;
    let dry_run = optional_bool(params, "dry_run")?.unwrap_or(false);
    let mut existing = load_workspace(state, id)?;
    let daily = state.daily_store();
    if dry_run {
        existing.active = true;
        existing.saved = true;
        return InProcessOutput::json(&json!({
            "dry_run": true, "revision": daily.revision(), "workspace": existing,
        }));
    }
    existing.saved = true;
    existing.updated_at_millis = daily.now_millis();
    daily
        .store()
        .save_workspace(&existing)
        .map_err(map_store_err)?;
    let workspace = daily
        .store()
        .set_active_workspace(id)
        .map_err(map_store_err)?
        .ok_or_else(|| invalid_params(format!("unknown workspace id `{id}`")))?;
    let revision = daily.bump_revision();
    InProcessOutput::json(&json!({ "revision": revision, "workspace": workspace }))
}

/// Delete a workspace by `id`.
pub(crate) async fn handle_workspaces_delete<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<InProcessOutput, AxpError> {
    check_cap(state, state.default_profile_id(), BROWSER_WORKSPACES_DELETE)?;
    let id = require_str(params, "id")?;
    let dry_run = optional_bool(params, "dry_run")?.unwrap_or(false);
    let existing = load_workspace(state, id)?;
    let daily = state.daily_store();
    if dry_run {
        return InProcessOutput::json(&json!({
            "dry_run": true, "revision": daily.revision(), "deleted": existing,
        }));
    }
    let deleted = daily.store().remove_workspace(id).map_err(map_store_err)?;
    let revision = daily.bump_revision();
    InProcessOutput::json(&json!({ "revision": revision, "deleted": deleted }))
}
