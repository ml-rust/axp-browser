//! Thin AXP handlers and strict schema registration for the 5 Wave 7 domains
//! (`tab_groups`, `workspaces`, `privacy`, `credentials`, `lifecycle`).
//!
//! All state mutations and queries delegate 100% to [`BrowserCommandService`].

use std::sync::Arc;

use axp_browser_proto::{
    BROWSER_CREDENTIALS, BROWSER_LIFECYCLE, BROWSER_PRIVACY, BROWSER_TAB_GROUPS, BROWSER_WORKSPACES,
};
use axp_core::{Error as AxpError, InProcessOutput, InProcessProviderBuilder};
use axp_proto::CapabilityAnnotations;
use serde_json::{Value, json};

use crate::adapter::EngineAdapter;
use crate::commands::{ActorContext, ExecOptions, UpdateTabGroupParams};
use crate::server::provider::mutation_safety::optional_bool;
use crate::server::provider::schemas::{
    invalid_params, map_host_err, optional_str, optional_u64, require_str,
};
use crate::server::state::BrowserServerState;

fn read_only_ann() -> CapabilityAnnotations {
    CapabilityAnnotations::new()
        .with_read_only(true)
        .with_idempotent(true)
}

fn mutating_ann() -> CapabilityAnnotations {
    CapabilityAnnotations::new()
}

fn destructive_ann() -> CapabilityAnnotations {
    CapabilityAnnotations::new().with_destructive(true)
}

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

fn optional_u64_vec(params: &Value, field: &str) -> Result<Option<Vec<u64>>, AxpError> {
    match params.get(field) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Array(items)) => {
            let mut out = Vec::with_capacity(items.len());
            for item in items {
                let id = item
                    .as_u64()
                    .ok_or_else(|| invalid_params(format!("`{field}` entries must be integers")))?;
                out.push(id);
            }
            Ok(Some(out))
        }
        Some(_) => Err(invalid_params(format!("`{field}` must be an array"))),
    }
}

fn optional_str_vec(params: &Value, field: &str) -> Result<Option<Vec<String>>, AxpError> {
    match params.get(field) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Array(items)) => {
            let mut out = Vec::with_capacity(items.len());
            for item in items {
                let val = item
                    .as_str()
                    .ok_or_else(|| invalid_params(format!("`{field}` entries must be strings")))?;
                out.push(val.to_owned());
            }
            Ok(Some(out))
        }
        Some(_) => Err(invalid_params(format!("`{field}` must be an array"))),
    }
}

/// Register the 5 Wave 7 capabilities (`tab_groups`, `workspaces`, `privacy`,
/// `credentials`, `lifecycle`) on `builder`.
pub(super) fn register_wave7_capabilities<A: EngineAdapter + 'static>(
    builder: InProcessProviderBuilder,
    state: Arc<BrowserServerState<A>>,
) -> InProcessProviderBuilder {
    let builder = register_tab_groups(builder, Arc::clone(&state));
    let builder = register_workspaces(builder, Arc::clone(&state));
    let builder = register_privacy(builder, Arc::clone(&state));
    let builder = register_credentials(builder, Arc::clone(&state));
    register_lifecycle(builder, state)
}

/// Dispatch one of the 5 Wave 7 capabilities directly against `state`.
pub(super) async fn dispatch_wave7_capability<A: EngineAdapter + 'static>(
    state: &Arc<BrowserServerState<A>>,
    capability: &str,
    params: &Value,
) -> Option<Result<InProcessOutput, AxpError>> {
    match capability {
        BROWSER_TAB_GROUPS => Some(handle_tab_groups(state, params).await),
        BROWSER_WORKSPACES => Some(handle_workspaces(state, params).await),
        BROWSER_PRIVACY => Some(handle_privacy(state, params).await),
        BROWSER_CREDENTIALS => Some(handle_credentials(state, params).await),
        BROWSER_LIFECYCLE => Some(handle_lifecycle(state, params).await),
        _ => None,
    }
}

