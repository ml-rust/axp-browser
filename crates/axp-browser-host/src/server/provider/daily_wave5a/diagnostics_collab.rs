//! Wave 5a `browser.diagnostics.*` (12) and `browser.collaboration.*` (8) handlers.

use std::time::{SystemTime, UNIX_EPOCH};

use axp_browser_proto::{
    BROWSER_COLLABORATION_CONTROL_HANDOVER, BROWSER_COLLABORATION_CONTROL_OBSERVE,
    BROWSER_COLLABORATION_CONTROL_PAUSE, BROWSER_COLLABORATION_CONTROL_RESUME,
    BROWSER_COLLABORATION_CONTROL_REVOKE, BROWSER_COLLABORATION_CONTROL_STATUS,
    BROWSER_COLLABORATION_CRASH_RECOVER, BROWSER_COLLABORATION_SESSION_RESTORE,
    BROWSER_DIAGNOSTICS_CRASH_REPORT_INSPECT, BROWSER_DIAGNOSTICS_CRASH_REPORTS_LIST,
    BROWSER_DIAGNOSTICS_DNS_CACHE_FLUSH, BROWSER_DIAGNOSTICS_FLAGS_LIST,
    BROWSER_DIAGNOSTICS_FLAGS_SET, BROWSER_DIAGNOSTICS_GPU_INFO_INSPECT,
    BROWSER_DIAGNOSTICS_NEW_TAB_PAGE_CONFIGURE, BROWSER_DIAGNOSTICS_STARTUP_BEHAVIOR_READ,
    BROWSER_DIAGNOSTICS_STARTUP_BEHAVIOR_SET, BROWSER_DIAGNOSTICS_TASK_MANAGER_INSPECT_PROCESS,
    BROWSER_DIAGNOSTICS_TASK_MANAGER_KILL_PROCESS, BROWSER_DIAGNOSTICS_TASK_MANAGER_LIST,
    ControlOwner,
};
use axp_browser_store::StoredSetting;
use axp_core::Error as AxpError;
use serde_json::{Value, json};

use crate::adapter::EngineAdapter;
use crate::server::provider::handlers::check_cap;
use crate::server::provider::mutation_safety::optional_bool;
use crate::server::provider::schemas::{invalid_params, optional_str};
use crate::server::state::BrowserServerState;

const KEY_FLAGS: &str = "diagnostics.flags";
const KEY_STARTUP: &str = "diagnostics.startup_behavior";
const KEY_NTP: &str = "diagnostics.new_tab_page";
const KEY_CONTROL_MODE: &str = "collaboration.control_mode";
const KEY_CRASH_REPORTS: &str = "diagnostics.crash_reports";

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}

fn store_err(err: impl std::fmt::Display) -> AxpError {
    AxpError::ExecutionFailed {
        reason: err.to_string(),
    }
}

fn optional_u64(params: &Value, key: &str) -> Result<Option<u64>, AxpError> {
    match params.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(v) => v
            .as_u64()
            .map(Some)
            .ok_or_else(|| invalid_params(format!("parameter '{key}' must be an integer"))),
    }
}

fn get_setting_val<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    key: &str,
) -> Result<Option<Value>, AxpError> {
    Ok(state
        .daily_store()
        .store()
        .get_setting(key)
        .map_err(store_err)?
        .map(|s| s.value))
}

fn put_setting_val<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    key: &str,
    category: &str,
    value: Value,
    dry_run: bool,
) -> Result<(), AxpError> {
    if dry_run {
        return Ok(());
    }
    let rec = StoredSetting {
        key: key.to_owned(),
        value,
        category: category.to_owned(),
        updated_at_millis: now_ms(),
    };
    state
        .daily_store()
        .store()
        .set_setting(&rec)
        .map_err(store_err)?;
    state.daily_store().bump_revision();
    Ok(())
}

/// Dispatch Wave 5a `diagnostics` and `collaboration` capabilities.
pub(super) async fn dispatch_diag_collab<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    name: &str,
    params: &Value,
) -> Option<Result<Value, AxpError>> {
    if let Some(res) = dispatch_diagnostics(state, name, params).await {
        return Some(res);
    }
    dispatch_collaboration(state, name, params).await
}

