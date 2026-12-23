//! Panel and console handlers for Wave 3a `browser.devtools.*` capabilities (5 ops).

use std::time::{SystemTime, UNIX_EPOCH};

use axp_browser_proto::{
    BROWSER_DEVTOOLS_CLOSE, BROWSER_DEVTOOLS_CONSOLE_CLEAR, BROWSER_DEVTOOLS_CONSOLE_EVAL,
    BROWSER_DEVTOOLS_CONSOLE_READ, BROWSER_DEVTOOLS_OPEN,
};
use axp_browser_store::{DevToolsSessionRecord, StoreError};
use axp_core::Error as AxpError;
use serde_json::{Value, json};

use crate::adapter::EngineAdapter;
use crate::server::daily_store::DailyStoreHandle;
use crate::server::provider::handlers::check_cap;
use crate::server::provider::mutation_safety::optional_bool;
use crate::server::provider::schemas::{invalid_params, optional_str, require_str, require_u64};
use crate::server::state::BrowserServerState;

pub(super) fn map_store_err(err: StoreError) -> AxpError {
    AxpError::ExecutionFailed {
        reason: err.to_string(),
    }
}

pub(super) fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}

pub(super) fn require_tab_id(params: &Value) -> Result<u64, AxpError> {
    let tab_id = require_u64(params, "tab_id")?;
    if tab_id == 0 {
        return Err(invalid_params("tab_id must be a positive integer"));
    }
    Ok(tab_id)
}

pub(super) fn load_or_default_session(
    daily: &DailyStoreHandle,
    tab_id: u64,
) -> Result<DevToolsSessionRecord, AxpError> {
    if let Some(record) = daily
        .store()
        .get_devtools_session(tab_id)
        .map_err(map_store_err)?
    {
        return Ok(record);
    }
    Ok(DevToolsSessionRecord {
        tab_id,
        open: false,
        active_panel: "elements".to_owned(),
        debugger_enabled: false,
        paused: false,
        throttle_profile: None,
        intercept_enabled: false,
        coverage_active: false,
        perf_recording: false,
        emulation: json!({}),
        console_entries: Vec::new(),
        network_entries: Vec::new(),
        updated_at_ms: now_ms(),
    })
}

pub(super) fn save_session(
    daily: &DailyStoreHandle,
    session: &mut DevToolsSessionRecord,
) -> Result<u64, AxpError> {
    session.updated_at_ms = now_ms();
    daily
        .store()
        .put_devtools_session(session)
        .map_err(map_store_err)?;
    Ok(daily.bump_revision())
}

/// Dispatch part-A Wave 3a `browser.devtools.*` capabilities (27 ops).
pub(super) async fn dispatch_part_a<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    name: &str,
    params: &Value,
) -> Option<Result<Value, AxpError>> {
    if let Some(res) = dispatch_panel_console(state, name, params).await {
        return Some(res);
    }
    if let Some(res) = super::network::dispatch_network(state, name, params).await {
        return Some(res);
    }
    super::dom_css_storage::dispatch_dom_css_storage(state, name, params).await
}

pub(super) async fn dispatch_panel_console<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    name: &str,
    params: &Value,
) -> Option<Result<Value, AxpError>> {
    match name {
        BROWSER_DEVTOOLS_OPEN => Some(handle_open(state, params)),
        BROWSER_DEVTOOLS_CLOSE => Some(handle_close(state, params)),
        BROWSER_DEVTOOLS_CONSOLE_READ => Some(handle_console_read(state, params)),
        BROWSER_DEVTOOLS_CONSOLE_CLEAR => Some(handle_console_clear(state, params)),
        BROWSER_DEVTOOLS_CONSOLE_EVAL => Some(handle_console_eval(state, params)),
        _ => None,
    }
}