fn register_tab_groups<A: EngineAdapter + 'static>(
    builder: InProcessProviderBuilder,
    state: Arc<BrowserServerState<A>>,
) -> InProcessProviderBuilder {
    let schema = json!({
        "type": "object",
        "properties": {
            "action": { "type": "string", "enum": ["list", "create", "update", "delete"] },
            "id": { "type": "string" },
            "title": { "type": "string" },
            "color": { "type": "string" },
            "collapsed": { "type": "boolean" },
            "saved": { "type": "boolean" },
            "tab_ids": { "type": "array", "items": { "type": "integer", "minimum": 1 } },
            "window_id": { "type": "integer", "minimum": 1 },
            "expected_revision": { "type": "integer", "minimum": 0 },
            "idempotency_key": { "type": "string", "minLength": 1 },
            "dry_run": { "type": "boolean" }
        },
        "required": ["action"],
        "additionalProperties": false
    });
    builder.capability_with_meta(
        BROWSER_TAB_GROUPS,
        "List, create, update, or delete persisted tab groups bound to live tabs.",
        "browser.tab_groups(action: string, id?: string, title?: string, color?: string, tab_ids?: integer[], window_id?: integer, dry_run?: boolean): object",
        schema,
        None,
        Some(mutating_ann()),
        move |params, _ctx| {
            let state = Arc::clone(&state);
            Box::pin(async move { handle_tab_groups(&state, params).await })
        },
    )
}

fn register_workspaces<A: EngineAdapter + 'static>(
    builder: InProcessProviderBuilder,
    state: Arc<BrowserServerState<A>>,
) -> InProcessProviderBuilder {
    let schema = json!({
        "type": "object",
        "properties": {
            "action": { "type": "string", "enum": ["list", "create", "switch", "delete"] },
            "id": { "type": "string" },
            "name": { "type": "string" },
            "saved": { "type": "boolean" },
            "tab_ids": { "type": "array", "items": { "type": "integer", "minimum": 1 } },
            "group_ids": { "type": "array", "items": { "type": "string" } },
            "expected_revision": { "type": "integer", "minimum": 0 },
            "idempotency_key": { "type": "string", "minLength": 1 },
            "dry_run": { "type": "boolean" }
        },
        "required": ["action"],
        "additionalProperties": false
    });
    builder.capability_with_meta(
        BROWSER_WORKSPACES,
        "List, create, switch, or delete persisted workspaces bound to live tabs.",
        "browser.workspaces(action: string, id?: string, name?: string, tab_ids?: integer[], group_ids?: string[], dry_run?: boolean): object",
        schema,
        None,
        Some(mutating_ann()),
        move |params, _ctx| {
            let state = Arc::clone(&state);
            Box::pin(async move { handle_workspaces(&state, params).await })
        },
    )
}

fn register_privacy<A: EngineAdapter + 'static>(
    builder: InProcessProviderBuilder,
    state: Arc<BrowserServerState<A>>,
) -> InProcessProviderBuilder {
    let schema = json!({
        "type": "object",
        "properties": {
            "action": { "type": "string", "enum": ["list_cookies", "delete_cookies", "clear_browsing_data", "strip_tracking_url"] },
            "profile_id": { "type": "string" },
            "origin": { "type": "string" },
            "name": { "type": "string" },
            "url": { "type": "string" },
            "top_site": { "type": "string" },
            "strict": { "type": "boolean" },
            "clear_cookies": { "type": "boolean" },
            "clear_history": { "type": "boolean" },
            "expected_revision": { "type": "integer", "minimum": 0 },
            "idempotency_key": { "type": "string", "minLength": 1 },
            "dry_run": { "type": "boolean" }
        },
        "required": ["action"],
        "additionalProperties": false
    });
    builder.capability_with_meta(
        BROWSER_PRIVACY,
        "Inspect cookie metadata, clear browsing data, or strip tracking URL params.",
        "browser.privacy(action: string, origin?: string, url?: string, clear_cookies?: boolean, clear_history?: boolean, dry_run?: boolean): object",
        schema,
        None,
        Some(destructive_ann()),
        move |params, _ctx| {
            let state = Arc::clone(&state);
            Box::pin(async move { handle_privacy(&state, params).await })
        },
    )
}

fn register_credentials<A: EngineAdapter + 'static>(
    builder: InProcessProviderBuilder,
    state: Arc<BrowserServerState<A>>,
) -> InProcessProviderBuilder {
    let schema = json!({
        "type": "object",
        "properties": {
            "action": { "type": "string", "enum": ["list_accounts", "save_credential", "delete_credential", "export_raw"] },
            "profile_id": { "type": "string" },
            "origin": { "type": "string" },
            "id": { "type": "string" },
            "username": { "type": "string" },
            "password": { "type": "string" },
            "expected_revision": { "type": "integer", "minimum": 0 },
            "idempotency_key": { "type": "string", "minLength": 1 },
            "dry_run": { "type": "boolean" }
        },
        "required": ["action"],
        "additionalProperties": false
    });
    builder.capability_with_meta(
        BROWSER_CREDENTIALS,
        "List credential metadata, save, or delete entries in the credential vault.",
        "browser.credentials(action: string, origin?: string, id?: string, username?: string, password?: string, dry_run?: boolean): object",
        schema,
        None,
        Some(destructive_ann()),
        move |params, _ctx| {
            let state = Arc::clone(&state);
            Box::pin(async move { handle_credentials(&state, params).await })
        },
    )
}

