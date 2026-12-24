//! Handlers for `browser.ui.*` chrome control, shortcut, and menu capabilities.
//!
//! Tab and navigation commands route through [`BrowserServerState::commands`],
//! ensuring chrome interactions share the exact authoritative path as AXP tools.

use axp_browser_proto::{
    BROWSER_UI_CHROME_CONTROL_INVOKE, BROWSER_UI_CHROME_CONTROLS_LIST, BROWSER_UI_MENU_INVOKE,
    BROWSER_UI_MENU_LIST, BROWSER_UI_SHORTCUT_INVOKE,
};
use axp_browser_ui::{ActorOrigin, ControlNode, ControlSurface, UiCommand};
use axp_core::{Error as AxpError, InProcessOutput};
use serde_json::{Value, json};

use crate::adapter::EngineAdapter;
use crate::commands::{ActorContext, ExecOptions};
use crate::server::provider::handlers::check_cap;
use crate::server::provider::mutation_safety::optional_bool;
use crate::server::provider::schemas::{invalid_params, map_host_err, optional_str, require_str};
use crate::server::state::BrowserServerState;
use crate::server::ui_state::HostUiState;

const DEFAULT_WINDOW_ID: u64 = 1;

fn surface_matches(node: &ControlNode, surface_filter: Option<&str>) -> bool {
    match surface_filter {
        None => true,
        Some("chrome") => node.surface == ControlSurface::Chrome,
        Some("web") => node.surface == ControlSurface::Web,
        Some("app") => node.surface == ControlSurface::App,
        Some(_) => false,
    }
}

fn effective_home_url(raw: &str) -> &str {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.starts_with("browsr://") {
        "about:blank"
    } else {
        trimmed
    }
}

fn validate_surface_filter(surface: Option<&str>) -> Result<(), AxpError> {
    if let Some(s) = surface
        && !matches!(s, "chrome" | "web" | "app")
    {
        return Err(invalid_params(format!(
            "unsupported surface filter `{s}` (expected chrome, web, or app)"
        )));
    }
    Ok(())
}

async fn execute_ui_command<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    command: &UiCommand,
    dry_run: bool,
) -> Result<Value, AxpError> {
    let actor = ActorContext::Agent {
        session_id: state.active_session_id(),
    };
    let opts = ExecOptions {
        dry_run,
        expected_revision: None,
        idempotency_key: None,
    };
    match command {
        UiCommand::TabsCreate => {
            let home_url = state
                .with_ui_state(|ui| effective_home_url(ui.home_url()).to_owned())
                .map_err(map_host_err)?;
            let res = state
                .commands()
                .create_tab(&actor, DEFAULT_WINDOW_ID, None, &home_url, &opts)
                .await
                .map_err(map_host_err)?;
            serde_json::to_value(res).map_err(|err| AxpError::ExecutionFailed {
                reason: err.to_string(),
            })
        }
        UiCommand::TabsActivate { tab_id } => {
            let res = state
                .commands()
                .activate_tab(&actor, DEFAULT_WINDOW_ID, *tab_id, &opts)
                .await
                .map_err(map_host_err)?;
            serde_json::to_value(res).map_err(|err| AxpError::ExecutionFailed {
                reason: err.to_string(),
            })
        }
        UiCommand::OmniboxSubmit { text } => {
            let active_id = state
                .active_tab_id(DEFAULT_WINDOW_ID)
                .ok_or_else(|| invalid_params("no active tab to navigate"))?;
            let res = state
                .commands()
                .navigate(&actor, active_id, text, &opts)
                .await
                .map_err(map_host_err)?;
            serde_json::to_value(res).map_err(|err| AxpError::ExecutionFailed {
                reason: err.to_string(),
            })
        }
        UiCommand::TabsNavigateHome => {
            let active_id = state
                .active_tab_id(DEFAULT_WINDOW_ID)
                .ok_or_else(|| invalid_params("no active tab to navigate home"))?;
            let home_url = state
                .with_ui_state(|ui| effective_home_url(ui.home_url()).to_owned())
                .map_err(map_host_err)?;
            let res = state
                .commands()
                .navigate(&actor, active_id, &home_url, &opts)
                .await
                .map_err(map_host_err)?;
            serde_json::to_value(res).map_err(|err| AxpError::ExecutionFailed {
                reason: err.to_string(),
            })
        }
        other => state
            .with_ui_state(|ui| -> Result<Value, AxpError> {
                if dry_run {
                    return Ok(json!({
                        "dry_run": true,
                        "command": other.canonical_name(),
                        "revision": ui.revision(),
                    }));
                }
                let result = ui
                    .dispatch_command(other, ActorOrigin::Agent)
                    .map_err(|err| AxpError::ExecutionFailed {
                        reason: err.to_string(),
                    })?;
                serde_json::to_value(result).map_err(|err| AxpError::ExecutionFailed {
                    reason: err.to_string(),
                })
            })
            .map_err(map_host_err)?,
    }
}

