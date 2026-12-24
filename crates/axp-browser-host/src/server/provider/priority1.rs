//! Thin AXP handlers for the 7 Priority 1 capabilities (`windows`, `bookmarks`,
//! `history`, `downloads`, `permissions`, `profiles`, `settings`), delegating to
//! [`BrowserServerState::commands`].

use axp_browser_proto::{
    BROWSER_BOOKMARKS, BROWSER_DOWNLOADS, BROWSER_HISTORY, BROWSER_PERMISSIONS, BROWSER_PROFILES,
    BROWSER_SETTINGS, BROWSER_WINDOWS,
};
use axp_core::{Error as AxpError, InProcessOutput};
use serde_json::{Value, json};

use crate::adapter::EngineAdapter;
use crate::commands::{ActorContext, ExecOptions};
use crate::server::provider::mutation_safety::optional_bool;
use crate::server::provider::schemas::{
    invalid_params, map_host_err, optional_str, optional_u32, optional_u64, require_str,
    require_u64,
};
use crate::server::state::BrowserServerState;

fn agent_actor<A: EngineAdapter + 'static>(state: &BrowserServerState<A>) -> ActorContext {
    ActorContext::Agent {
        session_id: state.active_session_id(),
    }
}

fn check_cap<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    capability: &str,
) -> Result<(), AxpError> {
    state
        .subsystems()
        .check_agent_capability(
            state.active_session_id(),
            state.default_profile_id(),
            capability,
        )
        .map_err(map_host_err)
}

fn exec_opts(params: &Value) -> Result<ExecOptions, AxpError> {
    Ok(ExecOptions {
        dry_run: optional_bool(params, "dry_run")?.unwrap_or(false),
        expected_revision: optional_u64(params, "expected_revision")?,
        idempotency_key: optional_str(params, "idempotency_key")?.map(str::to_owned),
    })
}

fn require_u32(params: &Value, field: &str) -> Result<u32, AxpError> {
    let raw = require_u64(params, field)?;
    u32::try_from(raw).map_err(|_| invalid_params(format!("field `{field}` exceeds u32::MAX")))
}

/// Handle `browser.windows` (`list`, `create`, `focus`, `resize`, `close`).
pub(crate) async fn handle_windows<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<InProcessOutput, AxpError> {
    check_cap(state, BROWSER_WINDOWS)?;
    let action = require_str(params, "action")?;
    let actor = agent_actor(state);
    let opts = exec_opts(params)?;
    match action {
        "list" => {
            let windows = state.commands().list_windows().await;
            InProcessOutput::json(&json!({ "windows": windows, "total_count": windows.len() }))
        }
        "create" => {
            let title = optional_str(params, "title")?;
            let width = optional_u32(params, "width")?;
            let height = optional_u32(params, "height")?;
            let record = state
                .commands()
                .create_window(&actor, title, width, height, &opts)
                .await
                .map_err(map_host_err)?;
            InProcessOutput::json(&record)
        }
        "focus" => {
            let window_id = require_u64(params, "window_id")?;
            let record = state
                .commands()
                .focus_window(&actor, window_id, &opts)
                .await
                .map_err(map_host_err)?;
            InProcessOutput::json(&record)
        }
        "resize" => {
            let window_id = require_u64(params, "window_id")?;
            let width = require_u32(params, "width")?;
            let height = require_u32(params, "height")?;
            let record = state
                .commands()
                .resize_window(&actor, window_id, width, height, &opts)
                .await
                .map_err(map_host_err)?;
            InProcessOutput::json(&record)
        }
        "close" => {
            let window_id = require_u64(params, "window_id")?;
            let result = state
                .commands()
                .close_window(&actor, window_id, &opts)
                .await
                .map_err(map_host_err)?;
            InProcessOutput::json(&result)
        }
        other => Err(invalid_params(format!(
            "unsupported windows action `{other}`; expected list, create, focus, resize, or close"
        ))),
    }
}