fn register_lifecycle<A: EngineAdapter + 'static>(
    builder: InProcessProviderBuilder,
    state: Arc<BrowserServerState<A>>,
) -> InProcessProviderBuilder {
    let schema = json!({
        "type": "object",
        "properties": {
            "action": { "type": "string", "enum": ["inspect_version"] }
        },
        "additionalProperties": false
    });
    builder.capability_with_meta(
        BROWSER_LIFECYCLE,
        "Inspect host version, process id, sandbox status, and live counts.",
        "browser.lifecycle(action?: string): object",
        schema,
        None,
        Some(read_only_ann()),
        move |params, _ctx| {
            let state = Arc::clone(&state);
            Box::pin(async move { handle_lifecycle(&state, params).await })
        },
    )
}

async fn handle_tab_groups<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<InProcessOutput, AxpError> {
    check_cap(state, BROWSER_TAB_GROUPS)?;
    let action = require_str(params, "action")?;
    let actor = agent_actor(state);
    let opts = exec_opts(params)?;
    match action {
        "list" => {
            let groups = state.commands().list_tab_groups().map_err(map_host_err)?;
            InProcessOutput::json(&json!({ "tab_groups": groups, "total_count": groups.len() }))
        }
        "create" => {
            let title = require_str(params, "title")?;
            let color = optional_str(params, "color")?;
            let tab_ids = optional_u64_vec(params, "tab_ids")?.unwrap_or_default();
            let window_id = optional_u64(params, "window_id")?;
            let collapsed = optional_bool(params, "collapsed")?.unwrap_or(false);
            let saved = optional_bool(params, "saved")?.unwrap_or(true);
            let group = state
                .commands()
                .create_tab_group(
                    &actor, title, color, &tab_ids, window_id, collapsed, saved, &opts,
                )
                .await
                .map_err(map_host_err)?;
            InProcessOutput::json(&group)
        }
        "update" => {
            let update = UpdateTabGroupParams {
                id: require_str(params, "id")?.to_owned(),
                title: optional_str(params, "title")?.map(str::to_owned),
                color: optional_str(params, "color")?.map(str::to_owned),
                collapsed: optional_bool(params, "collapsed")?,
                tab_ids: optional_u64_vec(params, "tab_ids")?,
                saved: optional_bool(params, "saved")?,
                window_id: optional_u64(params, "window_id")?,
            };
            let group = state
                .commands()
                .update_tab_group(&actor, update, &opts)
                .await
                .map_err(map_host_err)?;
            InProcessOutput::json(&group)
        }
        "delete" => {
            let id = require_str(params, "id")?;
            let res = state
                .commands()
                .delete_tab_group(&actor, id, &opts)
                .map_err(map_host_err)?;
            InProcessOutput::json(&res)
        }
        other => Err(invalid_params(format!(
            "unsupported tab_groups action `{other}`; expected list, create, update, or delete"
        ))),
    }
}

async fn handle_workspaces<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<InProcessOutput, AxpError> {
    check_cap(state, BROWSER_WORKSPACES)?;
    let action = require_str(params, "action")?;
    let actor = agent_actor(state);
    let opts = exec_opts(params)?;
    match action {
        "list" => {
            let workspaces = state.commands().list_workspaces().map_err(map_host_err)?;
            InProcessOutput::json(
                &json!({ "workspaces": workspaces, "total_count": workspaces.len() }),
            )
        }
        "create" => {
            let name = require_str(params, "name")?;
            let tab_ids = optional_u64_vec(params, "tab_ids")?.unwrap_or_default();
            let group_ids = optional_str_vec(params, "group_ids")?.unwrap_or_default();
            let saved = optional_bool(params, "saved")?.unwrap_or(true);
            let ws = state
                .commands()
                .create_workspace(&actor, name, &tab_ids, &group_ids, saved, &opts)
                .await
                .map_err(map_host_err)?;
            InProcessOutput::json(&ws)
        }
        "switch" => {
            let id = require_str(params, "id")?;
            let ws = state
                .commands()
                .switch_workspace(&actor, id, &opts)
                .map_err(map_host_err)?;
            InProcessOutput::json(&ws)
        }
        "delete" => {
            let id = require_str(params, "id")?;
            let res = state
                .commands()
                .delete_workspace(&actor, id, &opts)
                .map_err(map_host_err)?;
            InProcessOutput::json(&res)
        }
        other => Err(invalid_params(format!(
            "unsupported workspaces action `{other}`; expected list, create, switch, or delete"
        ))),
    }
}