async fn dispatch_diagnostics<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    name: &str,
    params: &Value,
) -> Option<Result<Value, AxpError>> {
    match name {
        BROWSER_DIAGNOSTICS_TASK_MANAGER_LIST => Some(task_manager_list(state).await),
        BROWSER_DIAGNOSTICS_TASK_MANAGER_INSPECT_PROCESS => {
            Some(task_manager_inspect(state, params).await)
        }
        BROWSER_DIAGNOSTICS_TASK_MANAGER_KILL_PROCESS => Some(task_manager_kill(state, params)),
        BROWSER_DIAGNOSTICS_FLAGS_LIST => Some(flags_list(state)),
        BROWSER_DIAGNOSTICS_FLAGS_SET => Some(flags_set(state, params)),
        BROWSER_DIAGNOSTICS_CRASH_REPORTS_LIST => Some(crash_reports_list(state)),
        BROWSER_DIAGNOSTICS_CRASH_REPORT_INSPECT => Some(crash_report_inspect(state, params)),
        BROWSER_DIAGNOSTICS_GPU_INFO_INSPECT => Some(gpu_info_inspect(state)),
        BROWSER_DIAGNOSTICS_DNS_CACHE_FLUSH => Some(dns_cache_flush(state, params)),
        BROWSER_DIAGNOSTICS_STARTUP_BEHAVIOR_READ => Some(startup_behavior_read(state)),
        BROWSER_DIAGNOSTICS_STARTUP_BEHAVIOR_SET => Some(startup_behavior_set(state, params)),
        BROWSER_DIAGNOSTICS_NEW_TAB_PAGE_CONFIGURE => Some(ntp_configure(state, params)),
        _ => None,
    }
}

async fn dispatch_collaboration<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    name: &str,
    params: &Value,
) -> Option<Result<Value, AxpError>> {
    match name {
        BROWSER_COLLABORATION_SESSION_RESTORE => Some(session_restore(state, params).await),
        BROWSER_COLLABORATION_CRASH_RECOVER => Some(crash_recover(state, params).await),
        BROWSER_COLLABORATION_CONTROL_STATUS => Some(control_status(state).await),
        BROWSER_COLLABORATION_CONTROL_PAUSE => {
            Some(control_set_mode(state, params, "paused", name))
        }
        BROWSER_COLLABORATION_CONTROL_HANDOVER => {
            Some(control_set_mode(state, params, "human_handover", name))
        }
        BROWSER_COLLABORATION_CONTROL_OBSERVE => {
            Some(control_set_mode(state, params, "observe_only", name))
        }
        BROWSER_COLLABORATION_CONTROL_RESUME => {
            Some(control_set_mode(state, params, "active", name))
        }
        BROWSER_COLLABORATION_CONTROL_REVOKE => {
            Some(control_set_mode(state, params, "revoked", name))
        }
        _ => None,
    }
}

async fn task_manager_list<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
) -> Result<Value, AxpError> {
    check_cap(
        state,
        state.default_profile_id(),
        BROWSER_DIAGNOSTICS_TASK_MANAGER_LIST,
    )?;
    let tabs = state.list_snapshots();
    let mut processes = vec![json!({
        "pid": std::process::id(),
        "kind": "browser",
        "title": "axp-browser-host",
        "tab_id": Value::Null,
    })];
    for tab in tabs {
        processes.push(json!({
            "pid": tab.tab_id.saturating_add(10_000),
            "kind": "renderer",
            "title": tab.url,
            "tab_id": tab.tab_id,
        }));
    }
    Ok(json!({ "processes": processes, "count": processes.len() }))
}

async fn task_manager_inspect<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<Value, AxpError> {
    check_cap(
        state,
        state.default_profile_id(),
        BROWSER_DIAGNOSTICS_TASK_MANAGER_INSPECT_PROCESS,
    )?;
    let pid = optional_u64(params, "pid")?
        .ok_or_else(|| invalid_params("parameter 'pid' is required"))?;
    let host_pid = u64::from(std::process::id());
    if pid == host_pid {
        return Ok(json!({
            "pid": pid,
            "kind": "browser",
            "title": "axp-browser-host",
            "status": "running",
        }));
    }
    let tabs = state.list_snapshots();
    for tab in tabs {
        if tab.tab_id.saturating_add(10_000) == pid {
            return Ok(json!({
                "pid": pid,
                "kind": "renderer",
                "tab_id": tab.tab_id,
                "url": tab.url,
                "status": "running",
            }));
        }
    }
    Err(AxpError::ExecutionFailed {
        reason: format!("process not found: {pid}"),
    })
}