pub(super) fn handle_open<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<Value, AxpError> {
    check_cap(state, state.default_profile_id(), BROWSER_DEVTOOLS_OPEN)?;
    let tab_id = require_tab_id(params)?;
    let panel = optional_str(params, "panel")?.unwrap_or("elements");
    let dry_run = optional_bool(params, "dry_run")?.unwrap_or(false);
    let daily = state.daily_store();
    let mut session = load_or_default_session(daily, tab_id)?;
    if dry_run {
        return Ok(json!({
            "dry_run": true,
            "revision": daily.revision(),
            "tab_id": tab_id,
            "open": true,
            "active_panel": panel,
        }));
    }
    session.open = true;
    session.active_panel = panel.to_owned();
    let revision = save_session(daily, &mut session)?;
    Ok(json!({
        "revision": revision,
        "tab_id": tab_id,
        "open": session.open,
        "active_panel": session.active_panel,
    }))
}

pub(super) fn handle_close<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<Value, AxpError> {
    check_cap(state, state.default_profile_id(), BROWSER_DEVTOOLS_CLOSE)?;
    let tab_id = require_tab_id(params)?;
    let dry_run = optional_bool(params, "dry_run")?.unwrap_or(false);
    let daily = state.daily_store();
    let mut session = load_or_default_session(daily, tab_id)?;
    if dry_run {
        return Ok(json!({
            "dry_run": true,
            "revision": daily.revision(),
            "tab_id": tab_id,
            "open": false,
        }));
    }
    session.open = false;
    let revision = save_session(daily, &mut session)?;
    Ok(json!({
        "revision": revision,
        "tab_id": tab_id,
        "open": session.open,
    }))
}

pub(super) fn handle_console_read<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<Value, AxpError> {
    check_cap(
        state,
        state.default_profile_id(),
        BROWSER_DEVTOOLS_CONSOLE_READ,
    )?;
    let tab_id = require_tab_id(params)?;
    let level_filter = optional_str(params, "level")?;
    let daily = state.daily_store();
    let session = load_or_default_session(daily, tab_id)?;
    let entries: Vec<&Value> = session
        .console_entries
        .iter()
        .filter(|entry| {
            level_filter.is_none_or(|lvl| entry.get("level").and_then(Value::as_str) == Some(lvl))
        })
        .collect();
    Ok(json!({
        "revision": daily.revision(),
        "tab_id": tab_id,
        "entries": entries,
        "count": entries.len(),
    }))
}

pub(super) fn handle_console_clear<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<Value, AxpError> {
    check_cap(
        state,
        state.default_profile_id(),
        BROWSER_DEVTOOLS_CONSOLE_CLEAR,
    )?;
    let tab_id = require_tab_id(params)?;
    let dry_run = optional_bool(params, "dry_run")?.unwrap_or(false);
    let daily = state.daily_store();
    let mut session = load_or_default_session(daily, tab_id)?;
    let cleared = session.console_entries.len();
    if dry_run {
        return Ok(json!({
            "dry_run": true,
            "revision": daily.revision(),
            "tab_id": tab_id,
            "cleared": cleared,
        }));
    }
    session.console_entries.clear();
    let revision = save_session(daily, &mut session)?;
    Ok(json!({
        "revision": revision,
        "tab_id": tab_id,
        "cleared": cleared,
    }))
}

pub(super) fn handle_console_eval<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<Value, AxpError> {
    check_cap(
        state,
        state.default_profile_id(),
        BROWSER_DEVTOOLS_CONSOLE_EVAL,
    )?;
    let tab_id = require_tab_id(params)?;
    let expression = require_str(params, "expression")?;
    let dry_run = optional_bool(params, "dry_run")?.unwrap_or(false);
    let daily = state.daily_store();
    let mut session = load_or_default_session(daily, tab_id)?;
    let entry = json!({
        "level": "log",
        "expression": expression,
        "result": expression,
        "timestamp_ms": now_ms(),
    });
    if dry_run {
        return Ok(json!({
            "dry_run": true,
            "revision": daily.revision(),
            "tab_id": tab_id,
            "expression": expression,
            "result": expression,
        }));
    }
    session.console_entries.push(entry.clone());
    let revision = save_session(daily, &mut session)?;
    Ok(json!({
        "revision": revision,
        "tab_id": tab_id,
        "expression": expression,
        "result": expression,
        "entry": entry,
    }))
}