async fn execute_direct_control_command<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    cmd_name: &str,
    dry_run: bool,
) -> Result<Option<Value>, AxpError> {
    let actor = ActorContext::Agent {
        session_id: state.active_session_id(),
    };
    let opts = ExecOptions {
        dry_run,
        expected_revision: None,
        idempotency_key: None,
    };
    let res = match cmd_name {
        "tabs.close" => {
            let active_id = state
                .active_tab_id(DEFAULT_WINDOW_ID)
                .ok_or_else(|| invalid_params("no active tab to close"))?;
            let out = state
                .commands()
                .close_tab(&actor, active_id, &opts)
                .await
                .map_err(map_host_err)?;
            serde_json::to_value(out)
        }
        "nav.back" => {
            let active_id = state
                .active_tab_id(DEFAULT_WINDOW_ID)
                .ok_or_else(|| invalid_params("no active tab for back navigation"))?;
            let out = state
                .commands()
                .go_back(&actor, active_id, &opts)
                .await
                .map_err(map_host_err)?;
            serde_json::to_value(out)
        }
        "nav.forward" => {
            let active_id = state
                .active_tab_id(DEFAULT_WINDOW_ID)
                .ok_or_else(|| invalid_params("no active tab for forward navigation"))?;
            let out = state
                .commands()
                .go_forward(&actor, active_id, &opts)
                .await
                .map_err(map_host_err)?;
            serde_json::to_value(out)
        }
        "nav.reload" => {
            let active_id = state
                .active_tab_id(DEFAULT_WINDOW_ID)
                .ok_or_else(|| invalid_params("no active tab to reload"))?;
            let out = state
                .commands()
                .reload(&actor, active_id, &opts)
                .await
                .map_err(map_host_err)?;
            serde_json::to_value(out)
        }
        _ => return Ok(None),
    };
    res.map(Some).map_err(|err| AxpError::ExecutionFailed {
        reason: err.to_string(),
    })
}

/// List interactive browser chrome controls built from live [`BrowserServerState`] tabs.
pub(crate) async fn handle_chrome_controls_list<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<InProcessOutput, AxpError> {
    check_cap(
        state,
        state.default_profile_id(),
        BROWSER_UI_CHROME_CONTROLS_LIST,
    )?;
    let surface_filter = optional_str(params, "surface")?;
    validate_surface_filter(surface_filter)?;
    let role_filter = optional_str(params, "role")?;
    let live_tabs = state.list_snapshots();
    let active_tab_id = state.active_tab_id(DEFAULT_WINDOW_ID);
    let (revision, view_epoch, controls) = state
        .with_ui_state(|ui| {
            let registry = ui.controls_with_tabs(&live_tabs, active_tab_id);
            let filtered: Vec<Value> = registry
                .nodes()
                .iter()
                .filter(|node| surface_matches(node, surface_filter))
                .filter(|node| role_filter.is_none_or(|role| node.role == role))
                .map(|node| {
                    let handle = ui.format_handle(&node.id);
                    let mut obj = serde_json::to_value(node).unwrap_or_else(|_| json!({}));
                    if let Some(map) = obj.as_object_mut() {
                        map.insert("id".to_owned(), Value::String(handle.clone()));
                        map.insert("handle".to_owned(), Value::String(handle));
                    }
                    obj
                })
                .collect();
            (ui.revision(), ui.view_epoch(), filtered)
        })
        .map_err(map_host_err)?;
    InProcessOutput::json(&json!({
        "revision": revision,
        "view_epoch": view_epoch,
        "count": controls.len(),
        "controls": controls,
    }))
}

