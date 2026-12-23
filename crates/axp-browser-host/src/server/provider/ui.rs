//! Handlers for `browser.ui.*` chrome control, shortcut, and menu capabilities.

use axp_browser_proto::{
    BROWSER_UI_CHROME_CONTROL_INVOKE, BROWSER_UI_CHROME_CONTROLS_LIST, BROWSER_UI_MENU_INVOKE,
    BROWSER_UI_MENU_LIST, BROWSER_UI_SHORTCUT_INVOKE,
};
use axp_browser_ui::{ActorOrigin, ControlNode, ControlSurface};
use axp_core::{Error as AxpError, InProcessOutput};
use serde_json::{Value, json};

use crate::adapter::EngineAdapter;
use crate::server::provider::handlers::check_cap;
use crate::server::provider::mutation_safety::optional_bool;
use crate::server::provider::schemas::{invalid_params, map_host_err, optional_str, require_str};
use crate::server::state::BrowserServerState;
use crate::server::ui_state::HostUiState;

fn surface_matches(node: &ControlNode, surface_filter: Option<&str>) -> bool {
    match surface_filter {
        None => true,
        Some("chrome") => node.surface == ControlSurface::Chrome,
        Some("web") => node.surface == ControlSurface::Web,
        Some("app") => node.surface == ControlSurface::App,
        Some(_) => false,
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

/// List interactive browser chrome controls from [`HostUiState`].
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
    let (revision, controls) = state
        .with_ui_state(|ui| {
            let registry = ui.controls();
            let filtered: Vec<ControlNode> = registry
                .nodes()
                .iter()
                .filter(|node| surface_matches(node, surface_filter))
                .filter(|node| role_filter.is_none_or(|role| node.role == role))
                .cloned()
                .collect();
            (ui.revision(), filtered)
        })
        .map_err(map_host_err)?;
    InProcessOutput::json(&json!({
        "revision": revision,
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
    let outcome = state
        .with_ui_state(|ui| -> Result<Value, AxpError> {
            let registry = ui.controls();
            let node = registry
                .find_by_id(control_id)
                .ok_or_else(|| invalid_params(format!("unknown control_id `{control_id}`")))?;
            let command = ui.command_for_control(node, value).ok_or_else(|| {
                invalid_params(format!(
                    "control `{control_id}` has no invokable UI command"
                ))
            })?;
            if dry_run {
                return Ok(json!({
                    "dry_run": true,
                    "control_id": control_id,
                    "command": command.canonical_name(),
                    "revision": ui.revision(),
                }));
            }
            let result = ui
                .dispatch_command(&command, ActorOrigin::Agent)
                .map_err(|err| AxpError::ExecutionFailed {
                    reason: err.to_string(),
                })?;
            Ok(json!({
                "control_id": control_id,
                "outcome": result,
            }))
        })
        .map_err(map_host_err)??;
    InProcessOutput::json(&outcome)
}

/// Invoke a canonical browser keyboard shortcut via [`HostUiState`].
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
    let outcome = state
        .with_ui_state(|ui| -> Result<Value, AxpError> {
            if dry_run {
                return Ok(json!({
                    "dry_run": true,
                    "shortcut": shortcut,
                    "command": command.canonical_name(),
                    "revision": ui.revision(),
                }));
            }
            let result = ui
                .dispatch_command(&command, ActorOrigin::Agent)
                .map_err(|err| AxpError::ExecutionFailed {
                    reason: err.to_string(),
                })?;
            Ok(json!({
                "shortcut": shortcut,
                "outcome": result,
            }))
        })
        .map_err(map_host_err)??;
    InProcessOutput::json(&outcome)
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
    let outcome = state
        .with_ui_state(|ui| -> Result<Value, AxpError> {
            if dry_run {
                return Ok(json!({
                    "dry_run": true,
                    "menu_id": menu_id,
                    "command": command.canonical_name(),
                    "revision": ui.revision(),
                }));
            }
            let result = ui
                .dispatch_command(&command, ActorOrigin::Agent)
                .map_err(|err| AxpError::ExecutionFailed {
                    reason: err.to_string(),
                })?;
            Ok(json!({
                "menu_id": menu_id,
                "outcome": result,
            }))
        })
        .map_err(map_host_err)??;
    InProcessOutput::json(&outcome)
}