/// Handle `browser.bookmarks` (`list`, `add`, `remove`, `clear`).
pub(crate) async fn handle_bookmarks<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<InProcessOutput, AxpError> {
    check_cap(state, BROWSER_BOOKMARKS)?;
    let action = require_str(params, "action")?;
    let actor = agent_actor(state);
    let opts = exec_opts(params)?;
    match action {
        "list" => {
            let query = optional_str(params, "query")?;
            let bookmarks = state
                .commands()
                .list_bookmarks(query)
                .map_err(map_host_err)?;
            InProcessOutput::json(&json!({
                "bookmarks": bookmarks,
                "total_count": bookmarks.len(),
            }))
        }
        "add" => {
            let url = require_str(params, "url")?;
            let title = optional_str(params, "title")?;
            let folder_id = optional_str(params, "folder_id")?;
            let bookmark = state
                .commands()
                .add_bookmark(&actor, url, title, folder_id, &opts)
                .map_err(map_host_err)?;
            InProcessOutput::json(&bookmark)
        }
        "remove" => {
            let id = require_str(params, "id")?;
            let result = state
                .commands()
                .remove_bookmark(&actor, id, &opts)
                .map_err(map_host_err)?;
            InProcessOutput::json(&result)
        }
        "clear" => {
            let result = state
                .commands()
                .clear_bookmarks(&actor, &opts)
                .map_err(map_host_err)?;
            InProcessOutput::json(&result)
        }
        other => Err(invalid_params(format!(
            "unsupported bookmarks action `{other}`; expected list, add, remove, or clear"
        ))),
    }
}

/// Handle `browser.history` (`list`, `clear`).
pub(crate) async fn handle_history<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<InProcessOutput, AxpError> {
    check_cap(state, BROWSER_HISTORY)?;
    let action = require_str(params, "action")?;
    let actor = agent_actor(state);
    let opts = exec_opts(params)?;
    match action {
        "list" => {
            let query = optional_str(params, "query")?;
            let limit =
                optional_u64(params, "limit")?.map(|n| usize::try_from(n).unwrap_or(usize::MAX));
            let entries = state
                .commands()
                .list_history(query, limit)
                .map_err(map_host_err)?;
            InProcessOutput::json(&json!({
                "entries": entries,
                "total_count": entries.len(),
            }))
        }
        "clear" => {
            let result = state
                .commands()
                .clear_history(&actor, &opts)
                .map_err(map_host_err)?;
            InProcessOutput::json(&result)
        }
        other => Err(invalid_params(format!(
            "unsupported history action `{other}`; expected list or clear"
        ))),
    }
}

/// Handle `browser.downloads` (`start`, `list`, `get`, `cancel`).
pub(crate) async fn handle_downloads<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<InProcessOutput, AxpError> {
    check_cap(state, BROWSER_DOWNLOADS)?;
    let action = require_str(params, "action")?;
    let actor = agent_actor(state);
    let opts = exec_opts(params)?;
    match action {
        "start" => {
            let url = require_str(params, "url")?;
            let filename = optional_str(params, "filename")?;
            let summary = state
                .commands()
                .start_download(&actor, url, filename, &opts)
                .await
                .map_err(map_host_err)?;
            InProcessOutput::json(&summary)
        }
        "list" => {
            let downloads = state.commands().list_downloads().await;
            InProcessOutput::json(&json!({
                "downloads": downloads,
                "total_count": downloads.len(),
            }))
        }
        "get" => {
            let id = require_u64(params, "id")?;
            let summary = state
                .commands()
                .get_download(id)
                .await
                .map_err(map_host_err)?;
            InProcessOutput::json(&summary)
        }
        "cancel" => {
            let id = require_u64(params, "id")?;
            let summary = state
                .commands()
                .cancel_download(&actor, id, &opts)
                .await
                .map_err(map_host_err)?;
            InProcessOutput::json(&summary)
        }
        other => Err(invalid_params(format!(
            "unsupported downloads action `{other}`; expected start, list, get, or cancel"
        ))),
    }
}