/// Invoke an interactive browser chrome control by its opaque `control_id`.
pub(crate) async fn handle_chrome_control_invoke<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<InProcessOutput, AxpError> {
    check_cap(
        state,
        state.default_profile_id(),
        BROWSER_UI_CHROME_CONTROL_INVOKE,
    )?;
    let control_id = require_str(params, "control_id")?;
    let value = optional_str(params, "value")?;
    let dry_run = optional_bool(params, "dry_run")?.unwrap_or(false);
    let live_tabs = state.list_snapshots();
    let active_tab_id = state.active_tab_id(DEFAULT_WINDOW_ID);
    let (direct_cmd, ui_cmd) = state
        .with_ui_state(
            |ui| -> Result<(Option<String>, Option<UiCommand>), AxpError> {
                let raw_id = ui.resolve_handle(control_id).map_err(invalid_params)?;
                let registry = ui.controls_with_tabs(&live_tabs, active_tab_id);
                let node = registry
                    .find_by_id(raw_id)
                    .ok_or_else(|| invalid_params(format!("unknown control_id `{control_id}`")))?;
                let direct = node
                    .command
                    .as_deref()
                    .filter(|c| {
                        matches!(*c, "tabs.close" | "nav.back" | "nav.forward" | "nav.reload")
                    })
                    .map(str::to_owned);
                let ui_cmd =
                    ui.command_for_control_with_tabs(node, value, &live_tabs, active_tab_id);
                Ok((direct, ui_cmd))
            },
        )
        .map_err(map_host_err)??;
    if let Some(cmd_name) = direct_cmd
        && let Some(outcome) = execute_direct_control_command(state, &cmd_name, dry_run).await?
    {
        return InProcessOutput::json(&json!({
            "control_id": control_id,
            "outcome": outcome,
        }));
    }
    let command = ui_cmd.ok_or_else(|| {
        invalid_params(format!(
            "control `{control_id}` has no invokable UI command"
        ))
    })?;
    let outcome = execute_ui_command(state, &command, dry_run).await?;
    InProcessOutput::json(&json!({
        "control_id": control_id,
        "outcome": outcome,
    }))
}

/// Invoke a canonical browser keyboard shortcut via [`HostUiState`] and [`BrowserCommandService`].
pub(crate) async fn handle_shortcut_invoke<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<InProcessOutput, AxpError> {
    check_cap(
        state,
        state.default_profile_id(),
        BROWSER_UI_SHORTCUT_INVOKE,
    )?;
    let shortcut = require_str(params, "shortcut")?;
    let dry_run = optional_bool(params, "dry_run")?.unwrap_or(false);
    let command = HostUiState::command_for_shortcut(shortcut)
        .ok_or_else(|| invalid_params(format!("unsupported shortcut `{shortcut}`")))?;
    let outcome = execute_ui_command(state, &command, dry_run).await?;
    InProcessOutput::json(&json!({
        "shortcut": shortcut,
        "outcome": outcome,
    }))
}

/// List canonical browser menu entries backed by [`UiCommand`](axp_browser_ui::UiCommand).
pub(crate) async fn handle_menu_list<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<InProcessOutput, AxpError> {
    check_cap(state, state.default_profile_id(), BROWSER_UI_MENU_LIST)?;
    let menu_filter = optional_str(params, "menu")?;
    let (revision, entries) = state
        .with_ui_state(|ui| {
            let entries: Vec<_> = ui
                .menu_entries()
                .into_iter()
                .filter(|entry| {
                    menu_filter.is_none_or(|filter| entry.menu.eq_ignore_ascii_case(filter))
                })
                .collect();
            (ui.revision(), entries)
        })
        .map_err(map_host_err)?;
    InProcessOutput::json(&json!({
        "revision": revision,
        "count": entries.len(),
        "menus": entries,
    }))
}

/// Invoke a canonical browser menu entry by `menu_id`.
pub(crate) async fn handle_menu_invoke<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<InProcessOutput, AxpError> {
    check_cap(state, state.default_profile_id(), BROWSER_UI_MENU_INVOKE)?;
    let menu_id = require_str(params, "menu_id")?;
    let dry_run = optional_bool(params, "dry_run")?.unwrap_or(false);
    let command = HostUiState::command_for_menu_id(menu_id)
        .ok_or_else(|| invalid_params(format!("unknown menu_id `{menu_id}`")))?;
    let outcome = execute_ui_command(state, &command, dry_run).await?;
    InProcessOutput::json(&json!({
        "menu_id": menu_id,
        "outcome": outcome,
    }))
}
