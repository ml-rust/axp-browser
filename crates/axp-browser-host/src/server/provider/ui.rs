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
    if let Some(res) = execute_command_service_ui(state, &actor, command, &opts).await? {
        return Ok(res);
    }
    if !dry_run {
        sync_host_side_effects(state, &actor, command, &opts).await?;
    }
    state
        .with_ui_state(|ui| -> Result<Value, AxpError> {
            if dry_run {
                return Ok(json!({
                    "dry_run": true,
                    "command": command.canonical_name(),
                    "revision": ui.revision(),
                }));
            }
            let result = ui
                .dispatch_command(command, ActorOrigin::Agent)
                .map_err(|err| AxpError::ExecutionFailed {
                    reason: err.to_string(),
                })?;
            serde_json::to_value(result).map_err(|err| AxpError::ExecutionFailed {
                reason: err.to_string(),
            })
        })
        .map_err(map_host_err)?
}

async fn sync_host_side_effects<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    actor: &ActorContext,
    command: &UiCommand,
    opts: &ExecOptions,
) -> Result<(), AxpError> {
    match command {
        UiCommand::UiThemeToggle => {
            let cur_dark = state
                .commands()
                .get_settings()
                .map_err(map_host_err)?
                .theme_dark;
            let next_dark = !cur_dark;
            state
                .commands()
                .set_setting(actor, "theme_dark", Value::Bool(next_dark), opts)
                .map_err(map_host_err)?;
            // `set_setting` already synced `ui.theme_dark = next_dark`; restore `!next_dark`
            // so the subsequent `UiState::dispatch_command(UiThemeToggle)` lands on `next_dark`
            // and advances the UI revision cleanly.
            state
                .with_ui_state(|ui| ui.set_theme_dark(!next_dark))
                .map_err(map_host_err)?;
        }
        UiCommand::ControlTakeoverHuman => {
            if let Some(tab_id) = state.active_tab_id(DEFAULT_WINDOW_ID) {
                let next_gen = state
                    .mutate_tab(tab_id, |tab| {
                        let gen_id = tab.arbiter.request_human_control();
                        tab.arbiter.finish_takeover();
                        gen_id
                    })
                    .await
                    .map_err(map_host_err)?;
                let _ = state.adapter().push_control_generation(next_gen).await;
            }
        }
        _ => {}
    }
    Ok(())
}

async fn execute_command_service_ui<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    actor: &ActorContext,
    command: &UiCommand,
    opts: &ExecOptions,
) -> Result<Option<Value>, AxpError> {
    let encode = |val: Result<Value, serde_json::Error>| {
        val.map(Some).map_err(|err| AxpError::ExecutionFailed {
            reason: err.to_string(),
        })
    };
    match command {
        UiCommand::TabsCreate => {
            let home_url = state
                .with_ui_state(|ui| effective_home_url(ui.home_url()).to_owned())
                .map_err(map_host_err)?;
            let res = state
                .commands()
                .create_tab(actor, DEFAULT_WINDOW_ID, None, &home_url, opts)
                .await
                .map_err(map_host_err)?;
            encode(serde_json::to_value(res))
        }
        UiCommand::TabsActivate { tab_id } => {
            let res = state
                .commands()
                .activate_tab(actor, DEFAULT_WINDOW_ID, *tab_id, opts)
                .await
                .map_err(map_host_err)?;
            encode(serde_json::to_value(res))
        }
        UiCommand::TabsClose { tab_id } => {
            let res = state
                .commands()
                .close_tab(actor, *tab_id, opts)
                .await
                .map_err(map_host_err)?;
            encode(serde_json::to_value(res))
        }
        UiCommand::NavBack
        | UiCommand::NavForward
        | UiCommand::NavReload
        | UiCommand::OmniboxSubmit { .. }
        | UiCommand::TabsNavigateHome => {
            execute_nav_command_service_ui(state, actor, command, opts).await
        }
        UiCommand::WindowCreate { private } => {
            let title = if *private {
                Some("Private Window")
            } else {
                None
            };
            let res = state
                .commands()
                .create_window(actor, title, None, None, opts)
                .await
                .map_err(map_host_err)?;
            encode(serde_json::to_value(res))
        }
        UiCommand::UiBookmarkToggle => {
            let Some(active_id) = state.active_tab_id(DEFAULT_WINDOW_ID) else {
                return Ok(Some(json!({
                    "command": command.canonical_name(),
                    "applied": false,
                    "bookmarked": false,
                })));
            };
            let tab = state.get_tab(active_id).await.map_err(map_host_err)?;
            let existing = state
                .commands()
                .list_bookmarks(None)
                .map_err(map_host_err)?
                .into_iter()
                .find(|bm| bm.url == tab.url);
            let bookmarked = if let Some(bm) = existing {
                state
                    .commands()
                    .remove_bookmark(actor, &bm.id, opts)
                    .map_err(map_host_err)?;
                false
            } else {
                state
                    .commands()
                    .add_bookmark(actor, &tab.url, None, None, opts)
                    .map_err(map_host_err)?;
                true
            };
            Ok(Some(json!({
                "command": command.canonical_name(),
                "applied": !opts.dry_run,
                "bookmarked": bookmarked,
                "url": tab.url,
            })))
        }
        _ => Ok(None),
    }
}

async fn execute_nav_command_service_ui<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    actor: &ActorContext,
    command: &UiCommand,
    opts: &ExecOptions,
) -> Result<Option<Value>, AxpError> {
    let active_id = state
        .active_tab_id(DEFAULT_WINDOW_ID)
        .ok_or_else(|| invalid_params("no active tab for navigation"))?;
    let val = match command {
        UiCommand::NavBack => {
            let res = state
                .commands()
                .go_back(actor, active_id, opts)
                .await
                .map_err(map_host_err)?;
            serde_json::to_value(res)
        }
        UiCommand::NavForward => {
            let res = state
                .commands()
                .go_forward(actor, active_id, opts)
                .await
                .map_err(map_host_err)?;
            serde_json::to_value(res)
        }
        UiCommand::NavReload => {
            let res = state
                .commands()
                .reload(actor, active_id, opts)
                .await
                .map_err(map_host_err)?;
            serde_json::to_value(res)
        }
        UiCommand::OmniboxSubmit { text } => {
            let res = state
                .commands()
                .navigate(actor, active_id, text, opts)
                .await
                .map_err(map_host_err)?;
            serde_json::to_value(res)
        }
        UiCommand::TabsNavigateHome => {
            let home_url = state
                .with_ui_state(|ui| effective_home_url(ui.home_url()).to_owned())
                .map_err(map_host_err)?;
            let res = state
                .commands()
                .navigate(actor, active_id, &home_url, opts)
                .await
                .map_err(map_host_err)?;
            serde_json::to_value(res)
        }
        _ => return Ok(None),
    };
    val.map(Some).map_err(|err| AxpError::ExecutionFailed {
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
    let command = state
        .with_ui_state(|ui| -> Result<UiCommand, AxpError> {
            let raw_id = ui.resolve_handle(control_id).map_err(invalid_params)?;
            let registry = ui.controls_with_tabs(&live_tabs, active_tab_id);
            let node = registry
                .find_by_id(raw_id)
                .ok_or_else(|| invalid_params(format!("unknown control_id `{control_id}`")))?;
            ui.command_for_control_with_tabs(node, value, &live_tabs, active_tab_id)
                .ok_or_else(|| {
                    invalid_params(format!(
                        "control `{control_id}` has no invokable UI command"
                    ))
                })
        })
        .map_err(map_host_err)??;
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