/// Handle `browser.permissions` (`list`, `get`, `set`, `revoke`).
pub(crate) async fn handle_permissions<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<InProcessOutput, AxpError> {
    check_cap(state, BROWSER_PERMISSIONS)?;
    let action = require_str(params, "action")?;
    let actor = agent_actor(state);
    let opts = exec_opts(params)?;
    match action {
        "list" => {
            let permissions = state.commands().list_permissions();
            InProcessOutput::json(&json!({
                "permissions": permissions,
                "total_count": permissions.len(),
            }))
        }
        "get" => {
            let origin = require_str(params, "origin")?;
            let permission = require_str(params, "permission")?;
            let summary = state
                .commands()
                .get_permission(origin, permission)
                .map_err(map_host_err)?;
            InProcessOutput::json(&summary)
        }
        "set" => {
            let origin = require_str(params, "origin")?;
            let permission = require_str(params, "permission")?;
            let decision = require_str(params, "decision")?;
            let summary = state
                .commands()
                .set_permission(&actor, origin, permission, decision, &opts)
                .map_err(map_host_err)?;
            InProcessOutput::json(&summary)
        }
        "revoke" => {
            let origin = require_str(params, "origin")?;
            let permission = require_str(params, "permission")?;
            state
                .commands()
                .revoke_permission(&actor, origin, permission, &opts)
                .map_err(map_host_err)?;
            InProcessOutput::json(&json!({
                "origin": origin,
                "permission": permission,
                "revoked": !opts.dry_run,
                "dry_run": opts.dry_run,
                "revision": state.revision(),
            }))
        }
        other => Err(invalid_params(format!(
            "unsupported permissions action `{other}`; expected list, get, set, or revoke"
        ))),
    }
}

/// Handle `browser.profiles` (`list`, `create`).
pub(crate) async fn handle_profiles<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<InProcessOutput, AxpError> {
    check_cap(state, BROWSER_PROFILES)?;
    let action = require_str(params, "action")?;
    let actor = agent_actor(state);
    let opts = exec_opts(params)?;
    match action {
        "list" => {
            let profiles = state.commands().list_profiles().await;
            InProcessOutput::json(&json!({
                "profiles": profiles,
                "total_count": profiles.len(),
            }))
        }
        "create" => {
            let profile_id = require_str(params, "profile_id")?;
            let summary = state
                .commands()
                .create_profile(&actor, profile_id, &opts)
                .map_err(map_host_err)?;
            InProcessOutput::json(&summary)
        }
        other => Err(invalid_params(format!(
            "unsupported profiles action `{other}`; expected list or create"
        ))),
    }
}

/// Handle `browser.settings` (`get`, `set`, `reset`).
pub(crate) async fn handle_settings<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<InProcessOutput, AxpError> {
    check_cap(state, BROWSER_SETTINGS)?;
    let action = require_str(params, "action")?;
    let actor = agent_actor(state);
    let opts = exec_opts(params)?;
    match action {
        "get" => {
            let snapshot = state.commands().get_settings().map_err(map_host_err)?;
            InProcessOutput::json(&snapshot)
        }
        "set" => {
            let key = require_str(params, "key")?;
            let value = params
                .get("value")
                .cloned()
                .ok_or_else(|| invalid_params("missing field `value`"))?;
            let result = state
                .commands()
                .set_setting(&actor, key, value, &opts)
                .map_err(map_host_err)?;
            InProcessOutput::json(&result)
        }
        "reset" => {
            let snapshot = state
                .commands()
                .reset_settings(&actor, &opts)
                .map_err(map_host_err)?;
            InProcessOutput::json(&snapshot)
        }
        other => Err(invalid_params(format!(
            "unsupported settings action `{other}`; expected get, set, or reset"
        ))),
    }
}