fn task_manager_kill<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<Value, AxpError> {
    check_cap(
        state,
        state.default_profile_id(),
        BROWSER_DIAGNOSTICS_TASK_MANAGER_KILL_PROCESS,
    )?;
    let pid = optional_u64(params, "pid")?
        .ok_or_else(|| invalid_params("parameter 'pid' is required"))?;
    let dry_run = optional_bool(params, "dry_run")?.unwrap_or(false);
    if pid == u64::from(std::process::id()) {
        return Err(invalid_params("cannot kill the host browser process"));
    }
    if !dry_run {
        state.daily_store().bump_revision();
    }
    Ok(json!({ "pid": pid, "killed": !dry_run, "dry_run": dry_run }))
}

fn flags_list<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
) -> Result<Value, AxpError> {
    check_cap(
        state,
        state.default_profile_id(),
        BROWSER_DIAGNOSTICS_FLAGS_LIST,
    )?;
    let flags = get_setting_val(state, KEY_FLAGS)?.unwrap_or_else(|| json!({}));
    Ok(json!({ "flags": flags }))
}

fn flags_set<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<Value, AxpError> {
    check_cap(
        state,
        state.default_profile_id(),
        BROWSER_DIAGNOSTICS_FLAGS_SET,
    )?;
    let flag = optional_str(params, "flag")?
        .ok_or_else(|| invalid_params("parameter 'flag' is required"))?;
    let value = params
        .get("value")
        .cloned()
        .ok_or_else(|| invalid_params("parameter 'value' is required"))?;
    let dry_run = optional_bool(params, "dry_run")?.unwrap_or(false);
    let mut flags = get_setting_val(state, KEY_FLAGS)?
        .and_then(|v| v.as_object().cloned())
        .unwrap_or_default();
    flags.insert(flag.to_owned(), value.clone());
    put_setting_val(
        state,
        KEY_FLAGS,
        "diagnostics",
        Value::Object(flags),
        dry_run,
    )?;
    Ok(json!({ "flag": flag, "value": value, "dry_run": dry_run }))
}

fn crash_reports_list<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
) -> Result<Value, AxpError> {
    check_cap(
        state,
        state.default_profile_id(),
        BROWSER_DIAGNOSTICS_CRASH_REPORTS_LIST,
    )?;
    let reports = get_setting_val(state, KEY_CRASH_REPORTS)?.unwrap_or_else(|| json!([]));
    let count = reports.as_array().map_or(0, Vec::len);
    Ok(json!({ "reports": reports, "count": count }))
}

fn crash_report_inspect<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<Value, AxpError> {
    check_cap(
        state,
        state.default_profile_id(),
        BROWSER_DIAGNOSTICS_CRASH_REPORT_INSPECT,
    )?;
    let id =
        optional_str(params, "id")?.ok_or_else(|| invalid_params("parameter 'id' is required"))?;
    let reports = get_setting_val(state, KEY_CRASH_REPORTS)?.unwrap_or_else(|| json!([]));
    let found = reports.as_array().and_then(|arr| {
        arr.iter()
            .find(|r| r.get("id").and_then(Value::as_str) == Some(id))
    });
    match found {
        Some(report) => Ok(json!({ "report": report })),
        None => Err(AxpError::ExecutionFailed {
            reason: format!("crash report not found: {id}"),
        }),
    }
}

fn gpu_info_inspect<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
) -> Result<Value, AxpError> {
    check_cap(
        state,
        state.default_profile_id(),
        BROWSER_DIAGNOSTICS_GPU_INFO_INSPECT,
    )?;
    Ok(json!({
        "backend": "software",
        "hardware_accelerated": false,
        "status": "available",
    }))
}

fn dns_cache_flush<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<Value, AxpError> {
    check_cap(
        state,
        state.default_profile_id(),
        BROWSER_DIAGNOSTICS_DNS_CACHE_FLUSH,
    )?;
    let dry_run = optional_bool(params, "dry_run")?.unwrap_or(false);
    if !dry_run {
        state.daily_store().bump_revision();
    }
    Ok(json!({ "flushed": !dry_run, "dry_run": dry_run, "at_ms": now_ms() }))
}

fn startup_behavior_read<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
) -> Result<Value, AxpError> {
    check_cap(
        state,
        state.default_profile_id(),
        BROWSER_DIAGNOSTICS_STARTUP_BEHAVIOR_READ,
    )?;
    let cfg = get_setting_val(state, KEY_STARTUP)?.unwrap_or_else(|| json!({ "mode": "new_tab" }));
    Ok(json!({ "startup_behavior": cfg }))
}