async fn handle_privacy<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<InProcessOutput, AxpError> {
    check_cap(state, BROWSER_PRIVACY)?;
    let action = require_str(params, "action")?;
    let actor = agent_actor(state);
    let opts = exec_opts(params)?;
    let profile_id = optional_str(params, "profile_id")?;
    match action {
        "list_cookies" => {
            let origin = optional_str(params, "origin")?;
            let cookies = state
                .commands()
                .list_cookies_metadata(profile_id, origin)
                .map_err(map_host_err)?;
            InProcessOutput::json(&json!({ "cookies": cookies, "total_count": cookies.len() }))
        }
        "delete_cookies" => {
            let origin = require_str(params, "origin")?;
            let name = optional_str(params, "name")?;
            let res = state
                .commands()
                .delete_cookies(&actor, profile_id, origin, name, &opts)
                .map_err(map_host_err)?;
            InProcessOutput::json(&res)
        }
        "clear_browsing_data" => {
            let origin = optional_str(params, "origin")?;
            let clear_cookies = optional_bool(params, "clear_cookies")?.unwrap_or(true);
            let clear_history = optional_bool(params, "clear_history")?.unwrap_or(true);
            let res = state
                .commands()
                .clear_browsing_data(
                    &actor,
                    profile_id,
                    origin,
                    clear_cookies,
                    clear_history,
                    &opts,
                )
                .map_err(map_host_err)?;
            InProcessOutput::json(&res)
        }
        "strip_tracking_url" => {
            let url = require_str(params, "url")?;
            let top_site = optional_str(params, "top_site")?;
            let strict = optional_bool(params, "strict")?.unwrap_or(false);
            let res = state
                .commands()
                .strip_tracking_url(url, top_site, strict)
                .map_err(map_host_err)?;
            InProcessOutput::json(&res)
        }
        other => Err(invalid_params(format!(
            "unsupported privacy action `{other}`; expected list_cookies, delete_cookies, clear_browsing_data, or strip_tracking_url"
        ))),
    }
}

async fn handle_credentials<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<InProcessOutput, AxpError> {
    check_cap(state, BROWSER_CREDENTIALS)?;
    let action = require_str(params, "action")?;
    let actor = agent_actor(state);
    let opts = exec_opts(params)?;
    let profile_id = optional_str(params, "profile_id")?;
    match action {
        "list_accounts" => {
            let origin = require_str(params, "origin")?;
            let accounts = state
                .commands()
                .list_credential_accounts(profile_id, origin)
                .map_err(map_host_err)?;
            InProcessOutput::json(&json!({ "accounts": accounts, "total_count": accounts.len() }))
        }
        "save_credential" => {
            let origin = require_str(params, "origin")?;
            let id = require_str(params, "id")?;
            let username = require_str(params, "username")?;
            let password = require_str(params, "password")?;
            let meta = state
                .commands()
                .save_credential(&actor, profile_id, origin, id, username, password, &opts)
                .map_err(map_host_err)?;
            InProcessOutput::json(&meta)
        }
        "delete_credential" => {
            let origin = require_str(params, "origin")?;
            let id = require_str(params, "id")?;
            let res = state
                .commands()
                .delete_credential(&actor, profile_id, origin, id, &opts)
                .map_err(map_host_err)?;
            InProcessOutput::json(&res)
        }
        "export_raw" => match state.commands().reject_export_raw_credentials() {
            Err(err) => Err(map_host_err(err)),
            Ok(()) => Err(AxpError::ExecutionFailed {
                reason: "permission_denied: raw credential export is human_only".to_owned(),
            }),
        },
        other => Err(invalid_params(format!(
            "unsupported credentials action `{other}`; expected list_accounts, save_credential, delete_credential, or export_raw"
        ))),
    }
}

async fn handle_lifecycle<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<InProcessOutput, AxpError> {
    check_cap(state, BROWSER_LIFECYCLE)?;
    let action = optional_str(params, "action")?.unwrap_or("inspect_version");
    match action {
        "inspect_version" => {
            let summary = state.commands().inspect_lifecycle().map_err(map_host_err)?;
            InProcessOutput::json(&summary)
        }
        other => Err(invalid_params(format!(
            "unsupported lifecycle action `{other}`; expected inspect_version"
        ))),
    }
}