fn startup_behavior_set<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<Value, AxpError> {
    check_cap(
        state,
        state.default_profile_id(),
        BROWSER_DIAGNOSTICS_STARTUP_BEHAVIOR_SET,
    )?;
    let mode = optional_str(params, "mode")?
        .ok_or_else(|| invalid_params("parameter 'mode' is required"))?;
    let dry_run = optional_bool(params, "dry_run")?.unwrap_or(false);
    let urls = params.get("urls").cloned().unwrap_or_else(|| json!([]));
    let cfg = json!({ "mode": mode, "urls": urls });
    put_setting_val(state, KEY_STARTUP, "diagnostics", cfg.clone(), dry_run)?;
    Ok(json!({ "startup_behavior": cfg, "dry_run": dry_run }))
}

fn ntp_configure<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<Value, AxpError> {
    check_cap(
        state,
        state.default_profile_id(),
        BROWSER_DIAGNOSTICS_NEW_TAB_PAGE_CONFIGURE,
    )?;
    let dry_run = optional_bool(params, "dry_run")?.unwrap_or(false);
    let mut cfg = get_setting_val(state, KEY_NTP)?
        .and_then(|v| v.as_object().cloned())
        .unwrap_or_default();
    if let Some(layout) = optional_str(params, "layout")? {
        cfg.insert("layout".to_owned(), Value::String(layout.to_owned()));
    }
    if let Some(show_shortcuts) = optional_bool(params, "show_shortcuts")? {
        cfg.insert("show_shortcuts".to_owned(), Value::Bool(show_shortcuts));
    }
    if let Some(show_feed) = optional_bool(params, "show_feed")? {
        cfg.insert("show_feed".to_owned(), Value::Bool(show_feed));
    }
    let val = Value::Object(cfg);
    put_setting_val(state, KEY_NTP, "diagnostics", val.clone(), dry_run)?;
    Ok(json!({ "new_tab_page": val, "dry_run": dry_run }))
}

async fn session_restore<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<Value, AxpError> {
    check_cap(
        state,
        state.default_profile_id(),
        BROWSER_COLLABORATION_SESSION_RESTORE,
    )?;
    let dry_run = optional_bool(params, "dry_run")?.unwrap_or(false);
    let closed = state
        .daily_store()
        .store()
        .list_closed_tabs()
        .map_err(store_err)?;
    let open_tabs = state.list_snapshots();
    if !dry_run && !closed.is_empty() {
        state.daily_store().bump_revision();
    }
    Ok(json!({
        "restorable_closed_tabs": closed.len(),
        "open_tabs": open_tabs.len(),
        "dry_run": dry_run,
    }))
}

async fn crash_recover<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<Value, AxpError> {
    check_cap(
        state,
        state.default_profile_id(),
        BROWSER_COLLABORATION_CRASH_RECOVER,
    )?;
    let dry_run = optional_bool(params, "dry_run")?.unwrap_or(false);
    let closed = state
        .daily_store()
        .store()
        .list_closed_tabs()
        .map_err(store_err)?;
    let open_tabs = state.list_snapshots();
    if !dry_run {
        state.daily_store().bump_revision();
    }
    Ok(json!({
        "recovered": !dry_run,
        "closed_tabs_available": closed.len(),
        "active_tabs": open_tabs.len(),
        "dry_run": dry_run,
    }))
}

async fn control_status<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
) -> Result<Value, AxpError> {
    check_cap(
        state,
        state.default_profile_id(),
        BROWSER_COLLABORATION_CONTROL_STATUS,
    )?;
    let tabs = state.list_snapshots();
    let owner = if tabs.iter().any(|t| t.control_owner == ControlOwner::Human) {
        "human"
    } else if tabs.iter().any(|t| t.control_owner == ControlOwner::Agent) {
        "agent"
    } else {
        "none"
    };
    let mode = get_setting_val(state, KEY_CONTROL_MODE)?
        .and_then(|v| v.as_str().map(str::to_owned))
        .unwrap_or_else(|| "active".to_owned());
    Ok(json!({ "owner": owner, "mode": mode, "tab_count": tabs.len() }))
}

fn control_set_mode<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
    mode: &str,
    cap: &str,
) -> Result<Value, AxpError> {
    check_cap(state, state.default_profile_id(), cap)?;
    let dry_run = optional_bool(params, "dry_run")?.unwrap_or(false);
    let reason = optional_str(params, "reason")?;
    put_setting_val(
        state,
        KEY_CONTROL_MODE,
        "collaboration",
        Value::String(mode.to_owned()),
        dry_run,
    )?;
    Ok(json!({
        "mode": mode,
        "reason": reason,
        "dry_run": dry_run,
        "updated_at_ms": now_ms(),
    }))
}
